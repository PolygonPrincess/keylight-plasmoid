use clap::{Args, Parser, Subcommand, ValueEnum};
use keylight_core::config::{DiscoveredWhenDisabled, MasterPowerMode, SettingsPatch};
use keylight_core::ipc::{default_socket_path, ErrorKind, Request, Response};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

#[derive(Debug, Parser)]
#[command(name = "keylight-ctl", about = "Thin CLI bridge for keylightd")]
struct Cli {
    /// Override the daemon Unix socket path.
    #[arg(long, global = true)]
    socket: Option<PathBuf>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Fetch current daemon state snapshot.
    Snapshot,
    /// Perform a read-only refresh across all known lights and return updated snapshot.
    Refresh,
    /// Block until revision != since or timeout expires.
    WatchOnce {
        #[arg(long)]
        since: u64,
        #[arg(long)]
        timeout: Option<u64>,
    },
    /// Toggle a single light's power state.
    Toggle { id: String },
    /// Toggle all visible online lights according to master semantics (or explicit --on/--off).
    ToggleAll(ToggleAllArgs),
    /// Set power, brightness (1-100), or temperature (143-344) for a light.
    Set {
        id: String,
        #[arg(long)]
        on: Option<bool>,
        #[arg(long)]
        brightness: Option<i32>,
        #[arg(long)]
        temperature: Option<i32>,
        #[arg(long)]
        wait: bool,
    },
    /// Add a manual Key Light by IPv4 address.
    AddManual {
        ip: String,
        #[arg(long)]
        port: Option<u16>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        force: bool,
    },
    /// Change the IP/port of a manual Key Light.
    ChangeIp {
        id: String,
        ip: String,
        #[arg(long)]
        port: Option<u16>,
        #[arg(long)]
        force: bool,
    },
    /// Remove a manual Key Light entry.
    RemoveManual { id: String },
    /// Immediately retry probing an offline light.
    Retry { id: String },
    /// Set a custom display label for a light.
    Rename { id: String, label: String },
    /// Reset a light's custom label back to its original name.
    ResetLabel { id: String },
    /// Read daemon settings.
    SettingsGet,
    /// Update one or more daemon settings.
    SettingsSet(SettingsSetArgs),
    /// Reset daemon settings to defaults.
    SettingsReset,
}

#[derive(Debug, Args)]
struct ToggleAllArgs {
    #[arg(long, conflicts_with = "off")]
    on: bool,
    #[arg(long, conflicts_with = "on")]
    off: bool,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum DiscoveredDisabledArg {
    Hide,
    Dim,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum MasterModeArg {
    #[value(name = "any_on", alias = "any-on")]
    AnyOn,
    #[value(name = "any_off", alias = "any-off")]
    AnyOff,
}

#[derive(Debug, Args)]
struct SettingsSetArgs {
    #[arg(long)]
    discovery_enabled: Option<bool>,
    #[arg(long, value_enum)]
    discovered_when_disabled: Option<DiscoveredDisabledArg>,
    #[arg(long, value_enum)]
    master_power_mode: Option<MasterModeArg>,
    #[arg(long)]
    batch_interval_ms: Option<u64>,
    #[arg(long)]
    min_device_spacing_ms: Option<u64>,
    #[arg(long)]
    http_timeout_s: Option<f64>,
}

fn build_request(cmd: Command) -> (Request, Duration) {
    match cmd {
        Command::Snapshot => (Request::Snapshot, Duration::from_secs(15)),
        Command::Refresh => (Request::Refresh, Duration::from_secs(15)),
        Command::WatchOnce { since, timeout } => {
            let secs = timeout.unwrap_or(30).clamp(1, 120);
            (
                Request::WatchOnce {
                    since,
                    timeout_secs: Some(secs),
                },
                Duration::from_secs(secs + 5),
            )
        }
        Command::Toggle { id } => (Request::Toggle { id }, Duration::from_secs(15)),
        Command::ToggleAll(args) => {
            let state = if args.on {
                Some(true)
            } else if args.off {
                Some(false)
            } else {
                None
            };
            (Request::ToggleAll { state }, Duration::from_secs(15))
        }
        Command::Set {
            id,
            on,
            brightness,
            temperature,
            wait,
        } => (
            Request::Set {
                id,
                on,
                brightness,
                temperature,
                wait: Some(wait),
            },
            Duration::from_secs(15),
        ),
        Command::AddManual {
            ip,
            port,
            name,
            force,
        } => (
            Request::AddManual {
                ip,
                port,
                name,
                force: Some(force),
            },
            Duration::from_secs(15),
        ),
        Command::ChangeIp {
            id,
            ip,
            port,
            force,
        } => (
            Request::ChangeIp {
                id,
                ip,
                port,
                force: Some(force),
            },
            Duration::from_secs(15),
        ),
        Command::RemoveManual { id } => (Request::RemoveManual { id }, Duration::from_secs(15)),
        Command::Retry { id } => (Request::Retry { id }, Duration::from_secs(15)),
        Command::Rename { id, label } => (Request::Rename { id, label }, Duration::from_secs(15)),
        Command::ResetLabel { id } => (Request::ResetLabel { id }, Duration::from_secs(15)),
        Command::SettingsGet => (Request::SettingsGet, Duration::from_secs(15)),
        Command::SettingsSet(args) => (
            Request::SettingsSet {
                patch: SettingsPatch {
                    discovery_enabled: args.discovery_enabled,
                    discovered_when_disabled: args.discovered_when_disabled.map(|v| match v {
                        DiscoveredDisabledArg::Hide => DiscoveredWhenDisabled::Hide,
                        DiscoveredDisabledArg::Dim => DiscoveredWhenDisabled::Dim,
                    }),
                    master_power_mode: args.master_power_mode.map(|v| match v {
                        MasterModeArg::AnyOn => MasterPowerMode::AnyOn,
                        MasterModeArg::AnyOff => MasterPowerMode::AnyOff,
                    }),
                    batch_interval_ms: args.batch_interval_ms,
                    min_device_spacing_ms: args.min_device_spacing_ms,
                    http_timeout_s: args.http_timeout_s,
                },
            },
            Duration::from_secs(15),
        ),
        Command::SettingsReset => (Request::SettingsReset, Duration::from_secs(15)),
    }
}

fn print_response(resp: &Response) {
    if let Ok(json) = serde_json::to_string(resp) {
        println!("{json}");
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let socket_path = cli.socket.unwrap_or_else(default_socket_path);
    let (req, read_timeout) = build_request(cli.command);

    let mut stream = {
        let mut last_err = None;
        let mut connected = None;
        for attempt in 0..4 {
            match UnixStream::connect(&socket_path) {
                Ok(s) => {
                    connected = Some(s);
                    break;
                }
                Err(e)
                    if attempt < 3
                        && matches!(
                            e.kind(),
                            std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound
                        ) =>
                {
                    last_err = Some(e);
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(e) => {
                    last_err = Some(e);
                    break;
                }
            }
        }
        match connected {
            Some(s) => s,
            None => {
                let err_msg = last_err
                    .map(|e| e.to_string())
                    .unwrap_or_else(|| "unknown error".to_string());
                print_response(&Response::err(
                    ErrorKind::DaemonUnavailable,
                    format!("cannot connect to {}: {err_msg}", socket_path.display()),
                ));
                return ExitCode::from(2);
            }
        }
    };

    let _ = stream.set_read_timeout(Some(read_timeout));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

    let mut line = match serde_json::to_string(&req) {
        Ok(s) => s,
        Err(e) => {
            print_response(&Response::err(ErrorKind::Internal, e.to_string()));
            return ExitCode::from(1);
        }
    };
    line.push('\n');

    if let Err(e) = stream.write_all(line.as_bytes()) {
        print_response(&Response::err(
            ErrorKind::DaemonUnavailable,
            format!("write failed: {e}"),
        ));
        return ExitCode::from(2);
    }

    let mut reader = BufReader::new(stream);
    let mut resp_line = String::new();
    match reader.read_line(&mut resp_line) {
        Ok(0) | Err(_) if resp_line.trim().is_empty() => {
            print_response(&Response::err(
                ErrorKind::DaemonUnavailable,
                "empty response from keylightd",
            ));
            return ExitCode::from(2);
        }
        Ok(_) => {}
        Err(e) => {
            print_response(&Response::err(
                ErrorKind::DaemonUnavailable,
                format!("read failed: {e}"),
            ));
            return ExitCode::from(2);
        }
    }

    let trimmed = resp_line.trim();
    match serde_json::from_str::<Response>(trimmed) {
        Ok(resp) => {
            println!("{trimmed}");
            if resp.ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Err(e) => {
            print_response(&Response::err(
                ErrorKind::Internal,
                format!("invalid daemon JSON: {e}"),
            ));
            ExitCode::from(1)
        }
    }
}
