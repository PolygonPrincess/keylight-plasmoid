use crate::elgato;
use crate::mdns::{spawn_mdns_browser, MdnsEvent};
use crate::registry::{resolve_id_fallback, DeviceRegistry, DEFAULT_ARP_PATH};
use crate::throttle::{DeviceEndpoint, ThrottleQueue};
use keylight_core::config::{Config, ConfigStore, Settings};
use keylight_core::device::{
    is_placeholder_id, LightInfo, LightPatch, LightState, ProbeErrorKind, DEFAULT_ELGATO_PORT,
};
use keylight_core::ipc::{DaemonSnapshot, ErrorKind, Request, Response};
use std::fs;
use std::net::Ipv4Addr;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{mpsc, oneshot, watch, Notify};
use tokio::task::JoinSet;
use tracing::{debug, info, warn};

const MAX_IPC_LINE_BYTES: usize = 64 * 1024;
static INSTANCE_SEQ: AtomicU64 = AtomicU64::new(1);

fn lock_unpoisoned<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn generate_instance_id() -> String {
    let mut bytes = [0u8; 16];
    let ok = unsafe { libc::getrandom(bytes.as_mut_ptr() as *mut libc::c_void, bytes.len(), 0) }
        == bytes.len() as isize;
    if !ok {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let seq = INSTANCE_SEQ.fetch_add(1, Ordering::Relaxed) as u128;
        let pid = std::process::id() as u128;
        let mixed = nanos ^ (seq << 32) ^ (pid << 64);
        bytes = mixed.to_le_bytes();
    }
    // Set UUIDv4 version (4) and variant (RFC 4122).
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3],
        bytes[4], bytes[5],
        bytes[6], bytes[7],
        bytes[8], bytes[9],
        bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    )
}

#[derive(Debug, Clone)]
pub struct DaemonOptions {
    pub socket_path: PathBuf,
    pub config_store: ConfigStore,
    pub enable_mdns: bool,
    pub manual_poll_interval: Duration,
    pub arp_path: PathBuf,
}

impl Default for DaemonOptions {
    fn default() -> Self {
        Self {
            socket_path: keylight_core::ipc::default_socket_path(),
            config_store: ConfigStore::from_env().expect("unable to resolve XDG config directory"),
            enable_mdns: true,
            manual_poll_interval: Duration::from_secs(30),
            arp_path: PathBuf::from(DEFAULT_ARP_PATH),
        }
    }
}

struct DaemonInner {
    daemon_instance_id: String,
    config_store: ConfigStore,
    config: Config,
    registry: DeviceRegistry,
    revision: u64,
}

impl DaemonInner {
    fn bump_revision(&mut self, rev_tx: &watch::Sender<u64>) {
        self.revision = self.revision.saturating_add(1);
        let _ = rev_tx.send(self.revision);
    }

    fn snapshot(&self) -> DaemonSnapshot {
        self.registry.build_snapshot(
            self.daemon_instance_id.clone(),
            self.revision,
            &self.config.settings,
        )
    }
}

/// Running daemon handle (also used directly in integration tests).
pub struct Daemon {
    inner: Arc<Mutex<DaemonInner>>,
    rev_tx: watch::Sender<u64>,
    _rev_rx: watch::Receiver<u64>,
    settings_cache: Arc<Mutex<Settings>>,
    discovery_flag: Arc<AtomicBool>,
    mdns_query_notify: Arc<Notify>,
    throttle: ThrottleQueue,
    socket_path: PathBuf,
    arp_path: PathBuf,
    shutdown_tx: watch::Sender<bool>,
}

impl Daemon {
    pub async fn start(opts: DaemonOptions) -> Result<Arc<Self>, Box<dyn std::error::Error + Send + Sync>> {
        let config = opts.config_store.load()?;
        let settings_cache = Arc::new(Mutex::new(config.settings.clone()));
        let discovery_flag = Arc::new(AtomicBool::new(config.settings.discovery_enabled));

        let mut registry = DeviceRegistry::new();
        registry.seed_from_config(&config);

        let daemon_instance_id = generate_instance_id();
        let initial_rev = 1u64;
        let (rev_tx, rev_rx) = watch::channel(initial_rev);
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);

        let inner = Arc::new(Mutex::new(DaemonInner {
            daemon_instance_id,
            config_store: opts.config_store,
            config,
            registry,
            revision: initial_rev,
        }));

        let inner_cb = Arc::clone(&inner);
        let rev_tx_cb = rev_tx.clone();
        let throttle = ThrottleQueue::new(
            Arc::clone(&settings_cache),
            shutdown_tx.subscribe(),
            Arc::new(move |id, res| {
                let mut guard = lock_unpoisoned(&inner_cb);
                if let Some(rec) = guard.registry.get_mut(&id) {
                    match res {
                        Ok(state) => {
                            rec.online = true;
                            rec.state = state.clamped();
                            rec.error_kind = None;
                            rec.error_message = None;
                        }
                        Err((kind, msg)) => {
                            rec.online = false;
                            rec.error_kind = Some(kind);
                            rec.error_message = Some(msg);
                        }
                    }
                    guard.bump_revision(&rev_tx_cb);
                }
            }),
        );

        let daemon = Arc::new(Self {
            inner,
            rev_tx,
            _rev_rx: rev_rx,
            settings_cache,
            discovery_flag,
            mdns_query_notify: Arc::new(Notify::new()),
            throttle,
            socket_path: opts.socket_path.clone(),
            arp_path: opts.arp_path.clone(),
            shutdown_tx,
        });

        if let Some(parent) = opts.socket_path.parent() {
            fs::create_dir_all(parent)?;
        }

        // Retry stale-socket cleanup + bind briefly to survive fast systemd restarts.
        let mut listener = None;
        for attempt in 0..5 {
            if opts.socket_path.exists() {
                match std::os::unix::net::UnixStream::connect(&opts.socket_path) {
                    Ok(_) => {
                        if attempt < 4 {
                            tokio::time::sleep(Duration::from_millis(100)).await;
                            continue;
                        }
                        return Err(format!(
                            "socket {} is already in use by another keylightd instance",
                            opts.socket_path.display()
                        )
                        .into());
                    }
                    Err(_) => {
                        let _ = fs::remove_file(&opts.socket_path);
                    }
                }
            }
            match UnixListener::bind(&opts.socket_path) {
                Ok(l) => {
                    listener = Some(l);
                    break;
                }
                Err(e) if attempt < 4 && e.kind() == std::io::ErrorKind::AddrInUse => {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                Err(e) => return Err(e.into()),
            }
        }
        let listener = listener.expect("socket bind loop must return or set listener");
        fs::set_permissions(&opts.socket_path, fs::Permissions::from_mode(0o600))?;
        info!("keylightd listening on {}", opts.socket_path.display());

        // Spawn Unix socket accept loop.
        let d_accept = Arc::clone(&daemon);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    res = listener.accept() => {
                        match res {
                            Ok((stream, _)) => {
                                let d = Arc::clone(&d_accept);
                                tokio::spawn(async move {
                                    handle_client(d, stream).await;
                                });
                            }
                            Err(e) => {
                                debug!("accept error: {e}");
                            }
                        }
                    }
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            break;
                        }
                    }
                }
            }
        });

        // Spawn initial + periodic 30s concurrent read-only refresh loop.
        let d_poll = Arc::clone(&daemon);
        let poll_interval = opts.manual_poll_interval;
        let mut shutdown_poll = daemon.shutdown_tx.subscribe();
        tokio::spawn(async move {
            d_poll.refresh_all_lights().await;
            let mut interval = tokio::time::interval(poll_interval);
            interval.tick().await;
            loop {
                tokio::select! {
                    _ = interval.tick() => {
                        d_poll.refresh_all_lights().await;
                    }
                    _ = shutdown_poll.changed() => {
                        if *shutdown_poll.borrow() {
                            break;
                        }
                    }
                }
            }
        });

        // Spawn mDNS discovery if enabled.
        if opts.enable_mdns {
            let (mdns_tx, mut mdns_rx) = mpsc::channel::<MdnsEvent>(64);
            let inner_mdns = Arc::clone(&daemon.inner);
            let _mdns_handle = spawn_mdns_browser(
                Arc::clone(&daemon.discovery_flag),
                move || lock_unpoisoned(&inner_mdns).registry.offline_mdns_instances(),
                Arc::clone(&daemon.mdns_query_notify),
                mdns_tx,
                daemon.shutdown_tx.subscribe(),
            );
            let d_mdns = Arc::clone(&daemon);
            let mut shutdown_mdns = daemon.shutdown_tx.subscribe();
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        Some(ev) = mdns_rx.recv() => {
                            d_mdns.handle_mdns_event(ev).await;
                        }
                        _ = shutdown_mdns.changed() => {
                            if *shutdown_mdns.borrow() {
                                break;
                            }
                        }
                    }
                }
            });
        }

        Ok(daemon)
    }

    pub fn shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
        let _ = fs::remove_file(&self.socket_path);
    }

    async fn handle_mdns_event(&self, ev: MdnsEvent) {
        match ev {
            MdnsEvent::ServiceUp {
                instance,
                ip,
                port,
                ..
            } => {
                let ip_str = ip.to_string();
                let timeout_s = lock_unpoisoned(&self.settings_cache).http_timeout_s;
                let probe_res = elgato::probe(&ip_str, port, timeout_s).await;
                let (probed_info, state, probe_err) = match probe_res {
                    Ok(info) => match elgato::get_lights(&ip_str, port, timeout_s).await {
                        Ok(st) => (Some(info), Some(st), None),
                        Err(e) => (Some(info), None, Some((e.kind(), e.to_string()))),
                    },
                    Err(e) => (None, None, Some((e.kind(), e.to_string()))),
                };

                let resolved_id = resolve_id_fallback(
                    probed_info.as_ref().map(|i| i.id.as_str()),
                    &ip_str,
                    &self.arp_path,
                );

                let mut guard = lock_unpoisoned(&self.inner);
                let mut candidate_cfg = guard.config.clone();
                guard.registry.upsert_discovered(
                    &mut candidate_cfg,
                    &instance,
                    &ip_str,
                    port,
                    &resolved_id,
                    probed_info.as_ref(),
                    state,
                    probe_err,
                );
                if let Err(e) = guard.config_store.save(&candidate_cfg) {
                    warn!("failed to save discovered device config: {e}");
                } else {
                    guard.config = candidate_cfg;
                }
                guard.bump_revision(&self.rev_tx);
            }
            MdnsEvent::ServiceDown { instance } => {
                let mut guard = lock_unpoisoned(&self.inner);
                guard.registry.handle_mdns_removed(&instance);
                guard.bump_revision(&self.rev_tx);
            }
        }
    }

    /// Concurrently refresh all known lights (manual + discovered) using strictly read-only GETs.
    pub async fn refresh_all_lights(&self) {
        enum RefreshResult {
            Manual {
                id: String,
                ip: String,
                port: u16,
                res: Result<(LightInfo, LightState), (ProbeErrorKind, String)>,
            },
            Discovered {
                id: String,
                res: Result<LightState, (ProbeErrorKind, String)>,
            },
        }

        let targets: Vec<(String, String, u16, bool, bool)> = {
            let guard = lock_unpoisoned(&self.inner);
            guard
                .registry
                .iter()
                .map(|r| (r.id.clone(), r.ip.clone(), r.port, r.is_manual, r.online))
                .collect()
        };

        if targets.is_empty() {
            return;
        }

        let timeout_s = lock_unpoisoned(&self.settings_cache).http_timeout_s;
        let mut join_set = JoinSet::new();

        for (id, ip, port, is_manual, online) in targets {
            join_set.spawn(async move {
                if is_manual || !online {
                    let res = match elgato::probe(&ip, port, timeout_s).await {
                        Ok(info) => match elgato::get_lights(&ip, port, timeout_s).await {
                            Ok(st) => Ok((info, st)),
                            Err(e) => Err((e.kind(), e.to_string())),
                        },
                        Err(e) => Err((e.kind(), e.to_string())),
                    };
                    RefreshResult::Manual { id, ip, port, res }
                } else {
                    let res = elgato::get_lights(&ip, port, timeout_s)
                        .await
                        .map_err(|e| (e.kind(), e.to_string()));
                    RefreshResult::Discovered { id, res }
                }
            });
        }

        let mut results = Vec::new();
        while let Some(res) = join_set.join_next().await {
            if let Ok(item) = res {
                results.push(item);
            }
        }

        let mut guard = lock_unpoisoned(&self.inner);
        let mut candidate_cfg = guard.config.clone();
        let mut any_changed = false;

        for item in results {
            match item {
                RefreshResult::Manual { id, ip, port, res } => {
                    if guard.registry.apply_manual_poll_result(
                        &mut candidate_cfg,
                        &id,
                        &ip,
                        port,
                        res,
                    ) {
                        any_changed = true;
                    }
                }
                RefreshResult::Discovered { id, res } => {
                    if guard.registry.apply_discovered_refresh_result(&id, res) {
                        any_changed = true;
                    }
                }
            }
        }

        if any_changed {
            if candidate_cfg != guard.config {
                let _ = guard.config_store.save(&candidate_cfg);
                guard.config = candidate_cfg;
            }
            guard.bump_revision(&self.rev_tx);
        }
    }

    pub async fn poll_all_manual_lights(&self) {
        self.refresh_all_lights().await;
    }

    pub async fn handle_request(&self, req: Request) -> Response {
        match req {
            Request::Snapshot => {
                let guard = lock_unpoisoned(&self.inner);
                Response::ok_snapshot(guard.snapshot())
            }
            Request::Refresh => {
                if self.discovery_flag.load(Ordering::Relaxed) {
                    self.mdns_query_notify.notify_one();
                }
                self.refresh_all_lights().await;
                let guard = lock_unpoisoned(&self.inner);
                Response::ok_snapshot(guard.snapshot())
            }
            Request::WatchOnce {
                since,
                timeout_secs,
            } => {
                let mut rx = self.rev_tx.subscribe();
                let current_rev = *rx.borrow_and_update();
                if current_rev != since {
                    let guard = lock_unpoisoned(&self.inner);
                    return Response::ok_watch(guard.snapshot(), false);
                }
                let secs = timeout_secs.unwrap_or(30).clamp(1, 120);
                let timed_out = tokio::time::timeout(
                    Duration::from_secs(secs),
                    rx.wait_for(|&r| r != since),
                )
                .await
                .is_err();
                let guard = lock_unpoisoned(&self.inner);
                Response::ok_watch(guard.snapshot(), timed_out)
            }
            Request::Toggle { id } => {
                let (ip, port, next_on, timeout_s) = {
                    let guard = lock_unpoisoned(&self.inner);
                    let Some(rec) = guard.registry.get(&id) else {
                        return Response::err(ErrorKind::NotFound, format!("light {id} not found"));
                    };
                    if !rec.online {
                        return Response::err(
                            ErrorKind::Unreachable,
                            format!("light {} is offline", rec.display_name()),
                        );
                    }
                    (
                        rec.ip.clone(),
                        rec.port,
                        !rec.state.on,
                        guard.config.settings.http_timeout_s,
                    )
                };

                let patch = LightPatch {
                    on: Some(next_on),
                    ..Default::default()
                };
                match elgato::set_lights(&ip, port, timeout_s, patch).await {
                    Ok(state) => {
                        let mut guard = lock_unpoisoned(&self.inner);
                        if let Some(rec) = guard.registry.get_mut(&id) {
                            rec.online = true;
                            rec.state = state.clamped();
                            rec.error_kind = None;
                            rec.error_message = None;
                        }
                        guard.bump_revision(&self.rev_tx);
                        Response::ok_snapshot(guard.snapshot())
                    }
                    Err(e) => {
                        let kind: ErrorKind = e.kind().into();
                        let msg = e.to_string();
                        let mut guard = lock_unpoisoned(&self.inner);
                        if let Some(rec) = guard.registry.get_mut(&id) {
                            rec.online = false;
                            rec.error_kind = Some(e.kind());
                            rec.error_message = Some(msg.clone());
                        }
                        guard.bump_revision(&self.rev_tx);
                        Response::err(kind, msg)
                    }
                }
            }
            Request::ToggleAll { state } => {
                let (targets, timeout_s) = {
                    let guard = lock_unpoisoned(&self.inner);
                    (
                        guard
                            .registry
                            .compute_toggle_all_targets(&guard.config.settings, state),
                        guard.config.settings.http_timeout_s,
                    )
                };

                let mut handles = Vec::with_capacity(targets.len());
                for (id, ip, port, target_on) in targets {
                    handles.push(tokio::spawn(async move {
                        let patch = LightPatch {
                            on: Some(target_on),
                            ..Default::default()
                        };
                        let res = elgato::set_lights(&ip, port, timeout_s, patch)
                            .await
                            .map_err(|e| (e.kind(), e.to_string()));
                        (id, res)
                    }));
                }

                let mut results = Vec::new();
                for h in handles {
                    if let Ok(item) = h.await {
                        results.push(item);
                    }
                }

                let mut guard = lock_unpoisoned(&self.inner);
                for (id, res) in results {
                    if let Some(rec) = guard.registry.get_mut(&id) {
                        match res {
                            Ok(st) => {
                                rec.online = true;
                                rec.state = st.clamped();
                                rec.error_kind = None;
                                rec.error_message = None;
                            }
                            Err((kind, msg)) => {
                                rec.online = false;
                                rec.error_kind = Some(kind);
                                rec.error_message = Some(msg);
                            }
                        }
                    }
                }
                guard.bump_revision(&self.rev_tx);
                Response::ok_snapshot(guard.snapshot())
            }
            Request::Set {
                id,
                on,
                brightness,
                temperature,
                wait,
            } => {
                let patch = LightPatch {
                    on,
                    brightness: brightness.map(keylight_core::color::clamp_brightness),
                    temperature: temperature.map(keylight_core::color::clamp_temperature),
                };
                if patch.is_empty() {
                    return Response::err(
                        ErrorKind::InvalidInput,
                        "at least one of on, brightness, or temperature must be specified",
                    );
                }
                let endpoint = {
                    let mut guard = lock_unpoisoned(&self.inner);
                    let Some(rec) = guard.registry.get_mut(&id) else {
                        return Response::err(ErrorKind::NotFound, format!("light {id} not found"));
                    };
                    let mut optimistic_changed = false;
                    if let Some(v) = patch.on {
                        if rec.state.on != v {
                            rec.state.on = v;
                            optimistic_changed = true;
                        }
                    }
                    if let Some(v) = patch.brightness {
                        if rec.state.brightness != v {
                            rec.state.brightness = v;
                            optimistic_changed = true;
                        }
                    }
                    if let Some(v) = patch.temperature {
                        if rec.state.temperature != v {
                            rec.state.temperature = v;
                            optimistic_changed = true;
                        }
                    }
                    let ep = DeviceEndpoint {
                        ip: rec.ip.clone(),
                        port: rec.port,
                    };
                    if optimistic_changed {
                        guard.bump_revision(&self.rev_tx);
                    }
                    ep
                };

                if wait.unwrap_or(false) {
                    let (tx, rx) = oneshot::channel();
                    self.throttle.enqueue(id, endpoint, patch, Some(tx));
                    match rx.await {
                        Ok(Ok(_)) => {
                            let guard = lock_unpoisoned(&self.inner);
                            Response::ok_snapshot(guard.snapshot())
                        }
                        Ok(Err((kind, msg))) => Response::err(kind.into(), msg),
                        Err(_) => Response::err(ErrorKind::Internal, "throttle waiter dropped"),
                    }
                } else {
                    self.throttle.enqueue(id, endpoint, patch, None);
                    let guard = lock_unpoisoned(&self.inner);
                    Response::ok_snapshot(guard.snapshot())
                }
            }
            Request::AddManual {
                ip,
                port,
                name,
                force,
            } => {
                let ip = ip.trim().to_string();
                if ip.parse::<Ipv4Addr>().is_err() {
                    return Response::err(
                        ErrorKind::InvalidInput,
                        format!("invalid IPv4 address: {ip}"),
                    );
                }
                let port = port.unwrap_or(DEFAULT_ELGATO_PORT);
                let force = force.unwrap_or(false);
                let timeout_s = lock_unpoisoned(&self.settings_cache).http_timeout_s;

                let probe_res = elgato::probe(&ip, port, timeout_s).await;
                match probe_res {
                    Ok(info) => {
                        let (state, state_err) = match elgato::get_lights(&ip, port, timeout_s).await
                        {
                            Ok(st) => (Some(st), None),
                            Err(e) => (None, Some((e.kind(), e.to_string()))),
                        };
                        let mut guard = lock_unpoisoned(&self.inner);
                        let mut candidate = guard.config.clone();
                        let fallback_name = name
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or(&info.display_name)
                            .to_string();
                        guard.registry.upsert_manual(
                            &mut candidate,
                            info.id.clone(),
                            ip,
                            port,
                            fallback_name,
                            Some(&info),
                            state,
                            state_err,
                        );
                        if let Some(custom) = name.as_deref().map(str::trim).filter(|s| !s.is_empty())
                        {
                            candidate.apply_rename(&info.id, custom);
                            guard.registry.sync_labels_from_config(&candidate);
                        }
                        if let Err(e) = guard.config_store.save(&candidate) {
                            return Response::err(ErrorKind::ConfigSaveError, e.to_string());
                        }
                        guard.config = candidate;
                        guard.bump_revision(&self.rev_tx);
                        Response::ok_snapshot(guard.snapshot())
                    }
                    Err(e) => {
                        let kind = e.kind();
                        let can_force = force
                            && matches!(
                                kind,
                                ProbeErrorKind::Unreachable | ProbeErrorKind::LightRefused
                            );
                        if !can_force {
                            return Response::err(kind.into(), e.to_string());
                        }
                        let resolved_id = resolve_id_fallback(None, &ip, &self.arp_path);
                        let fallback_name = name
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string)
                            .unwrap_or_else(|| format!("Key Light ({ip})"));
                        let mut guard = lock_unpoisoned(&self.inner);
                        let mut candidate = guard.config.clone();
                        guard.registry.upsert_manual(
                            &mut candidate,
                            resolved_id,
                            ip,
                            port,
                            fallback_name,
                            None,
                            None,
                            Some((kind, e.to_string())),
                        );
                        if let Err(save_err) = guard.config_store.save(&candidate) {
                            return Response::err(ErrorKind::ConfigSaveError, save_err.to_string());
                        }
                        guard.config = candidate;
                        guard.bump_revision(&self.rev_tx);
                        Response::ok_snapshot(guard.snapshot())
                    }
                }
            }
            Request::ChangeIp {
                id,
                ip,
                port,
                force,
            } => {
                let ip = ip.trim().to_string();
                if ip.parse::<Ipv4Addr>().is_err() {
                    return Response::err(
                        ErrorKind::InvalidInput,
                        format!("invalid IPv4 address: {ip}"),
                    );
                }
                let port = port.unwrap_or(DEFAULT_ELGATO_PORT);
                let force = force.unwrap_or(false);
                let (exists_manual, display_name, timeout_s) = {
                    let guard = lock_unpoisoned(&self.inner);
                    let Some(rec) = guard.registry.get(&id) else {
                        return Response::err(ErrorKind::NotFound, format!("light {id} not found"));
                    };
                    (
                        rec.is_manual,
                        rec.display_name().to_string(),
                        guard.config.settings.http_timeout_s,
                    )
                };
                if !exists_manual {
                    return Response::err(
                        ErrorKind::InvalidInput,
                        format!("light {id} is not a manual light"),
                    );
                }

                match elgato::probe(&ip, port, timeout_s).await {
                    Ok(info) => {
                        if !keylight_core::device::is_placeholder_id(&id) && info.id != id {
                            return Response::err(
                                ErrorKind::MacMismatch,
                                format!(
                                    "Different Key Light ({}) responded at {ip}:{port}",
                                    info.display_name
                                ),
                            );
                        }
                        let (state, state_err) = match elgato::get_lights(&ip, port, timeout_s).await
                        {
                            Ok(st) => (Some(st), None),
                            Err(e) => (None, Some((e.kind(), e.to_string()))),
                        };
                        let mut guard = lock_unpoisoned(&self.inner);
                        let mut candidate = guard.config.clone();
                        // Remove old manual entry and migrate any IP_* placeholder ID without leaving orphans.
                        candidate
                            .manual_lights
                            .retain(|m| m.id.as_deref() != Some(&id));
                        guard.registry.upsert_manual(
                            &mut candidate,
                            info.id.clone(),
                            ip,
                            port,
                            display_name,
                            Some(&info),
                            state,
                            state_err,
                        );
                        if is_placeholder_id(&id) && info.id != id {
                            guard
                                .registry
                                .migrate_placeholder_on_change_ip(&mut candidate, &id, &info.id);
                            guard.registry.sync_labels_from_config(&candidate);
                        }
                        if let Err(e) = guard.config_store.save(&candidate) {
                            return Response::err(ErrorKind::ConfigSaveError, e.to_string());
                        }
                        guard.config = candidate;
                        guard.bump_revision(&self.rev_tx);
                        Response::ok_snapshot(guard.snapshot())
                    }
                    Err(e) => {
                        let kind = e.kind();
                        let can_force = force
                            && matches!(
                                kind,
                                ProbeErrorKind::Unreachable | ProbeErrorKind::LightRefused
                            );
                        if !can_force {
                            return Response::err(kind.into(), e.to_string());
                        }
                        let mut guard = lock_unpoisoned(&self.inner);
                        let mut candidate = guard.config.clone();
                        candidate
                            .manual_lights
                            .retain(|m| m.id.as_deref() != Some(&id));
                        guard.registry.upsert_manual(
                            &mut candidate,
                            id,
                            ip,
                            port,
                            display_name,
                            None,
                            None,
                            Some((kind, e.to_string())),
                        );
                        if let Err(save_err) = guard.config_store.save(&candidate) {
                            return Response::err(ErrorKind::ConfigSaveError, save_err.to_string());
                        }
                        guard.config = candidate;
                        guard.bump_revision(&self.rev_tx);
                        Response::ok_snapshot(guard.snapshot())
                    }
                }
            }
            Request::RemoveManual { id } => {
                let mut guard = lock_unpoisoned(&self.inner);
                let mut candidate = guard.config.clone();
                // Check existence first
                let existed = guard
                    .registry
                    .get(&id)
                    .map(|r| r.is_manual)
                    .unwrap_or(false)
                    || candidate
                        .manual_lights
                        .iter()
                        .any(|m| m.id.as_deref() == Some(&id));
                if !existed {
                    return Response::err(ErrorKind::NotFound, format!("manual light {id} not found"));
                }

                // Save config before mutating live registry.
                candidate
                    .manual_lights
                    .retain(|m| m.id.as_deref() != Some(&id));
                if let Err(e) = guard.config_store.save(&candidate) {
                    return Response::err(ErrorKind::ConfigSaveError, e.to_string());
                }
                guard.config = candidate;
                let mut dummy = guard.config.clone();
                guard.registry.remove_manual(&mut dummy, &id);
                guard.bump_revision(&self.rev_tx);
                Response::ok_snapshot(guard.snapshot())
            }
            Request::Retry { id } => {
                let (ip, port, timeout_s) = {
                    let guard = lock_unpoisoned(&self.inner);
                    let Some(rec) = guard.registry.get(&id) else {
                        return Response::err(ErrorKind::NotFound, format!("light {id} not found"));
                    };
                    (
                        rec.ip.clone(),
                        rec.port,
                        guard.config.settings.http_timeout_s,
                    )
                };
                let probe_res = match elgato::probe(&ip, port, timeout_s).await {
                    Ok(info) => match elgato::get_lights(&ip, port, timeout_s).await {
                        Ok(st) => Ok((info, st)),
                        Err(e) => Err((e.kind(), e.to_string())),
                    },
                    Err(e) => Err((e.kind(), e.to_string())),
                };

                let mut guard = lock_unpoisoned(&self.inner);
                let mut candidate = guard.config.clone();
                guard
                    .registry
                    .apply_manual_poll_result(&mut candidate, &id, &ip, port, probe_res);
                if candidate != guard.config {
                    if let Err(e) = guard.config_store.save(&candidate) {
                        return Response::err(ErrorKind::ConfigSaveError, e.to_string());
                    }
                    guard.config = candidate;
                }
                guard.bump_revision(&self.rev_tx);
                Response::ok_snapshot(guard.snapshot())
            }
            Request::Rename { id, label } => {
                let mut guard = lock_unpoisoned(&self.inner);
                if guard.registry.get(&id).is_none() && !guard.config.devices.contains_key(&id) {
                    return Response::err(ErrorKind::NotFound, format!("light {id} not found"));
                }
                let mut candidate = guard.config.clone();
                // Ignore blank/whitespace-only renames as no-op.
                if !candidate.apply_rename(&id, &label) {
                    return Response::ok_snapshot(guard.snapshot());
                }
                // Save-before-commit invariant: never mutate displayed label if disk save fails.
                if let Err(e) = guard.config_store.save(&candidate) {
                    return Response::err(ErrorKind::ConfigSaveError, e.to_string());
                }
                guard.config = candidate;
                let cfg_clone = guard.config.clone();
                guard.registry.sync_labels_from_config(&cfg_clone);
                guard.bump_revision(&self.rev_tx);
                Response::ok_snapshot(guard.snapshot())
            }
            Request::ResetLabel { id } => {
                let mut guard = lock_unpoisoned(&self.inner);
                if guard.registry.get(&id).is_none() && !guard.config.devices.contains_key(&id) {
                    return Response::err(ErrorKind::NotFound, format!("light {id} not found"));
                }
                let mut candidate = guard.config.clone();
                candidate.apply_reset_label(&id);
                if let Err(e) = guard.config_store.save(&candidate) {
                    return Response::err(ErrorKind::ConfigSaveError, e.to_string());
                }
                guard.config = candidate;
                let cfg_clone = guard.config.clone();
                guard.registry.sync_labels_from_config(&cfg_clone);
                guard.bump_revision(&self.rev_tx);
                Response::ok_snapshot(guard.snapshot())
            }
            Request::SettingsGet => {
                let guard = lock_unpoisoned(&self.inner);
                Response::ok_settings(guard.config.settings.clone())
            }
            Request::SettingsSet { patch } => {
                let mut guard = lock_unpoisoned(&self.inner);
                let mut candidate = guard.config.clone();
                candidate.settings.apply_patch(patch);
                if let Err(e) = guard.config_store.save(&candidate) {
                    return Response::err(ErrorKind::ConfigSaveError, e.to_string());
                }
                guard.config = candidate;
                *lock_unpoisoned(&self.settings_cache) = guard.config.settings.clone();
                self.discovery_flag
                    .store(guard.config.settings.discovery_enabled, Ordering::Relaxed);
                guard.bump_revision(&self.rev_tx);
                Response::ok_settings(guard.config.settings.clone())
            }
            Request::SettingsReset => {
                let mut guard = lock_unpoisoned(&self.inner);
                let mut candidate = guard.config.clone();
                candidate.settings = Settings::default();
                if let Err(e) = guard.config_store.save(&candidate) {
                    return Response::err(ErrorKind::ConfigSaveError, e.to_string());
                }
                guard.config = candidate;
                *lock_unpoisoned(&self.settings_cache) = guard.config.settings.clone();
                self.discovery_flag
                    .store(guard.config.settings.discovery_enabled, Ordering::Relaxed);
                guard.bump_revision(&self.rev_tx);
                Response::ok_settings(guard.config.settings.clone())
            }
        }
    }
}

async fn handle_client(daemon: Arc<Daemon>, stream: UnixStream) {
    let (reader, mut writer) = stream.into_split();
    let mut reader = BufReader::new(reader.take(MAX_IPC_LINE_BYTES as u64));
    let mut line = String::new();
    match reader.read_line(&mut line).await {
        Ok(0) => return,
        Ok(_) => {}
        Err(e) => {
            debug!("failed reading IPC line: {e}");
            return;
        }
    }

    let resp = match serde_json::from_str::<Request>(line.trim()) {
        Ok(req) => daemon.handle_request(req).await,
        Err(e) => Response::err(ErrorKind::InvalidInput, format!("invalid request JSON: {e}")),
    };

    if let Ok(mut out) = serde_json::to_string(&resp) {
        out.push('\n');
        let _ = writer.write_all(out.as_bytes()).await;
    }
}
