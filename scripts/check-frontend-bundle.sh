#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TMPDIR="$(mktemp -d)"

cleanup() {
  rm -rf "$TMPDIR"
}
trap cleanup EXIT

printf '{"private":true,"type":"module"}\n' > "$TMPDIR/package.json"
ln -s "$ROOT/crates" "$TMPDIR/crates"

cd "$TMPDIR"

# Every module of the page, so a new one is checked without being listed.
printf '%s\0' crates/gwt/web/*.js crates/gwt/web/react/islands.js |
  xargs -0 -n 1 -P 4 node --preserve-symlinks --preserve-symlinks-main --check
