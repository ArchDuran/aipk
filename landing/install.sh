#!/bin/sh
# AIPK install script — https://aipk.dev/install.sh
#
#   curl -fsSL https://aipk.dev/install.sh | sh
#   curl -fsSL https://aipk.dev/install.sh | AIPK_VERSION=0.3.0 sh
#
# Detects OS/CPU, downloads the release archive, checks it against SHA256SUMS (and the minisign
# signature of SHA256SUMS when `minisign` is installed), installs `aipk` to ~/.local/bin.
# Environment: AIPK_VERSION (default: latest), AIPK_INSTALL_DIR, AIPK_RELEASE_URL (a mirror laid
# out as <url>/v<version>/<asset>).

set -eu

REPO="ArchDuran/aipk"
BASE="${AIPK_RELEASE_URL:-https://github.com/$REPO/releases/download}"
INSTALL_DIR="${AIPK_INSTALL_DIR:-$HOME/.local/bin}"
# the release key; the same one is built into aipk (release/minisign.pub)
PUBKEY="RWRUYDnqT+snIfjUPeMRg1YEkLdJbMjUH/neUTwpJsPk/e/Xw4FXFLjp"

say() { printf '%s\n' "$1"; }
die() { printf 'error: %s\n' "$1" >&2; exit 1; }

# a file:// mirror is copied directly: busybox wget cannot read it
if command -v curl >/dev/null 2>&1; then
  net() { curl -fsSL -o "$2" "$1"; }
elif command -v wget >/dev/null 2>&1; then
  net() { wget -q -O "$2" "$1"; }
else
  case "${AIPK_RELEASE_URL:-}" in file://*) ;; *) die "curl or wget is required" ;; esac
fi
fetch() {
  case "$1" in
    file://*) cp "${1#file://}" "$2" ;;
    *) net "$1" "$2" ;;
  esac
}
fetch_out() {
  case "$1" in
    file://*) cat "${1#file://}" ;;
    *) net "$1" - ;;
  esac
}
command -v tar >/dev/null 2>&1 || die "tar is required"

case "$(uname -s)" in
  Linux) os=linux ;;
  Darwin) os=macos ;;
  MINGW*|MSYS*|CYGWIN*) die "on Windows use: irm https://aipk.dev/install.ps1 | iex" ;;
  *) die "unsupported OS: $(uname -s)" ;;
esac
case "$(uname -m)" in
  x86_64|amd64) arch=x86_64 ;;
  arm64|aarch64) arch=aarch64 ;;
  *) die "unsupported CPU: $(uname -m)" ;;
esac
asset="aipk-${os}-${arch}.tar.gz"

version="${AIPK_VERSION:-}"
if [ -z "$version" ]; then
  say "Looking up the latest release..."
  version=$(fetch_out "https://api.github.com/repos/$REPO/releases/latest" 2>/dev/null \
    | sed -n 's/.*"tag_name": *"v\{0,1\}\([^"]*\)".*/\1/p' | head -1) || true
  [ -n "$version" ] || die "no published release found; set AIPK_VERSION (and AIPK_RELEASE_URL for a mirror)"
fi
version="${version#v}"
url="$BASE/v$version"

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

say "Downloading aipk $version ($os/$arch)..."
fetch "$url/$asset" "$tmp/$asset" || die "no $asset in release $version ($url)"
fetch "$url/SHA256SUMS" "$tmp/SHA256SUMS" || die "no SHA256SUMS in release $version"

if command -v minisign >/dev/null 2>&1; then
  fetch "$url/SHA256SUMS.minisig" "$tmp/SHA256SUMS.minisig" || die "no SHA256SUMS.minisig in release $version"
  minisign -Vq -P "$PUBKEY" -m "$tmp/SHA256SUMS" -x "$tmp/SHA256SUMS.minisig" \
    || die "the signature of SHA256SUMS is wrong — not installing"
  say "Signature of SHA256SUMS: ok."
else
  say "(minisign not installed: checking sha256 only)"
fi

want=$(grep " \*\{0,1\}$asset\$" "$tmp/SHA256SUMS" | cut -d' ' -f1)
[ -n "$want" ] || die "$asset is not listed in SHA256SUMS"
if command -v sha256sum >/dev/null 2>&1; then got=$(sha256sum "$tmp/$asset" | cut -d' ' -f1)
else got=$(shasum -a 256 "$tmp/$asset" | cut -d' ' -f1); fi
[ "$got" = "$want" ] || die "checksum mismatch for $asset — not installing"

mkdir -p "$INSTALL_DIR"
tar -xzf "$tmp/$asset" -C "$tmp" aipk
chmod 755 "$tmp/aipk"
mv -f "$tmp/aipk" "$INSTALL_DIR/aipk"

say ""
say "Installed aipk $version to $INSTALL_DIR/aipk"
case ":$PATH:" in
  *":$INSTALL_DIR:"*) ;;
  *) say "  $INSTALL_DIR is not in PATH; add to your shell profile:"
     say "    export PATH=\"$INSTALL_DIR:\$PATH\"" ;;
esac
say ""
say "Next: 'aipk connect template:sre-senior' — or open a repository with an attached twin."
