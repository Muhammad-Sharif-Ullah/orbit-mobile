#!/bin/sh
# Installs the `orbit` command, or updates it, for this Mac or Linux computer:
#   curl -fsSL https://github.com/Muhammad-Sharif-Ullah/orbit-mobile/releases/latest/download/install.sh | sh
# Already up to date: it says so and changes nothing. No administrator password: it goes into
# ~/.local/bin (or replaces the `orbit` found on PATH, where that can be written).
#
# For trying it out: ORBIT_VERSION picks a version, ORBIT_DOWNLOAD the folder to download from,
# ORBIT_INSTALL_DIR where to install.
set -eu

repo=https://github.com/Muhammad-Sharif-Ullah/orbit-mobile
say() { printf '%s\n' "$*"; }
fail() { say "orbit install: $*" >&2; exit 1; }

case "$(uname -s)/$(uname -m)" in
  Darwin/arm64) system=macos-arm64 ;;
  Darwin/x86_64) system=macos-intel ;;
  Linux/x86_64 | Linux/amd64) system=linux-x64 ;;
  Linux/aarch64 | Linux/arm64) system=linux-arm64 ;;
  *) fail "there is no Orbit download for $(uname -s) on $(uname -m) yet; build it from source: $repo" ;;
esac
command -v curl > /dev/null || fail "curl is needed; install it and run this again"

# The newest version: where GitHub's "latest" page leads.
version=${ORBIT_VERSION:-}
if [ -z "$version" ]; then
  url=$(curl -fsSLI --max-time 30 -o /dev/null -w '%{url_effective}' "$repo/releases/latest") ||
    fail "cannot reach GitHub; check the internet connection and run this again"
  version=${url##*/}
fi
version=${version#v}
case "$version" in
  [0-9]*) ;;
  *) fail "no released version was found at $repo/releases" ;;
esac

# The first number that differs decides: 0.10.0 is newer than 0.9.1.
older() {
  [ "$1" = "$2" ] && return 1
  first=$(printf '%s\n%s\n' "$1" "$2" | awk -F. '{ printf "%05d%05d%05d %s\n", $1, $2, $3, $0 }' | sort | head -n1)
  [ "${first#* }" = "$1" ]
}

current=$(command -v orbit 2> /dev/null || true)
dir=${ORBIT_INSTALL_DIR:-}
if [ -n "$current" ]; then
  have=$(orbit --version 2> /dev/null | awk '{ print $2 }')
  if [ -n "$have" ] && ! older "$have" "$version"; then
    say "orbit $have is installed and up to date ($current)."
    exit 0
  fi
  say "Updating orbit ${have:-(unknown version)} to $version ($current)"
  if [ -z "$dir" ]; then
    dir=$(dirname "$current")
    [ -w "$dir" ] || fail "$dir needs an administrator to change; run: curl -fsSL $repo/releases/latest/download/install.sh | sudo sh"
  fi
else
  say "Installing orbit $version for $system"
fi
dir=${dir:-$HOME/.local/bin}

name="orbit-cli-$version-$system"
from=${ORBIT_DOWNLOAD:-$repo/releases/download/v$version}
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
curl -fsSL --max-time 300 "$from/$name.tar.gz" -o "$tmp/orbit.tar.gz" ||
  fail "the download of $name failed; check the internet connection, or look at $repo/releases"
tar -xzf "$tmp/orbit.tar.gz" -C "$tmp"
[ -f "$tmp/$name/orbit" ] || fail "the download has no orbit program; report it at $repo/issues"
mkdir -p "$dir"
# Moved in whole, so a running orbit keeps its old file.
cp "$tmp/$name/orbit" "$dir/.orbit.new"
chmod 755 "$dir/.orbit.new"
mv -f "$dir/.orbit.new" "$dir/orbit"
# A download from the internet is held back on macOS until it is allowed; this one was asked for.
[ "$system" = "${system#macos}" ] || xattr -d com.apple.quarantine "$dir/orbit" 2> /dev/null || true
"$dir/orbit" --version > /dev/null || fail "$dir/orbit does not start; report it at $repo/issues"

# So that a new terminal finds it.
case ":$PATH:" in
  *":$dir:"*) say "Done: $("$dir/orbit" --version). Try: orbit doctor" ;;
  *)
    case "${SHELL:-}" in
      */zsh) rc=$HOME/.zshrc ;;
      */bash) [ "$system" = "${system#macos}" ] && rc=$HOME/.bashrc || rc=$HOME/.bash_profile ;;
      */fish) rc=$HOME/.config/fish/config.fish ;;
      *) rc=$HOME/.profile ;;
    esac
    line="export PATH=\"$dir:\$PATH\"  # added by the Orbit installer"
    case "$rc" in *.fish) line="fish_add_path \"$dir\"  # added by the Orbit installer" ;; esac
    mkdir -p "$(dirname "$rc")"
    grep -qs "added by the Orbit installer" "$rc" || printf '\n%s\n' "$line" >> "$rc"
    say "Done: $("$dir/orbit" --version), in $dir."
    say "Open a new terminal window, then try: orbit doctor" ;;
esac
