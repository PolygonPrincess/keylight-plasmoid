use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use thiserror::Error;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Master toggle semantics when clicking the header Toggle All button.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MasterPowerMode {
    /// Master is ON if any online light is ON; click turns ON lights OFF, or all ON if none are ON.
    #[default]
    AnyOn,
    /// Master is ON only if all online lights are ON; click turns OFF lights ON, or all OFF if all are ON.
    AnyOff,
}

/// How discovered-only lights behave when mDNS discovery is disabled.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiscoveredWhenDisabled {
    #[default]
    Hide,
    Dim,
}

/// User-configurable daemon preferences.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub discovery_enabled: bool,
    pub discovered_when_disabled: DiscoveredWhenDisabled,
    pub master_power_mode: MasterPowerMode,
    pub batch_interval_ms: u64,
    pub min_device_spacing_ms: u64,
    pub http_timeout_s: f64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            discovery_enabled: true,
            discovered_when_disabled: DiscoveredWhenDisabled::Hide,
            master_power_mode: MasterPowerMode::AnyOn,
            batch_interval_ms: 50,
            min_device_spacing_ms: 100,
            http_timeout_s: 2.0,
        }
    }
}

impl Settings {
    /// Clamp numeric settings to safe operational bounds.
    pub fn sanitized(mut self) -> Self {
        self.batch_interval_ms = self.batch_interval_ms.clamp(10, 1000);
        self.min_device_spacing_ms = self.min_device_spacing_ms.clamp(20, 2000);
        if !self.http_timeout_s.is_finite() {
            self.http_timeout_s = 2.0;
        }
        self.http_timeout_s = self.http_timeout_s.clamp(0.5, 30.0);
        self
    }

    /// Apply a partial settings patch and sanitize the result.
    pub fn apply_patch(&mut self, patch: SettingsPatch) {
        if let Some(v) = patch.discovery_enabled {
            self.discovery_enabled = v;
        }
        if let Some(v) = patch.discovered_when_disabled {
            self.discovered_when_disabled = v;
        }
        if let Some(v) = patch.master_power_mode {
            self.master_power_mode = v;
        }
        if let Some(v) = patch.batch_interval_ms {
            self.batch_interval_ms = v;
        }
        if let Some(v) = patch.min_device_spacing_ms {
            self.min_device_spacing_ms = v;
        }
        if let Some(v) = patch.http_timeout_s {
            self.http_timeout_s = v;
        }
        *self = self.clone().sanitized();
    }
}

/// Partial update payload for settings.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SettingsPatch {
    pub discovery_enabled: Option<bool>,
    pub discovered_when_disabled: Option<DiscoveredWhenDisabled>,
    pub master_power_mode: Option<MasterPowerMode>,
    pub batch_interval_ms: Option<u64>,
    pub min_device_spacing_ms: Option<u64>,
    pub http_timeout_s: Option<f64>,
}

/// Persisted metadata for a known Key Light device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredDevice {
    pub original_name: String,
    pub custom_label: Option<String>,
    pub last_ip: Option<String>,
    pub last_seen: Option<String>,
}

/// Persisted manually added light entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManualLightConfig {
    pub id: Option<String>,
    pub name: String,
    pub ip: String,
    pub port: u16,
}

/// Root native configuration persisted to `$XDG_CONFIG_HOME/keylight-plasmoid/config.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub version: u32,
    pub devices: BTreeMap<String, StoredDevice>,
    pub manual_lights: Vec<ManualLightConfig>,
    pub settings: Settings,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: 1,
            devices: BTreeMap::new(),
            manual_lights: Vec::new(),
            settings: Settings::default(),
        }
    }
}

impl Config {
    /// Apply a custom rename to `id`.
    /// Returns `false` if `raw_label` is empty/whitespace-only (no-op).
    /// Strictly preserves `original_name`.
    pub fn apply_rename(&mut self, id: &str, raw_label: &str) -> bool {
        let trimmed = raw_label.trim();
        if trimmed.is_empty() {
            return false;
        }
        if let Some(dev) = self.devices.get_mut(id) {
            dev.custom_label = Some(trimmed.to_string());
            true
        } else {
            false
        }
    }

    /// Clear `custom_label` for `id`, preserving `original_name`.
    pub fn apply_reset_label(&mut self, id: &str) -> bool {
        if let Some(dev) = self.devices.get_mut(id) {
            dev.custom_label = None;
            true
        } else {
            false
        }
    }
}

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("failed to determine config directory")]
    NoConfigDir,
    #[error("I/O error accessing {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("JSON error in {path}: {source}")]
    Json {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
}

/// Manages loading and atomic `0700`/`0600` persistence of `config.json`.
#[derive(Debug, Clone)]
pub struct ConfigStore {
    dir: PathBuf,
    path: PathBuf,
}

impl ConfigStore {
    /// Construct a store using `$XDG_CONFIG_HOME/keylight-plasmoid` or `$HOME/.config/keylight-plasmoid`.
    pub fn from_env() -> Result<Self, ConfigError> {
        let base = if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty())
        {
            PathBuf::from(xdg)
        } else if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            PathBuf::from(home).join(".config")
        } else {
            return Err(ConfigError::NoConfigDir);
        };
        Ok(Self::from_dir(base.join("keylight-plasmoid")))
    }

    /// Construct a store rooted at an explicit directory (useful for isolated tests).
    pub fn from_dir(dir: PathBuf) -> Self {
        let path = dir.join("config.json");
        Self { dir, path }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Load `config.json`, returning `Config::default()` if the file does not exist yet.
    pub fn load(&self) -> Result<Config, ConfigError> {
        match fs::read_to_string(&self.path) {
            Ok(raw) => {
                let mut cfg: Config =
                    serde_json::from_str(&raw).map_err(|source| ConfigError::Json {
                        path: self.path.clone(),
                        source,
                    })?;
                cfg.settings = cfg.settings.sanitized();
                Ok(cfg)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
            Err(source) => Err(ConfigError::Io {
                path: self.path.clone(),
                source,
            }),
        }
    }

    /// Atomically persist `config.json` with directory mode `0700` and file mode `0600`.
    pub fn save(&self, config: &Config) -> Result<(), ConfigError> {
        fs::create_dir_all(&self.dir).map_err(|source| ConfigError::Io {
            path: self.dir.clone(),
            source,
        })?;
        fs::set_permissions(&self.dir, fs::Permissions::from_mode(0o700)).map_err(|source| {
            ConfigError::Io {
                path: self.dir.clone(),
                source,
            }
        })?;

        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_path = self
            .dir
            .join(format!(".config.json.tmp.{}.{}", std::process::id(), seq));

        let mut payload =
            serde_json::to_string_pretty(config).map_err(|source| ConfigError::Json {
                path: self.path.clone(),
                source,
            })?;
        payload.push('\n');

        let write_result = (|| -> Result<(), std::io::Error> {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp_path)?;
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
            file.write_all(payload.as_bytes())?;
            file.sync_all()?;
            drop(file);
            fs::rename(&tmp_path, &self.path)?;
            Ok(())
        })();

        if let Err(source) = write_result {
            let _ = fs::remove_file(&tmp_path);
            return Err(ConfigError::Io {
                path: self.path.clone(),
                source,
            });
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use tempfile::TempDir;

    #[test]
    fn saves_atomically_with_strict_permissions() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join("keylight-plasmoid");
        let store = ConfigStore::from_dir(dir.clone());

        let mut cfg = Config::default();
        cfg.devices.insert(
            "AABBCCDDEEFF".to_string(),
            StoredDevice {
                original_name: "Elgato Key Light EEFF".to_string(),
                custom_label: Some("Desk Left".to_string()),
                last_ip: Some("192.168.1.10".to_string()),
                last_seen: Some("2026-01-01T00:00:00Z".to_string()),
            },
        );

        store.save(&cfg).unwrap();

        let dir_mode = fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        let file_mode = fs::metadata(store.path()).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);
        assert_eq!(file_mode, 0o600);

        // Ensure no leftover temp files exist.
        let entries: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(entries, vec!["config.json".to_string()]);

        let loaded = store.load().unwrap();
        assert_eq!(loaded, cfg);
    }

    #[test]
    fn rename_preserves_original_name_and_ignores_blank_labels() {
        let mut cfg = Config::default();
        cfg.devices.insert(
            "AABBCCDDEEFF".to_string(),
            StoredDevice {
                original_name: "Elgato Key Light EEFF".to_string(),
                custom_label: None,
                last_ip: None,
                last_seen: None,
            },
        );

        assert!(!cfg.apply_rename("AABBCCDDEEFF", "   \t\n "));
        assert_eq!(cfg.devices["AABBCCDDEEFF"].custom_label, None);

        assert!(cfg.apply_rename("AABBCCDDEEFF", "  Studio Left  "));
        assert_eq!(
            cfg.devices["AABBCCDDEEFF"].custom_label.as_deref(),
            Some("Studio Left")
        );
        assert_eq!(
            cfg.devices["AABBCCDDEEFF"].original_name,
            "Elgato Key Light EEFF"
        );

        // Blank rename must not wipe existing custom_label.
        assert!(!cfg.apply_rename("AABBCCDDEEFF", "  "));
        assert_eq!(
            cfg.devices["AABBCCDDEEFF"].custom_label.as_deref(),
            Some("Studio Left")
        );

        assert!(cfg.apply_reset_label("AABBCCDDEEFF"));
        assert_eq!(cfg.devices["AABBCCDDEEFF"].custom_label, None);
        assert_eq!(
            cfg.devices["AABBCCDDEEFF"].original_name,
            "Elgato Key Light EEFF"
        );
    }
}
