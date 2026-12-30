use chrono::Utc;
use keylight_core::config::{
    Config, DiscoveredWhenDisabled, ManualLightConfig, MasterPowerMode, Settings, StoredDevice,
};
use keylight_core::device::{
    fallback_ip_id, is_placeholder_id, normalize_device_id, LightInfo, LightSnapshot, LightState,
    ProbeErrorKind,
};
use keylight_core::ipc::DaemonSnapshot;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::Path;

pub const DEFAULT_ARP_PATH: &str = "/proc/net/arp";

/// Look up a MAC address for `ip` in `/proc/net/arp` (or a test file with the same format).
pub fn lookup_arp_mac_in_file(ip: &str, path: &Path) -> Option<String> {
    let raw = fs::read_to_string(path).ok()?;
    for line in raw.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() >= 4 && cols[0] == ip {
            let flags = cols[2];
            let mac = cols[3];
            if flags != "0x0" && mac != "00:00:00:00:00:00" {
                if let Some(norm) = normalize_device_id(mac) {
                    return Some(norm);
                }
            }
        }
    }
    None
}

/// Resolve device ID using the fallback chain:
/// 1. `/elgato/accessory-info` ID
/// 2. `/proc/net/arp` MAC
/// 3. `IP_<ip_with_underscores>`
pub fn resolve_id_fallback(probed_id: Option<&str>, ip: &str, arp_path: &Path) -> String {
    if let Some(id) = probed_id.and_then(normalize_device_id) {
        return id;
    }
    if let Some(mac) = lookup_arp_mac_in_file(ip, arp_path) {
        return mac;
    }
    fallback_ip_id(ip)
}

#[derive(Debug, Clone)]
pub struct DeviceRecord {
    pub id: String,
    pub original_name: String,
    pub custom_label: Option<String>,
    pub ip: String,
    pub port: u16,
    pub online: bool,
    pub is_manual: bool,
    pub is_discovered: bool,
    pub mdns_instance: Option<String>,
    pub manual_ip: Option<String>,
    pub manual_port: Option<u16>,
    pub state: LightState,
    pub error_kind: Option<ProbeErrorKind>,
    pub error_message: Option<String>,
    pub last_seen: Option<String>,
}

impl DeviceRecord {
    pub fn display_name(&self) -> &str {
        self.custom_label
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&self.original_name)
    }

    pub fn to_snapshot(&self, dimmed: bool) -> LightSnapshot {
        let clamped = self.state.clamped();
        LightSnapshot {
            id: self.id.clone(),
            display_name: self.display_name().to_string(),
            original_name: self.original_name.clone(),
            custom_label: self.custom_label.clone(),
            ip: self.ip.clone(),
            port: self.port,
            online: self.online,
            is_manual: self.is_manual,
            is_discovered: self.is_discovered,
            dimmed,
            on: clamped.on,
            brightness: clamped.brightness,
            temperature: clamped.temperature,
            kelvin: clamped.kelvin(),
            error_kind: self.error_kind,
            error_message: self.error_message.clone(),
        }
    }
}

/// In-memory registry of discovered and manual Key Light devices.
#[derive(Debug, Default)]
pub struct DeviceRegistry {
    devices: BTreeMap<String, DeviceRecord>,
}

impl DeviceRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Seed initial offline manual device entries from persisted `config`.
    pub fn seed_from_config(&mut self, config: &Config) {
        for manual in &config.manual_lights {
            let id = manual
                .id
                .clone()
                .unwrap_or_else(|| fallback_ip_id(&manual.ip));
            let stored = config.devices.get(&id);
            let original_name = stored
                .map(|s| s.original_name.clone())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| manual.name.clone());
            let custom_label = stored.and_then(|s| s.custom_label.clone());
            let last_seen = stored.and_then(|s| s.last_seen.clone());

            self.devices.insert(
                id.clone(),
                DeviceRecord {
                    id,
                    original_name,
                    custom_label,
                    ip: manual.ip.clone(),
                    port: manual.port,
                    online: false,
                    is_manual: true,
                    is_discovered: false,
                    mdns_instance: None,
                    manual_ip: Some(manual.ip.clone()),
                    manual_port: Some(manual.port),
                    state: LightState::default(),
                    error_kind: Some(ProbeErrorKind::Unreachable),
                    error_message: Some("Connecting…".to_string()),
                    last_seen,
                },
            );
        }
    }

    pub fn get(&self, id: &str) -> Option<&DeviceRecord> {
        self.devices.get(id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut DeviceRecord> {
        self.devices.get_mut(id)
    }

    pub fn len(&self) -> usize {
        self.devices.len()
    }

    pub fn is_empty(&self) -> bool {
        self.devices.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &DeviceRecord> {
        self.devices.values()
    }

    pub fn offline_mdns_instances(&self) -> HashSet<String> {
        self.devices
            .values()
            .filter(|rec| !rec.online)
            .filter_map(|rec| rec.mdns_instance.clone())
            .collect()
    }

    /// Handle IP reuse: if another device `other_id != active_id` currently claims `(ip, port)`,
    /// detach/mark it offline so two distinct devices never collide on the same IP.
    fn handle_ip_reuse(&mut self, active_id: &str, ip: &str, port: u16) {
        let conflicting_ids: Vec<String> = self
            .devices
            .iter()
            .filter(|(id, rec)| id.as_str() != active_id && rec.ip == ip && rec.port == port)
            .map(|(id, _)| id.clone())
            .collect();

        for other_id in conflicting_ids {
            if let Some(other) = self.devices.get_mut(&other_id) {
                if other.is_manual {
                    other.online = false;
                    other.is_discovered = false;
                    other.mdns_instance = None;
                    other.error_kind = Some(ProbeErrorKind::MacMismatch);
                    other.error_message =
                        Some(format!("Different Key Light now at {ip}:{port}"));
                } else {
                    // Discovered-only device no longer owns this IP.
                    self.devices.remove(&other_id);
                }
            }
        }
    }

    /// Promote an `IP_<ip>` placeholder to `real_id` if one exists for `ip`.
    fn promote_placeholder(
        &mut self,
        config: &mut Config,
        ip: &str,
        real_id: &str,
        default_name: &str,
    ) {
        if is_placeholder_id(real_id) {
            return;
        }
        let placeholder_id = fallback_ip_id(ip);
        if placeholder_id == real_id {
            return;
        }
        if let Some(old) = self.devices.remove(&placeholder_id) {
            let stored_old = config.devices.remove(&placeholder_id);
            let target = self
                .devices
                .entry(real_id.to_string())
                .or_insert_with(|| DeviceRecord {
                    id: real_id.to_string(),
                    original_name: default_name.to_string(),
                    custom_label: old.custom_label.clone(),
                    ip: old.ip.clone(),
                    port: old.port,
                    online: old.online,
                    is_manual: old.is_manual,
                    is_discovered: old.is_discovered,
                    mdns_instance: old.mdns_instance.clone(),
                    manual_ip: old.manual_ip.clone(),
                    manual_port: old.manual_port,
                    state: old.state,
                    error_kind: old.error_kind,
                    error_message: old.error_message.clone(),
                    last_seen: old.last_seen.clone(),
                });
            if old.is_manual {
                target.is_manual = true;
                target.manual_ip = old.manual_ip;
                target.manual_port = old.manual_port;
            }
            if old.is_discovered {
                target.is_discovered = true;
                target.mdns_instance = old.mdns_instance;
            }
            if target.custom_label.is_none() {
                target.custom_label = stored_old
                    .as_ref()
                    .and_then(|s| s.custom_label.clone())
                    .or(old.custom_label);
            }
        }
        for manual in &mut config.manual_lights {
            if manual.id.as_deref() == Some(&placeholder_id)
                || (manual.id.is_none() && manual.ip == ip)
            {
                manual.id = Some(real_id.to_string());
            }
        }
    }

    fn sync_config_device(
        config: &mut Config,
        id: &str,
        original_name: &str,
        ip: &str,
        last_seen: Option<&str>,
    ) -> (String, Option<String>) {
        let entry = config
            .devices
            .entry(id.to_string())
            .or_insert_with(|| StoredDevice {
                original_name: original_name.to_string(),
                custom_label: None,
                last_ip: Some(ip.to_string()),
                last_seen: last_seen.map(ToString::to_string),
            });
        // Preserve original_name if already non-empty; otherwise populate it.
        if entry.original_name.trim().is_empty() {
            entry.original_name = original_name.to_string();
        }
        entry.last_ip = Some(ip.to_string());
        if let Some(ts) = last_seen {
            entry.last_seen = Some(ts.to_string());
        }
        (entry.original_name.clone(), entry.custom_label.clone())
    }

    /// Upsert a light discovered or updated via mDNS `_elg._tcp.local.`.
    pub fn upsert_discovered(
        &mut self,
        config: &mut Config,
        instance: &str,
        ip: &str,
        port: u16,
        resolved_id: &str,
        probed_info: Option<&LightInfo>,
        state: Option<LightState>,
        probe_err: Option<(ProbeErrorKind, String)>,
    ) {
        let now = Utc::now().to_rfc3339();
        let default_name = probed_info
            .map(|i| i.display_name.clone())
            .unwrap_or_else(|| instance.split('.').next().unwrap_or(instance).to_string());

        self.promote_placeholder(config, ip, resolved_id, &default_name);
        self.handle_ip_reuse(resolved_id, ip, port);

        let (orig_name, custom_label) = Self::sync_config_device(
            config,
            resolved_id,
            &default_name,
            ip,
            if probed_info.is_some() {
                Some(&now)
            } else {
                None
            },
        );

        let online = probed_info.is_some() && state.is_some();
        let rec = self
            .devices
            .entry(resolved_id.to_string())
            .or_insert_with(|| DeviceRecord {
                id: resolved_id.to_string(),
                original_name: orig_name.clone(),
                custom_label: custom_label.clone(),
                ip: ip.to_string(),
                port,
                online,
                is_manual: false,
                is_discovered: true,
                mdns_instance: Some(instance.to_string()),
                manual_ip: None,
                manual_port: None,
                state: state.unwrap_or_default().clamped(),
                error_kind: None,
                error_message: None,
                last_seen: None,
            });

        rec.original_name = orig_name;
        rec.custom_label = custom_label;
        rec.ip = ip.to_string();
        rec.port = port;
        rec.is_discovered = true;
        rec.mdns_instance = Some(instance.to_string());

        if let Some(st) = state {
            rec.online = true;
            rec.state = st.clamped();
            rec.error_kind = None;
            rec.error_message = None;
            rec.last_seen = Some(now);
        } else if let Some((kind, msg)) = probe_err {
            rec.online = false;
            rec.error_kind = Some(kind);
            rec.error_message = Some(msg);
        }
    }

    /// Handle mDNS ServiceDown (TTL=0 goodbye). Keeps manual lights intact.
    pub fn handle_mdns_removed(&mut self, instance: &str) {
        let target_id = self
            .devices
            .iter()
            .find(|(_, rec)| rec.mdns_instance.as_deref() == Some(instance))
            .map(|(id, _)| id.clone());

        if let Some(id) = target_id {
            if let Some(rec) = self.devices.get_mut(&id) {
                rec.is_discovered = false;
                rec.mdns_instance = None;
                if !rec.is_manual {
                    self.devices.remove(&id);
                }
            }
        }
    }

    /// Clear `is_discovered` flags when discovery is turned off (without touching manual lights).
    pub fn clear_discovered_only_when_disabled(&mut self) {
        // We retain discovered records in memory so switching between Hide and Dim works without
        // re-probing, and `build_snapshot` filters/dims them based on settings.
    }

    /// Insert or link a manually added light (deduplicates if `id` already exists via mDNS).
    pub fn upsert_manual(
        &mut self,
        config: &mut Config,
        id: String,
        ip: String,
        port: u16,
        fallback_name: String,
        probed_info: Option<&LightInfo>,
        state: Option<LightState>,
        probe_err: Option<(ProbeErrorKind, String)>,
    ) {
        let now = Utc::now().to_rfc3339();
        let default_name = probed_info
            .map(|i| i.display_name.clone())
            .unwrap_or(fallback_name);

        self.promote_placeholder(config, &ip, &id, &default_name);
        self.handle_ip_reuse(&id, &ip, port);

        // Update or insert manual_lights config entry.
        if let Some(existing) = config
            .manual_lights
            .iter_mut()
            .find(|m| m.id.as_deref() == Some(&id) || (m.ip == ip && m.port == port))
        {
            existing.id = Some(id.clone());
            existing.ip = ip.clone();
            existing.port = port;
            existing.name = default_name.clone();
        } else {
            config.manual_lights.push(ManualLightConfig {
                id: Some(id.clone()),
                name: default_name.clone(),
                ip: ip.clone(),
                port,
            });
        }

        let (orig_name, custom_label) = Self::sync_config_device(
            config,
            &id,
            &default_name,
            &ip,
            if probed_info.is_some() {
                Some(&now)
            } else {
                None
            },
        );

        let rec = self
            .devices
            .entry(id.clone())
            .or_insert_with(|| DeviceRecord {
                id: id.clone(),
                original_name: orig_name.clone(),
                custom_label: custom_label.clone(),
                ip: ip.clone(),
                port,
                online: false,
                is_manual: true,
                is_discovered: false,
                mdns_instance: None,
                manual_ip: Some(ip.clone()),
                manual_port: Some(port),
                state: LightState::default(),
                error_kind: None,
                error_message: None,
                last_seen: None,
            });

        rec.original_name = orig_name;
        rec.custom_label = custom_label;
        rec.ip = ip.clone();
        rec.port = port;
        rec.is_manual = true;
        rec.manual_ip = Some(ip);
        rec.manual_port = Some(port);

        if let Some(st) = state {
            rec.online = true;
            rec.state = st.clamped();
            rec.error_kind = None;
            rec.error_message = None;
            rec.last_seen = Some(now);
        } else if let Some((kind, msg)) = probe_err {
            rec.online = false;
            rec.error_kind = Some(kind);
            rec.error_message = Some(msg);
        }
    }

    /// Remove a manual light. If it is also discovered via mDNS, keep it visible as discovered!
    pub fn remove_manual(&mut self, config: &mut Config, id: &str) -> bool {
        let before = config.manual_lights.len();
        config
            .manual_lights
            .retain(|m| m.id.as_deref() != Some(id));
        let removed_from_cfg = config.manual_lights.len() != before;

        if let Some(rec) = self.devices.get_mut(id) {
            rec.is_manual = false;
            rec.manual_ip = None;
            rec.manual_port = None;
            if !rec.is_discovered {
                self.devices.remove(id);
            }
            return true;
        }
        removed_from_cfg
    }

    /// Apply the result of a 30s manual-light poll or "Try now" retry.
    /// Returns `true` if visible state changed.
    pub fn apply_manual_poll_result(
        &mut self,
        config: &mut Config,
        manual_id: &str,
        ip: &str,
        port: u16,
        probe_res: Result<(LightInfo, LightState), (ProbeErrorKind, String)>,
    ) -> bool {
        match probe_res {
            Ok((info, state)) => {
                // Check MAC mismatch when a real ID was already bound.
                if !is_placeholder_id(manual_id) && info.id != manual_id {
                    if let Some(rec) = self.devices.get_mut(manual_id) {
                        rec.online = false;
                        rec.error_kind = Some(ProbeErrorKind::MacMismatch);
                        rec.error_message = Some(format!(
                            "Different Key Light ({}) responded at {ip}:{port}",
                            info.display_name
                        ));
                        return true;
                    }
                    return false;
                }

                // If manual_id was a placeholder (`IP_*`), promote to real ID!
                let target_id = if is_placeholder_id(manual_id) {
                    self.promote_placeholder(config, ip, &info.id, &info.display_name);
                    info.id.clone()
                } else {
                    manual_id.to_string()
                };

                self.handle_ip_reuse(&target_id, ip, port);
                let now = Utc::now().to_rfc3339();
                let (orig_name, custom_label) = Self::sync_config_device(
                    config,
                    &target_id,
                    &info.display_name,
                    ip,
                    Some(&now),
                );

                if let Some(rec) = self.devices.get_mut(&target_id) {
                    let clamped = state.clamped();
                    let changed = !rec.online
                        || rec.state != clamped
                        || rec.ip != ip
                        || rec.port != port
                        || rec.error_kind.is_some();
                    rec.original_name = orig_name;
                    rec.custom_label = custom_label;
                    rec.ip = ip.to_string();
                    rec.port = port;
                    rec.online = true;
                    rec.state = clamped;
                    rec.error_kind = None;
                    rec.error_message = None;
                    rec.last_seen = Some(now);
                    return changed;
                }
                false
            }
            Err((kind, msg)) => {
                if let Some(rec) = self.devices.get_mut(manual_id) {
                    let changed = rec.online
                        || rec.error_kind != Some(kind)
                        || rec.error_message.as_deref() != Some(&msg);
                    rec.online = false;
                    rec.error_kind = Some(kind);
                    rec.error_message = Some(msg);
                    return changed;
                }
                false
            }
        }
    }

    /// Remove an orphaned `IP_*` placeholder from both `registry` and `config` when `ChangeIp`
    /// resolves a real hardware ID (`old_id != new_id`), preserving any `custom_label`.
    pub fn migrate_placeholder_on_change_ip(
        &mut self,
        config: &mut Config,
        old_id: &str,
        new_id: &str,
    ) {
        if old_id == new_id {
            return;
        }
        let old_rec = self.devices.remove(old_id);
        let old_cfg = config.devices.remove(old_id);
        config
            .manual_lights
            .retain(|m| m.id.as_deref() != Some(old_id));

        let preserved_label = old_cfg
            .as_ref()
            .and_then(|s| s.custom_label.clone())
            .or_else(|| old_rec.as_ref().and_then(|r| r.custom_label.clone()));

        if let Some(label) = preserved_label {
            if let Some(new_cfg) = config.devices.get_mut(new_id) {
                if new_cfg.custom_label.is_none() {
                    new_cfg.custom_label = Some(label.clone());
                }
            }
            if let Some(new_rec) = self.devices.get_mut(new_id) {
                if new_rec.custom_label.is_none() {
                    new_rec.custom_label = Some(label);
                }
            }
        }
    }

    /// Apply the result of a read-only refresh of a discovered-only light.
    /// Returns `true` if visible state changed.
    pub fn apply_discovered_refresh_result(
        &mut self,
        id: &str,
        res: Result<LightState, (ProbeErrorKind, String)>,
    ) -> bool {
        let Some(rec) = self.devices.get_mut(id) else {
            return false;
        };
        match res {
            Ok(state) => {
                let clamped = state.clamped();
                let changed = !rec.online || rec.state != clamped || rec.error_kind.is_some();
                rec.online = true;
                rec.state = clamped;
                rec.error_kind = None;
                rec.error_message = None;
                rec.last_seen = Some(Utc::now().to_rfc3339());
                changed
            }
            Err((kind, msg)) => {
                let changed = rec.online
                    || rec.error_kind != Some(kind)
                    || rec.error_message.as_deref() != Some(&msg);
                rec.online = false;
                rec.error_kind = Some(kind);
                rec.error_message = Some(msg);
                changed
            }
        }
    }

    /// Sync `custom_label` on in-memory records from `config.devices`.
    pub fn sync_labels_from_config(&mut self, config: &Config) {
        for (id, rec) in &mut self.devices {
            if let Some(stored) = config.devices.get(id) {
                rec.original_name = stored.original_name.clone();
                rec.custom_label = stored.custom_label.clone();
            }
        }
    }

    /// Build a deterministic `DaemonSnapshot` applying discovery visibility/dimming and master power semantics.
    pub fn build_snapshot(
        &self,
        daemon_instance_id: String,
        revision: u64,
        settings: &Settings,
    ) -> DaemonSnapshot {
        let mut lights: Vec<LightSnapshot> = Vec::new();
        for rec in self.devices.values() {
            let is_discovered_only = rec.is_discovered && !rec.is_manual;
            let dimmed = if !settings.discovery_enabled && is_discovered_only {
                match settings.discovered_when_disabled {
                    DiscoveredWhenDisabled::Hide => continue,
                    DiscoveredWhenDisabled::Dim => true,
                }
            } else {
                false
            };
            lights.push(rec.to_snapshot(dimmed));
        }

        lights.sort_by(|a, b| {
            a.display_name
                .to_lowercase()
                .cmp(&b.display_name.to_lowercase())
                .then_with(|| a.id.cmp(&b.id))
        });

        let total_count = lights.len();
        let online_lights: Vec<&LightSnapshot> =
            lights.iter().filter(|l| l.online && !l.dimmed).collect();
        let online_count = online_lights.len();
        let on_count = online_lights.iter().filter(|l| l.on).count();

        let master_on = match settings.master_power_mode {
            MasterPowerMode::AnyOn => on_count > 0,
            MasterPowerMode::AnyOff => online_count > 0 && on_count == online_count,
        };

        DaemonSnapshot {
            daemon_instance_id,
            revision,
            master_on,
            on_count,
            total_count,
            online_count,
            lights,
            settings: settings.clone(),
        }
    }

    /// Compute the per-device `(id, ip, port, target_on)` list for `toggle-all`.
    pub fn compute_toggle_all_targets(
        &self,
        settings: &Settings,
        explicit_state: Option<bool>,
    ) -> Vec<(String, String, u16, bool)> {
        let snap = self.build_snapshot(String::new(), 0, settings);
        let online: Vec<&LightSnapshot> = snap
            .lights
            .iter()
            .filter(|l| l.online && !l.dimmed)
            .collect();
        if online.is_empty() {
            return Vec::new();
        }

        if let Some(target) = explicit_state {
            return online
                .into_iter()
                .filter(|l| l.on != target)
                .map(|l| (l.id.clone(), l.ip.clone(), l.port, target))
                .collect();
        }

        match settings.master_power_mode {
            MasterPowerMode::AnyOn => {
                if online.iter().any(|l| l.on) {
                    // Turn ON lights OFF.
                    online
                        .into_iter()
                        .filter(|l| l.on)
                        .map(|l| (l.id.clone(), l.ip.clone(), l.port, false))
                        .collect()
                } else {
                    // Turn all lights ON.
                    online
                        .into_iter()
                        .map(|l| (l.id.clone(), l.ip.clone(), l.port, true))
                        .collect()
                }
            }
            MasterPowerMode::AnyOff => {
                if online.iter().any(|l| !l.on) {
                    // Turn OFF lights ON.
                    online
                        .into_iter()
                        .filter(|l| !l.on)
                        .map(|l| (l.id.clone(), l.ip.clone(), l.port, true))
                        .collect()
                } else {
                    // All are ON -> turn all OFF.
                    online
                        .into_iter()
                        .map(|l| (l.id.clone(), l.ip.clone(), l.port, false))
                        .collect()
                }
            }
        }
    }
}
