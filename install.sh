#!/bin/sh
# Install ascii-orbit for the current user. No root needed.
#   ./install.sh            install + start + autostart
#   ascii-orbit uninstall   remove everything again
set -eu
cd "$(dirname "$0")"
UUID=ascii-orbit-pointer@local
BIN_DIR="$HOME/.local/bin"
EXT_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/gnome-shell/extensions/$UUID"

if [ -x ./ascii-orbit ]; then BIN=./ascii-orbit                      # release tarball
elif [ -x target/release/ascii-orbit ]; then BIN=target/release/ascii-orbit
elif command -v cargo >/dev/null; then cargo build --release && BIN=target/release/ascii-orbit
else echo "no binary found: download a release, or install Rust (https://rustup.rs) to build"; exit 1
fi

[ "${XDG_SESSION_TYPE:-}" = "wayland" ] && [ -z "${DISPLAY:-}" ] && \
    echo "warning: no DISPLAY. ascii-orbit needs Xwayland (on by default in GNOME)."

install -Dm755 "$BIN" "$BIN_DIR/ascii-orbit"
"$BIN_DIR/ascii-orbit" off >/dev/null 2>&1 && sleep 1 || true   # restart an older running copy
mkdir -p "$EXT_DIR"
cp shell-extension/extension.js shell-extension/metadata.json "$EXT_DIR/"

# The shell only sees a new extension after the next login; enable it now or queue it.
if ! gnome-extensions enable "$UUID" 2>/dev/null; then
    if command -v gsettings >/dev/null && command -v python3 >/dev/null; then
        cur=$(gsettings get org.gnome.shell enabled-extensions)
        new=$(python3 -c "import ast,sys; l=ast.literal_eval(sys.argv[1].replace('@as ','')); print(l if sys.argv[2] in l else l+[sys.argv[2]])" "$cur" "$UUID")
        gsettings set org.gnome.shell enabled-extensions "$new"
    fi
    relogin=1
fi

# Settings window (optional: needs python3-gi + libadwaita, skipped if missing)
if python3 -c "import gi; gi.require_version('Adw','1'); from gi.repository import Adw" 2>/dev/null; then
    DATA="${XDG_DATA_HOME:-$HOME/.local/share}"
    install -Dm755 settings/ascii-orbit-settings.py "$DATA/ascii-orbit/ascii-orbit-settings.py"
    mkdir -p "$DATA/applications"
    cat > "$DATA/applications/ascii-orbit-settings.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=ascii-orbit Settings
Comment=Colours, motion and privacy for the ascii-orbit wallpaper
Exec=$BIN_DIR/ascii-orbit settings
Icon=preferences-desktop-wallpaper-symbolic
Categories=Settings;
EOF
else
    echo "note: settings window skipped (sudo apt install python3-gi gir1.2-adw-1 to enable it)"
fi

"$BIN_DIR/ascii-orbit" autostart on
"$BIN_DIR/ascii-orbit" on

case ":$PATH:" in *":$BIN_DIR:"*) ;; *) echo "note: add $BIN_DIR to your PATH to use the ascii-orbit command";; esac
if [ "${relogin:-0}" = 1 ]; then
    echo "Log out and back in once so GNOME loads the helper extension (hover info, pause in fullscreen)."
fi
echo "Done. Try: ascii-orbit status"
