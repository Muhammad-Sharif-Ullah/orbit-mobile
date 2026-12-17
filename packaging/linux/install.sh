#!/bin/sh
# Installs Orbit for you (no root needed): the programs go to ~/.local/bin, and Orbit with its
# icon to the list of apps. To remove it: ./install.sh --remove
set -eu
cd "$(dirname "$0")"
bin="$HOME/.local/bin"
share="${XDG_DATA_HOME:-$HOME/.local/share}"
entry="$share/applications/orbit-desktop.desktop"
icon="$share/icons/hicolor/256x256/apps/orbit-desktop.png"
if [ "${1:-}" = --remove ]; then
  rm -f "$bin/orbit" "$bin/orbit-desktop" "$entry" "$icon"
  echo "Orbit is removed. Your tests and settings (~/.config/orbit) are still there."
  exit
fi
mkdir -p "$bin" "$(dirname "$entry")" "$(dirname "$icon")"
cp orbit orbit-desktop "$bin/"
cp orbit-desktop.png "$icon"
sed "s|^Exec=.*|Exec=\"$bin/orbit-desktop\"|" orbit-desktop.desktop > "$entry"
echo "Done: open Orbit from your apps, or run orbit-desktop."
case ":$PATH:" in *":$bin:"*) ;; *) echo "To use the orbit command, add $bin to your PATH." ;; esac
