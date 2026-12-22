#!/bin/sh
# Writes checksums.json from a release's SHA256SUMS (the release workflow runs this before
# `npm publish`, after checking the minisign signature): make-checksums.sh <SHA256SUMS>
set -eu
sums="${1:?usage: make-checksums.sh <SHA256SUMS>}"
here=$(dirname "$0")
{
  printf '{\n'
  grep -E '^[0-9a-f]{64} +\*?aipk-' "$sums" | sed -E 's/^([0-9a-f]{64}) +\*?(.*)$/  "\2": "\1"/' | sed '$!s/$/,/'
  printf '}\n'
} > "$here/checksums.json"
cat "$here/checksums.json"
