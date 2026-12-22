#!/usr/bin/env bash
# Builds the demo repository (E12-01): fictional Acme infra + a synthetic twin attached to the
# supported agents. Everything in it is made up (fixtures/README.md).
#
#   --twin ivan  Russian: rules from his own (synthetic) chats, the default
#   --twin john  English: rules from public postmortems
#
#   docs/v2/demo/make-demo-repo.sh <out-dir> [--twin ivan|john] [--bin <aipk>]
#
# --bin: the command the harness configs run (default: `aipk` from PATH). The result is a git
# repository with two commits: the infra, then the attached twin — ready to push as is.
set -euo pipefail

usage() { echo "usage: $0 <out-dir> [--twin ivan|john] [--bin <aipk>]" >&2; exit 2; }
[ $# -ge 1 ] || usage
OUT=$1; shift
BIN=aipk
TWIN=ivan
while [ $# -gt 0 ]; do
  case "$1" in
    --bin) [ $# -ge 2 ] || usage; BIN=$2; shift 2 ;;
    --twin) [ $# -ge 2 ] || usage; TWIN=$2; shift 2 ;;
    *) usage ;;
  esac
done
case "$TWIN" in
  ivan) INFRA=demo-infra; GUIDE=DEMO.md; NAME="Иван" ;;
  john) INFRA=demo-infra-john; GUIDE=DEMO.john.md; NAME="John" ;;
  *) usage ;;
esac
ROOT=$(cd "$(dirname "$0")/../../.." && pwd)
[ -e "$OUT" ] && { echo "$OUT already exists" >&2; exit 1; }
command -v "$BIN" >/dev/null || { echo "$BIN not found (build it: cargo build --release -p aipk-cli)" >&2; exit 1; }

git_demo() { git -C "$OUT" -c user.name="AIPK demo" -c user.email=demo@acme.example "$@"; }

cp -r "$ROOT/fixtures/$INFRA" "$OUT"
mkdir -p "$OUT/twin"
cp -r "$ROOT/fixtures/twins/$TWIN" "$OUT/twin/$TWIN"
cp "$ROOT/docs/v2/demo/$GUIDE" "$OUT/DEMO.md"
git -C "$OUT" init -q -b main
git_demo add -A
git_demo commit -q -m "Acme infra (synthetic)"

"$BIN" attach "$OUT/twin/$TWIN" --repo "$OUT" --no-consent --bin "$BIN"
git_demo add -A
git_demo commit -q -m "Attach the twin «$NAME» (synthetic demo)"
echo
echo "demo repository: $OUT"
git -C "$OUT" log --oneline
