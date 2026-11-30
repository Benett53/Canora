#!/bin/sh
# Installs Canora from a release archive.
#   ./install.sh               -> for the current user, into ~/.local
#   sudo ./install.sh --system -> system wide, into /usr/local
# Running it again updates an existing installation; settings, the library
# index and the queue are kept.
set -eu

HERE=$(cd "$(dirname "$0")" && pwd)
if [ "${1:-}" = "--system" ]; then
    PREFIX=/usr/local
else
    PREFIX="$HOME/.local"
fi

# A running copy keeps the old file; ask it to quit and start the new one.
RUNNING=0
if pgrep -x canora >/dev/null 2>&1; then
    RUNNING=1
    "$PREFIX/bin/canora" --quit 2>/dev/null || canora --quit 2>/dev/null || true
    sleep 1
fi

install -Dm755 "$HERE/canora" "$PREFIX/bin/canora"
install -Dm755 "$HERE/uninstall.sh" "$PREFIX/share/canora/uninstall.sh"
install -Dm644 "$HERE/canora.desktop" "$PREFIX/share/applications/canora.desktop"
for size in 32 48 64 128 256 512; do
    install -Dm644 "$HERE/icons/canora-$size.png" "$PREFIX/share/icons/hicolor/${size}x${size}/apps/canora.png"
done

command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database -q "$PREFIX/share/applications" || true
command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -q -t "$PREFIX/share/icons/hicolor" || true

echo "Canora installed to $PREFIX/bin/canora"
echo "Uninstall with: $PREFIX/share/canora/uninstall.sh"

if [ "$RUNNING" = 1 ] && [ "$(id -u)" != 0 ]; then
    nohup "$PREFIX/bin/canora" >/dev/null 2>&1 &
fi
