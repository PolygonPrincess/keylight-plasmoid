use bytes::Bytes;
use http::{Method, Response as HttpResponse, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use keylight_core::config::{ConfigStore, MasterPowerMode, SettingsPatch};
use keylight_core::ipc::{ErrorKind, Request, Response};
use keylightd::daemon::{Daemon, DaemonOptions};
use serde_json::Value;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::TempDir;
use tokio::net::TcpListener;

struct MockLightState {
    id: String,
    name: String,
    on: bool,
    brightness: i64,
    temperature: i64,
    put_log: Vec<Value>,
}

async fn spawn_mock_light(id: &str, name: &str, on: bool) -> (u16, Arc<Mutex<MockLightState>>) {
    let state = Arc::new(Mutex::new(MockLightState {
        id: id.to_string(),
        name: name.to_string(),
        on,
        brightness: 50,
        temperature: 200,
        put_log: Vec::new(),
    }));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let state_clone = Arc::clone(&state);

    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let st = Arc::clone(&state_clone);
            tokio::spawn(async move {
                let io = TokioIo::new(stream);
                let svc = service_fn(move |req: http::Request<hyper::body::Incoming>| {
                    let st = Arc::clone(&st);
                    async move {
                        let path = req.uri().path().to_string();
                        let method = req.method().clone();
                        let body = req.into_body().collect().await.unwrap().to_bytes();

                        let resp_body = if path == "/elgato/accessory-info" {
                            let guard = st.lock().unwrap();
                            serde_json::json!({
                                "productName": "Elgato Key Light",
                                "macAddress": guard.id,
                                "displayName": guard.name,
                            })
                            .to_string()
                        } else if path == "/elgato/lights" {
                            let mut guard = st.lock().unwrap();
                            if method == Method::PUT {
                                let json: Value = serde_json::from_slice(&body).unwrap();
                                guard.put_log.push(json.clone());
                                if let Some(first) = json["lights"].as_array().and_then(|a| a.first()) {
                                    if let Some(v) = first.get("on").and_then(|v| v.as_i64()) {
                                        guard.on = v != 0;
                                    }
                                    if let Some(v) = first.get("brightness").and_then(|v| v.as_i64()) {
                                        guard.brightness = v;
                                    }
                                    if let Some(v) = first.get("temperature").and_then(|v| v.as_i64()) {
                                        guard.temperature = v;
                                    }
                                }
                            }
                            serde_json::json!({
                                "numberOfLights": 1,
                                "lights": [{
                                    "on": if guard.on { 1 } else { 0 },
                                    "brightness": guard.brightness,
                                    "temperature": guard.temperature
                                }]
                            })
                            .to_string()
                        } else {
                            return Ok::<_, std::convert::Infallible>(
                                HttpResponse::builder()
                                    .status(StatusCode::NOT_FOUND)
                                    .body(Full::new(Bytes::new()))
                                    .unwrap(),
                            );
                        };
                        Ok::<_, std::convert::Infallible>(HttpResponse::new(Full::new(
                            Bytes::from(resp_body),
                        )))
                    }
                });
                let _ = http1::Builder::new().serve_connection(io, svc).await;
            });
        }
    });
    (port, state)
}

fn ipc_call(socket: &Path, req: &Request) -> Response {
    let mut stream = UnixStream::connect(socket).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut line = serde_json::to_string(req).unwrap();
    line.push('\n');
    stream.write_all(line.as_bytes()).unwrap();
    let mut reader = BufReader::new(stream);
    let mut out = String::new();
    reader.read_line(&mut out).unwrap();
    serde_json::from_str(out.trim()).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ipc_socket_permissions_watch_once_clamping_and_master_modes() {
    let tmp = TempDir::new().unwrap();
    let cfg_dir = tmp.path().join("cfg");
    let sock_path = tmp.path().join("keylight-test.sock");

    let (port1, st1) = spawn_mock_light("AA:AA:AA:AA:AA:01", "Light One", true).await;
    let (port2, st2) = spawn_mock_light("AA:AA:AA:AA:AA:02", "Light Two", false).await;

    let daemon = Daemon::start(DaemonOptions {
        socket_path: sock_path.clone(),
        config_store: ConfigStore::from_dir(cfg_dir.clone()),
        enable_mdns: false,
        manual_poll_interval: Duration::from_secs(300),
        arp_path: tmp.path().join("no-arp"),
    })
    .await
    .unwrap();

    // Socket permissions must be 0600.
    let mode = fs::metadata(&sock_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);

    // Add both mock lights manually.
    let r1 = daemon
        .handle_request(Request::AddManual {
            ip: "127.0.0.1".to_string(),
            port: Some(port1),
            name: None,
            force: Some(false),
        })
        .await;
    assert!(r1.ok);
    let r2 = daemon
        .handle_request(Request::AddManual {
            ip: "127.0.0.1".to_string(),
            port: Some(port2),
            name: None,
            force: Some(false),
        })
        .await;
    assert!(r2.ok);
    tokio::time::sleep(Duration::from_millis(50)).await;
    let rev = daemon
        .handle_request(Request::Snapshot)
        .await
        .snapshot
        .unwrap()
        .revision;

    // watch-once with current revision times out when nothing changes.
    let timeout_resp = daemon
        .handle_request(Request::WatchOnce {
            since: rev,
            timeout_secs: Some(1),
        })
        .await;
    assert!(timeout_resp.ok);
    assert!(
        timeout_resp.timed_out,
        "expected timed_out=true, got {timeout_resp:?} (since={rev})"
    );

    // watch-once wakes immediately when a rename happens.
    let d_wake = Arc::clone(&daemon);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(80)).await;
        d_wake
            .handle_request(Request::Rename {
                id: "AAAAAAAAAA01".to_string(),
                label: "Key Left".to_string(),
            })
            .await;
    });
    let wake_resp = daemon
        .handle_request(Request::WatchOnce {
            since: rev,
            timeout_secs: Some(5),
        })
        .await;
    assert!(wake_resp.ok);
    assert!(!wake_resp.timed_out);
    let snap = wake_resp.snapshot.unwrap();
    assert_eq!(
        snap.lights
            .iter()
            .find(|l| l.id == "AAAAAAAAAA01")
            .unwrap()
            .display_name,
        "Key Left"
    );

    // Clamping via IPC `set` with wait=true.
    let set_resp = daemon
        .handle_request(Request::Set {
            id: "AAAAAAAAAA01".to_string(),
            on: None,
            brightness: Some(0),
            temperature: Some(999),
            wait: Some(true),
        })
        .await;
    assert!(set_resp.ok);
    {
        let g1 = st1.lock().unwrap();
        assert_eq!(g1.brightness, 1);
        assert_eq!(g1.temperature, 344);
    }

    // Master AnyOn semantics: Light 1 is ON, Light 2 is OFF -> ToggleAll turns Light 1 OFF.
    let ta1 = daemon
        .handle_request(Request::ToggleAll { state: None })
        .await;
    assert!(ta1.ok);
    assert!(!st1.lock().unwrap().on);
    assert!(!st2.lock().unwrap().on);

    // Switch to AnyOff: Light 1 is OFF, Light 2 is OFF -> ToggleAll turns both ON.
    let _ = daemon
        .handle_request(Request::SettingsSet {
            patch: SettingsPatch {
                master_power_mode: Some(MasterPowerMode::AnyOff),
                ..Default::default()
            },
        })
        .await;
    let ta2 = daemon
        .handle_request(Request::ToggleAll { state: None })
        .await;
    assert!(ta2.ok);
    assert!(st1.lock().unwrap().on);
    assert!(st2.lock().unwrap().on);

    // Synchronous socket round-trip check.
    let sync_snap = ipc_call(&sock_path, &Request::Snapshot);
    assert!(sync_snap.ok);
    assert_eq!(sync_snap.snapshot.unwrap().total_count, 2);

    // Rename save error must not overwrite displayed label when config.json cannot be replaced.
    let cfg_file = cfg_dir.join("config.json");
    let backup = fs::read(&cfg_file).unwrap();
    fs::remove_file(&cfg_file).unwrap();
    fs::create_dir(&cfg_file).unwrap();
    let fail_rename = daemon
        .handle_request(Request::Rename {
            id: "AAAAAAAAAA01".to_string(),
            label: "Should Fail".to_string(),
        })
        .await;
    fs::remove_dir(&cfg_file).unwrap();
    fs::write(&cfg_file, backup).unwrap();
    assert!(!fail_rename.ok);
    assert_eq!(fail_rename.error_kind, Some(ErrorKind::ConfigSaveError));

    let after_fail = daemon.handle_request(Request::Snapshot).await;
    assert_eq!(
        after_fail
            .snapshot
            .unwrap()
            .lights
            .iter()
            .find(|l| l.id == "AAAAAAAAAA01")
            .unwrap()
            .display_name,
        "Key Left"
    );

    // Rapid slider coalescing: 8 rapid Set calls should coalesce into <= 2 PUTs with final value 80.
    st1.lock().unwrap().put_log.clear();
    for step in 1..=7 {
        let _ = daemon
            .handle_request(Request::Set {
                id: "AAAAAAAAAA01".to_string(),
                on: None,
                brightness: Some(step * 10),
                temperature: None,
                wait: Some(false),
            })
            .await;
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let final_set = daemon
        .handle_request(Request::Set {
            id: "AAAAAAAAAA01".to_string(),
            on: None,
            brightness: Some(80),
            temperature: None,
            wait: Some(true),
        })
        .await;
    assert!(final_set.ok);
    {
        let g1 = st1.lock().unwrap();
        assert_eq!(g1.brightness, 80);
        assert!(
            g1.put_log.len() <= 2,
            "expected coalescing to <= 2 PUTs, got {}",
            g1.put_log.len()
        );
    }

    // End-to-end keylight-ctl CLI binary test against the live daemon socket.
    let ctl_bin = {
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let workspace_root = manifest_dir.parent().unwrap().parent().unwrap();
        let release_bin = workspace_root.join("target/release/keylight-ctl");
        let debug_bin = workspace_root.join("target/debug/keylight-ctl");
        if release_bin.exists() {
            release_bin
        } else {
            debug_bin
        }
    };
    if ctl_bin.exists() {
        let run_ctl = |args: &[&str]| -> Response {
            let out = Command::new(&ctl_bin)
                .arg("--socket")
                .arg(&sock_path)
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "keylight-ctl {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
            serde_json::from_slice(out.stdout.trim_ascii()).unwrap()
        };

        let s = run_ctl(&["snapshot"]);
        assert!(s.ok);
        assert_eq!(s.snapshot.unwrap().total_count, 2);

        let sg = run_ctl(&["settings-get"]);
        assert!(sg.ok);

        let ss = run_ctl(&["settings-set", "--master-power-mode", "any_off"]);
        assert!(ss.ok);
        assert_eq!(
            ss.settings.unwrap().master_power_mode,
            MasterPowerMode::AnyOff
        );

        let sr = run_ctl(&["settings-reset"]);
        assert!(sr.ok);
        assert_eq!(
            sr.settings.unwrap().master_power_mode,
            MasterPowerMode::AnyOn
        );

        let rn = run_ctl(&["rename", "AAAAAAAAAA01", "CLI Renamed"]);
        assert!(rn.ok);
        assert_eq!(
            rn.snapshot
                .unwrap()
                .lights
                .iter()
                .find(|l| l.id == "AAAAAAAAAA01")
                .unwrap()
                .display_name,
            "CLI Renamed"
        );

        let rl = run_ctl(&["reset-label", "AAAAAAAAAA01"]);
        assert!(rl.ok);
        assert_eq!(
            rl.snapshot
                .unwrap()
                .lights
                .iter()
                .find(|l| l.id == "AAAAAAAAAA01")
                .unwrap()
                .display_name,
            "Light One"
        );
    }

    // Verify daemon_instance_id is populated and Request::Set bumps revision.
    let pre_set_rev = daemon
        .handle_request(Request::Snapshot)
        .await
        .snapshot
        .unwrap()
        .revision;
    let set_unwaited = daemon
        .handle_request(Request::Set {
            id: "AAAAAAAAAA01".to_string(),
            on: None,
            brightness: Some(55),
            temperature: None,
            wait: Some(false),
        })
        .await;
    assert!(set_unwaited.ok);
    let unwaited_snap = set_unwaited.snapshot.unwrap();
    assert!(!unwaited_snap.daemon_instance_id.is_empty());
    assert!(unwaited_snap.revision > pre_set_rev);

    // Wait for throttled PUT to settle, then verify Request::Refresh reads external changes with 0 PUTs.
    tokio::time::sleep(Duration::from_millis(200)).await;
    {
        let mut g2 = st2.lock().unwrap();
        g2.on = true;
        g2.brightness = 77;
        g2.put_log.clear();
    }
    let refresh_resp = daemon.handle_request(Request::Refresh).await;
    assert!(refresh_resp.ok);
    {
        let g2 = st2.lock().unwrap();
        assert_eq!(g2.put_log.len(), 0);
    }
    let refreshed_2 = refresh_resp
        .snapshot
        .unwrap()
        .lights
        .into_iter()
        .find(|l| l.id == "AAAAAAAAAA02")
        .unwrap();
    assert!(refreshed_2.on);
    assert_eq!(refreshed_2.brightness, 77);

    // ChangeIp migrating an IP_* placeholder to a new IP with a real MAC leaves 1 device and preserves custom_label.
    let (port3, _st3) = spawn_mock_light("CC:CC:CC:CC:CC:03", "Light Three", false).await;
    let offline_add = daemon
        .handle_request(Request::AddManual {
            ip: "127.0.0.250".to_string(),
            port: Some(1),
            name: Some("My Placeholder".to_string()),
            force: Some(true),
        })
        .await;
    assert!(offline_add.ok);
    let placeholder_id = offline_add
        .snapshot
        .unwrap()
        .lights
        .into_iter()
        .find(|l| l.ip == "127.0.0.250")
        .unwrap()
        .id;
    assert!(placeholder_id.starts_with("IP_"));

    let _ = daemon
        .handle_request(Request::Rename {
            id: placeholder_id.clone(),
            label: "Studio Rim".to_string(),
        })
        .await;

    let migrated = daemon
        .handle_request(Request::ChangeIp {
            id: placeholder_id.clone(),
            ip: "127.0.0.1".to_string(),
            port: Some(port3),
            force: Some(false),
        })
        .await;
    assert!(migrated.ok);
    let mig_snap = migrated.snapshot.unwrap();
    assert!(
        !mig_snap.lights.iter().any(|l| l.id == placeholder_id),
        "orphaned placeholder still in snapshot"
    );
    let real_dev = mig_snap
        .lights
        .iter()
        .find(|l| l.id == "CCCCCCCCCC03")
        .expect("real MAC device missing after ChangeIp");
    assert_eq!(real_dev.display_name, "Studio Rim");

    let cfg_raw = fs::read_to_string(cfg_dir.join("config.json")).unwrap();
    assert!(!cfg_raw.contains(&placeholder_id));

    daemon.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn keylight_ctl_retries_transient_socket_startup() {
    let tmp = TempDir::new().unwrap();
    let cfg_dir = tmp.path().join("cfg");
    let sock_path = tmp.path().join("delayed.sock");

    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest_dir.parent().unwrap().parent().unwrap();
    let ctl_bin = {
        let release_bin = workspace_root.join("target/release/keylight-ctl");
        let debug_bin = workspace_root.join("target/debug/keylight-ctl");
        if release_bin.exists() {
            release_bin
        } else {
            debug_bin
        }
    };
    if !ctl_bin.exists() {
        return;
    }

    let sock_clone = sock_path.clone();
    let cfg_clone = cfg_dir.clone();
    let handle = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(35)).await;
        Daemon::start(DaemonOptions {
            socket_path: sock_clone,
            config_store: ConfigStore::from_dir(cfg_clone),
            enable_mdns: false,
            manual_poll_interval: Duration::from_secs(300),
            arp_path: PathBuf::from("/nonexistent-arp"),
        })
        .await
        .unwrap()
    });

    let out = tokio::task::spawn_blocking(move || {
        Command::new(&ctl_bin)
            .arg("--socket")
            .arg(&sock_path)
            .arg("snapshot")
            .output()
            .unwrap()
    })
    .await
    .unwrap();

    let daemon = handle.await.unwrap();
    assert!(
        out.status.success(),
        "expected keylight-ctl retry to succeed: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let resp: Response = serde_json::from_slice(out.stdout.trim_ascii()).unwrap();
    assert!(resp.ok);
    daemon.shutdown();
}
