#!/bin/sh
# Installs ramk and adds it to your application menu, so no terminal is needed to start it.
set -e
cd "$(dirname "$0")"
cargo install --path . --locked
BIN="${CARGO_HOME:-$HOME/.cargo}/bin/ramk"
APPS="$HOME/.local/share/applications"
ICONS="$HOME/.local/share/icons/hicolor/scalable/apps"
mkdir -p "$APPS" "$ICONS"
cp linux/ramk.svg "$ICONS/ramk.svg"
# Launchers often do not have ~/.cargo/bin in their PATH, so use the full path.
sed "s|^Exec=.*|Exec=$BIN %F|" linux/ramk.desktop > "$APPS/ramk.desktop"
command -v update-desktop-database >/dev/null && update-desktop-database "$APPS" || true
echo "Done. Look for 'ramk' in your application menu."
