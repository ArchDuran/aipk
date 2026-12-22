#!/bin/sh
# Release notes from the commits since the previous tag (E11-01): `scripts/changelog.sh v0.3.0`.
# Merge commits are skipped; task ids (E7-01, FB-3) are kept at the start of the line.
set -eu
tag="${1:?usage: changelog.sh <tag>}"
prev=$(git describe --tags --abbrev=0 --match 'v[0-9]*' "$tag^" 2>/dev/null || true)
# the first v2 release counts from the end of v1
[ -n "$prev" ] || ! git rev-parse -q --verify archive/v1-final >/dev/null || prev=archive/v1-final
range="${prev:+$prev..}$tag"
echo "## aipk ${tag#v}"
echo
case "$prev" in
  "") echo "First release." ;;
  archive/*) echo "First release of AIPK v2 (digital twin of a senior engineer)." ;;
  *) echo "Changes since ${prev#v}:" ;;
esac
echo
git log --no-merges --pretty='- %s' "$range" | grep -v -e '^- Merge ' -e '^- fixup!' || true
echo
echo "Install: \`curl -fsSL https://aipk.dev/install.sh | sh\` · checksums: SHA256SUMS (signed: SHA256SUMS.minisig, key release/minisign.pub)."
