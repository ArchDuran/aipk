#!/bin/sh
# A release laid out like the published one, for this machine only, to try install.sh and the
# launcher without publishing: scripts/release-local.sh <dir> [minisign secret key]
#   AIPK_RELEASE_URL=file://<dir> sh landing/install.sh
#   AIPK_RELEASE_URL=file://<dir> aipk attach <twin> --launcher
# Extra archives for other platforms can be dropped into <dir>/v<version>/ before signing
# (AIPK_EXTRA="path/aipk-linux-aarch64.tar.gz ...").
set -eu
out="${1:?usage: release-local.sh <dir> [secret key]}"
key="${2:-$HOME/.config/aipk-release/minisign.key}"
v=$(sed -n 's/^version *= *"\(.*\)"/\1/p' Cargo.toml | head -1)
case "$(uname -s)-$(uname -m)" in
  Linux-x86_64) p=linux-x86_64 ;; Linux-aarch64) p=linux-aarch64 ;;
  Darwin-x86_64) p=macos-x86_64 ;; Darwin-arm64) p=macos-aarch64 ;;
  *) echo "unsupported host" >&2; exit 1 ;;
esac
cargo build -q --release -p aipk-cli
d="$out/v$v"
mkdir -p "$d"
tmp=$(mktemp -d)
cp target/release/aipk "$tmp/aipk"
tar -czf "$d/aipk-$p.tar.gz" -C "$tmp" aipk
rm -rf "$tmp"
for f in ${AIPK_EXTRA:-}; do cp "$f" "$d/"; done
(cd "$d" && sha256sum aipk-* > SHA256SUMS)
minisign -S -s "$key" -m "$d/SHA256SUMS" -t "aipk v$v (local)" >/dev/null
echo "release v$v in $d:"
ls "$d"
