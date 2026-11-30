#!/bin/sh
# Removes Canora.
#   uninstall.sh          -> program, menu entry and icons
#   uninstall.sh --purge  -> also settings, server logins, cache and queue
set -eu

case "$(cd "$(dirname "$0")" && pwd)" in
    /usr/local/*) PREFIX=/usr/local ;;
    *) PREFIX="$HOME/.local" ;;
esac

"$PREFIX/bin/canora" --quit 2>/dev/null || true
sleep 1

if [ "${1:-}" = "--purge" ]; then
    "$PREFIX/bin/canora" --remove-logins 2>/dev/null || true
    rm -rf "${XDG_CONFIG_HOME:-$HOME/.config}/canora" \
           "${XDG_CACHE_HOME:-$HOME/.cache}/canora" \
           "${XDG_STATE_HOME:-$HOME/.local/state}/canora"
fi

rm -f "$PREFIX/bin/canora" "$PREFIX/share/applications/canora.desktop"
for size in 32 48 64 128 256 512; do
    rm -f "$PREFIX/share/icons/hicolor/${size}x${size}/apps/canora.png"
done

command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database -q "$PREFIX/share/applications" || true
command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -q -t "$PREFIX/share/icons/hicolor" || true

rm -rf "$PREFIX/share/canora"
echo "Canora removed."
