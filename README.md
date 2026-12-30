# Key Light Plasmoid

A lightweight, native Rust-backed KDE Plasma 6 System Tray applet for controlling Elgato Key Light devices on Linux—with zero Python or shell-utility runtime dependencies.

## Features

- **Native KDE Plasma 6 UI:** Integrates directly into the System Tray (`Hardware` category) using native `Kirigami.Theme` colors and Breeze iconography.
- **Automatic mDNS Discovery:** Browses `_elg._tcp.local.` over IPv4 and automatically follows DHCP IP changes.
- **Manual IP Support:** Add, edit, or remove lights by IPv4 address with background 30-second health polling and on-demand retry.
- **Responsive Controls:** Power toggle, throttled brightness (`1–100%`) and color temperature (`2900K–7000K` / `143–344` mireds) sliders, custom device renaming, and multi-light **Toggle All** (`AnyOn` / `AnyOff` semantics).
- **ABI-Safe Packaging:** Pure Rust daemon/CLI + pure QML Plasma 6 KPackage (no C++ Plasma plugin to rebuild across KDE upgrades).

## Architecture

- `crates/keylight-core` — Shared color math, device models, IPC protocol, and atomic `0600` config persistence (`$XDG_CONFIG_HOME/keylight-plasmoid/config.json`).
- `crates/keylightd` — Async `tokio` background daemon managed via `systemd --user` (`keylightd.service`), communicating over `$XDG_RUNTIME_DIR/keylight-plasmoid.sock`.
- `crates/keylight-ctl` — Fast CLI bridge used by the QML frontend (and usable directly from a terminal).
- `package/` — Plasma 6 KPackage (`io.local.keylight.plasmoid`).

## Requirements

- Rust toolchain (`cargo`)
- KDE Plasma 6 (`kpackagetool6`)
- `systemd --user` session

## Installation

```bash
git clone [https://github.com/PolygonPrincess/keylight-plasmoid.git](https://github.com/PolygonPrincess/keylight-plasmoid.git)
cd keylight-plasmoid
./install.sh
```

`install.sh` builds release binaries, installs `keylightd` and `keylight-ctl` to `~/.local/bin/`, enables and starts `keylightd.service`, and installs/upgrades the Plasma 6 applet.

After installing, restart Plasma Shell (or log out and back in) so the System Tray picks up the new applet:

```bash
systemctl --user restart plasma-plasmashell.service
```

You can manage its tray visibility under **Configure System Tray → Entries → Hardware → Key Light Control**.

## CLI Usage

```bash
keylight-ctl snapshot
keylight-ctl refresh
keylight-ctl toggle-all
keylight-ctl toggle <device-id>
keylight-ctl set <device-id> --brightness 50 --temperature 200
```

## Development & Testing

```bash
cargo test --workspace
plasmawindowed io.local.keylight.plasmoid
```

## License

MIT