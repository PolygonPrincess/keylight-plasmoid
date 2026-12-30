use crate::config::{Settings, SettingsPatch};
use crate::device::{LightSnapshot, ProbeErrorKind};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Resolve the private daemon Unix socket path.
/// Precedence: `KEYLIGHT_SOCKET` -> `$XDG_RUNTIME_DIR/keylight-plasmoid.sock` -> `/tmp/keylight-plasmoid-<uid>.sock`.
pub fn default_socket_path() -> PathBuf {
    if let Some(explicit) = std::env::var_os("KEYLIGHT_SOCKET").filter(|v| !v.is_empty()) {
        return PathBuf::from(explicit);
    }
    if let Some(runtime_dir) = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(runtime_dir).join("keylight-plasmoid.sock");
    }
    let uid = unsafe { libc::geteuid() };
    PathBuf::from(format!("/tmp/keylight-plasmoid-{uid}.sock"))
}

/// Newline-delimited JSON IPC request sent from `keylight-ctl` to `keylightd`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "kebab-case")]
pub enum Request {
    Snapshot,
    Refresh,
    WatchOnce {
        since: u64,
        #[serde(default)]
        timeout_secs: Option<u64>,
    },
    Toggle {
        id: String,
    },
    ToggleAll {
        #[serde(default)]
        state: Option<bool>,
    },
    Set {
        id: String,
        #[serde(default)]
        on: Option<bool>,
        #[serde(default)]
        brightness: Option<i32>,
        #[serde(default)]
        temperature: Option<i32>,
        #[serde(default)]
        wait: Option<bool>,
    },
    AddManual {
        ip: String,
        #[serde(default)]
        port: Option<u16>,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        force: Option<bool>,
    },
    ChangeIp {
        id: String,
        ip: String,
        #[serde(default)]
        port: Option<u16>,
        #[serde(default)]
        force: Option<bool>,
    },
    RemoveManual {
        id: String,
    },
    Retry {
        id: String,
    },
    Rename {
        id: String,
        label: String,
    },
    ResetLabel {
        id: String,
    },
    SettingsGet,
    SettingsSet {
        patch: SettingsPatch,
    },
    SettingsReset,
}

/// Full daemon state snapshot returned to UI and CLI clients.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DaemonSnapshot {
    pub daemon_instance_id: String,
    pub revision: u64,
    pub master_on: bool,
    pub on_count: usize,
    pub total_count: usize,
    pub online_count: usize,
    pub lights: Vec<LightSnapshot>,
    pub settings: Settings,
}

/// Structured IPC error categories.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    Unreachable,
    LightRefused,
    NotALight,
    MacMismatch,
    NotFound,
    InvalidInput,
    ConfigSaveError,
    DaemonUnavailable,
    Internal,
}

impl From<ProbeErrorKind> for ErrorKind {
    fn from(kind: ProbeErrorKind) -> Self {
        match kind {
            ProbeErrorKind::Unreachable => ErrorKind::Unreachable,
            ProbeErrorKind::LightRefused => ErrorKind::LightRefused,
            ProbeErrorKind::NotALight => ErrorKind::NotALight,
            ProbeErrorKind::MacMismatch => ErrorKind::MacMismatch,
        }
    }
}

/// Newline-delimited JSON IPC response returned by `keylightd`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Response {
    pub ok: bool,
    #[serde(default)]
    pub timed_out: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<DaemonSnapshot>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settings: Option<Settings>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<ErrorKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Response {
    pub fn ok_snapshot(snapshot: DaemonSnapshot) -> Self {
        Self {
            ok: true,
            timed_out: false,
            snapshot: Some(snapshot),
            settings: None,
            error_kind: None,
            error: None,
        }
    }

    pub fn ok_watch(snapshot: DaemonSnapshot, timed_out: bool) -> Self {
        Self {
            ok: true,
            timed_out,
            snapshot: Some(snapshot),
            settings: None,
            error_kind: None,
            error: None,
        }
    }

    pub fn ok_settings(settings: Settings) -> Self {
        Self {
            ok: true,
            timed_out: false,
            snapshot: None,
            settings: Some(settings),
            error_kind: None,
            error: None,
        }
    }

    pub fn err(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            ok: false,
            timed_out: false,
            snapshot: None,
            settings: None,
            error_kind: Some(kind),
            error: Some(message.into()),
        }
    }
}
