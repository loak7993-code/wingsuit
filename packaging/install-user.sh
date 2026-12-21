#!/bin/bash
# Puts the wingsuit icon and launcher entry in the current user's directories.
set -eu
here="$(cd "$(dirname "$0")" && pwd)"
icon_dir="$here/../assets"
for size in 1024 512 256 128; do
    install -Dm644 "$icon_dir/icon-$size.png" "$HOME/.local/share/icons/hicolor/${size}x${size}/apps/wingsuit.png"
done
install -Dm644 "$here/wingsuit-chat.desktop" "$HOME/.local/share/applications/wingsuit-chat.desktop"
update-desktop-database "$HOME/.local/share/applications" 2>/dev/null || true
echo "Installed the icon and the launcher entry for $USER."
