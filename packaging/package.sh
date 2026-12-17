#!/usr/bin/env bash
# Makes the download for one system from built programs.
#   packaging/package.sh SYSTEM BIN_DIR VERSION     (SYSTEM: macos-arm64, linux-x64, windows-x64, ...)
# Writes dist/orbit-VERSION-SYSTEM.zip (or .tar.gz for Linux).
set -euo pipefail
cd "$(dirname "$0")/.."
system=$1 bin=$2 version=${3#v}
name="orbit-$version-$system"
dir="dist/$name"
rm -rf "$dir"; mkdir -p "$dir/examples/mock"
cp README.md LICENSE NOTICE "$dir/"
cp -R examples/shop "$dir/examples/"
cp -R examples/mock/shop-app "$dir/examples/mock/"; rm -rf "$dir/examples/mock/shop-app/source"
case $system in
  macos-*)
    app="$dir/Orbit.app/Contents"
    mkdir -p "$app/MacOS" "$app/Resources"
    cp "$bin/orbit" "$dir/"
    cp "$bin/orbit-desktop" "$app/MacOS/"
    cp apps/desktop/assets/orbit.icns "$app/Resources/"
    sed "s/VERSION/$version/" packaging/macos/Info.plist > "$app/Info.plist"
    codesign --force --sign - "$dir/Orbit.app"
    (cd dist && rm -f "$name.zip" && ditto -c -k --keepParent "$name" "$name.zip") ;;
  windows-*)
    cp "$bin/orbit.exe" "$bin/orbit-desktop.exe" "$dir/"
    (cd dist && rm -f "$name.zip" && 7z a -tzip "$name.zip" "$name" > /dev/null) ;;
  linux-*)
    cp "$bin/orbit" "$bin/orbit-desktop" packaging/linux/* "$dir/"
    cp apps/desktop/assets/orbit.png "$dir/orbit-desktop.png"
    tar -C dist -czf "dist/$name.tar.gz" "$name" ;;
  *) echo "unknown system $system" >&2; exit 2 ;;
esac
ls -l dist/"$name".*
