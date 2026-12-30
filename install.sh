#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
APPLET_ID="io.local.keylight.plasmoid"

cd "$ROOT_DIR"

echo "==> Building keylightd and keylight-ctl (release)..."
if ! cargo build --release --offline --workspace 2>/dev/null; then
    cargo build --release --workspace
fi

echo "==> Installing binaries to ~/.local/bin..."
mkdir -p "$HOME/.local/bin"
install -Dm755 target/release/keylightd "$HOME/.local/bin/keylightd"
install -Dm755 target/release/keylight-ctl "$HOME/.local/bin/keylight-ctl"

echo "==> Installing systemd user service..."
mkdir -p "$HOME/.config/systemd/user"
install -Dm644 systemd/keylightd.service "$HOME/.config/systemd/user/keylightd.service"

if systemctl --user daemon-reload 2>/dev/null; then
    systemctl --user enable keylightd.service
    systemctl --user restart keylightd.service
    if ! systemctl --user is-active --quiet keylightd.service; then
        echo "==> ERROR: keylightd.service failed to become active." >&2
        systemctl --user status keylightd.service --no-pager >&2 || true
        journalctl --user -u keylightd.service -n 30 --no-pager >&2 || true
        exit 1
    fi
    echo "==> keylightd.service is active."

    SNAP_OUT=""
    for _ in $(seq 1 20); do
        if SNAP_OUT="$("$HOME/.local/bin/keylight-ctl" snapshot 2>/dev/null)"; then
            break
        fi
        sleep 0.1
    done
    if [[ "$SNAP_OUT" != *'"ok":true'* ]]; then
        echo "==> ERROR: keylight-ctl snapshot did not return ok:true: $SNAP_OUT" >&2
        journalctl --user -u keylightd.service -n 30 --no-pager >&2 || true
        exit 1
    fi
    echo "==> keylight-ctl snapshot verified."
else
    echo "==> Note: no active systemd --user session detected; skipped systemctl enable/restart."
fi

echo "==> Installing custom icon..."
install -Dm644 "$ROOT_DIR/package/contents/images/keylight-icon.svg" \
    "$HOME/.local/share/icons/hicolor/scalable/apps/keylight-plasmoid.svg"
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -t -f "$HOME/.local/share/icons/hicolor" 2>/dev/null || true
fi
if command -v kbuildsycoca6 >/dev/null 2>&1; then
    kbuildsycoca6 --noincremental 2>/dev/null || true
fi

echo "==> Installing/upgrading Plasma 6 applet ($APPLET_ID)..."
if kpackagetool6 --type Plasma/Applet --show "$APPLET_ID" >/dev/null 2>&1; then
    kpackagetool6 --type Plasma/Applet --upgrade "$ROOT_DIR/package"
else
    kpackagetool6 --type Plasma/Applet --install "$ROOT_DIR/package"
fi

echo "==> Done."
