#!/usr/bin/env bash
# Builds the demo repository (E12-01): fictional Acme infra + the synthetic twin «Иван» attached to
# Claude Code and Codex. Everything in it is made up (fixtures/README.md).
#
#   docs/v2/demo/make-demo-repo.sh <out-dir> [--bin <aipk>]
#
# --bin: the command the harness configs run (default: `aipk` from PATH). The result is a git
# repository with two commits: the infra, then the attached twin — ready to push as is.
set -euo pipefail

usage() { echo "usage: $0 <out-dir> [--bin <aipk>]" >&2; exit 2; }
[ $# -ge 1 ] || usage
OUT=$1; shift
BIN=aipk
while [ $# -gt 0 ]; do
  case "$1" in
    --bin) [ $# -ge 2 ] || usage; BIN=$2; shift 2 ;;
    *) usage ;;
  esac
done
ROOT=$(cd "$(dirname "$0")/../../.." && pwd)
[ -e "$OUT" ] && { echo "$OUT already exists" >&2; exit 1; }
command -v "$BIN" >/dev/null || { echo "$BIN not found (build it: cargo build --release -p aipk-cli)" >&2; exit 1; }

git_demo() { git -C "$OUT" -c user.name="AIPK demo" -c user.email=demo@acme.example "$@"; }

cp -r "$ROOT/fixtures/demo-infra" "$OUT"
mkdir -p "$OUT/twin"
cp -r "$ROOT/fixtures/twins/ivan" "$OUT/twin/ivan"
cp "$ROOT/docs/v2/demo/DEMO.md" "$OUT/DEMO.md"
git -C "$OUT" init -q -b main
git_demo add -A
git_demo commit -q -m "Acme infra (synthetic)"

"$BIN" attach "$OUT/twin/ivan" --repo "$OUT" --no-consent --bin "$BIN"
git_demo add -A
git_demo commit -q -m "Attach the twin «Иван» (synthetic demo)"
echo
echo "demo repository: $OUT"
git -C "$OUT" log --oneline
