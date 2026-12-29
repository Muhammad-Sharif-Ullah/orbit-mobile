#!/usr/bin/env bash
# Makes the download for one system from built programs.
#   packaging/package.sh SYSTEM BIN_DIR VERSION     (SYSTEM: macos-arm64, linux-x64, windows-x64, ...)
# Writes dist/orbit-VERSION-SYSTEM.zip (.tar.gz for Linux), and the installers for macOS
# (.dmg) and Windows (-setup.exe).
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
    # Also inside the app, from where Settings › Command line installs it.
    cp "$bin/orbit" "$bin/orbit-desktop" "$app/MacOS/"
    cp apps/desktop/assets/orbit.icns "$app/Resources/"
    sed "s/VERSION/$version/" packaging/macos/Info.plist > "$app/Info.plist"
    # Inside first: programs built for Intel come unsigned, and the app cannot be signed around them.
    codesign --force --sign - "$app/MacOS/orbit"
    codesign --force --sign - "$dir/Orbit.app"
    (cd dist && rm -f "$name.zip" && ditto -c -k --keepParent "$name" "$name.zip")
    # The installer: a window in which to drag Orbit to Applications (pip install dmgbuild).
    dmgbuild -s packaging/macos/dmg.py -D app="$dir/Orbit.app" Orbit "dist/$name.dmg" ;;
  windows-*)
    cp "$bin/orbit.exe" "$bin/orbit-desktop.exe" "$dir/"
    (cd dist && rm -f "$name.zip" && 7z a -tzip "$name.zip" "$name" > /dev/null)
    # The installer (Inno Setup 6).
    iscc=$(command -v iscc || echo "/c/Program Files (x86)/Inno Setup 6/ISCC.exe")
    MSYS2_ARG_CONV_EXCL='*' "$iscc" /Q "/DVersion=$version" "/DSource=$(cygpath -wa "$dir")" \
      "/DOut=$(cygpath -wa dist)" "/DName=$name-setup" "$(cygpath -wa packaging/windows/orbit.iss)" ;;
  linux-*)
    cp "$bin/orbit" "$bin/orbit-desktop" packaging/linux/* "$dir/"
    cp apps/desktop/assets/orbit.png "$dir/orbit-desktop.png"
    tar -C dist -czf "dist/$name.tar.gz" "$name" ;;
  *) echo "unknown system $system" >&2; exit 2 ;;
esac

# The installers of the `orbit` command, attached to every release (the same for all systems).
cp packaging/install/install.sh packaging/install/install.ps1 dist/

# The `orbit` command alone, for servers and CI.
cli="orbit-cli-$version-$system"
rm -rf "dist/$cli"; mkdir "dist/$cli"
cp LICENSE NOTICE "dist/$cli/"
case $system in
  windows-*)
    cp "$bin/orbit.exe" "dist/$cli/"
    (cd dist && rm -f "$cli.zip" && 7z a -tzip "$cli.zip" "$cli" > /dev/null) ;;
  *)
    cp "$bin/orbit" "dist/$cli/"
    tar -C dist -czf "dist/$cli.tar.gz" "$cli" ;;
esac
ls -l dist
