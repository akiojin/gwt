#!/usr/bin/env bash
#
# Clippy for the code only Windows compiles, on a Linux host
# (pr-ci-throughput FR-029).
#
# Clippy reads the `cfg(windows)` code of the Windows target without a Windows
# host. Three dependencies build C code for the target, which is all MinGW is
# needed for.
#
# In CI it runs before the merge, for a develop pull request, and not again on
# the merged tree. For a pull request that changes no Rust there is nothing to
# do. A list of changes that is empty or cannot be read skips nothing.
#
# Usage: ci-clippy-windows.sh [base commit]

set -euo pipefail

TARGET=x86_64-pc-windows-gnu
BASE="${1:-HEAD^1}"

if [[ "${GITHUB_ACTIONS:-}" == true && "${GITHUB_BASE_REF:-}" != develop ]]; then
  echo "[ci-clippy-windows] the develop pull requests ran it; skipped"
  exit 0
fi

files=$(git diff --name-only --no-renames "$BASE" HEAD) || files=""
if [[ -n "$files" ]] &&
  ! grep -qE '\.rs$|(^|/)Cargo\.(toml|lock)$|^\.cargo/|^rust-toolchain|^scripts/ci-clippy-windows\.sh$|^\.github/workflows/lint\.yml$' <<<"$files"; then
  echo "[ci-clippy-windows] this change has no Rust; skipped"
  exit 0
fi

if ! command -v x86_64-w64-mingw32-gcc >/dev/null 2>&1; then
  if [[ "${GITHUB_ACTIONS:-}" != true ]]; then
    echo "[ci-clippy-windows] install gcc-mingw-w64-x86-64 first" >&2
    exit 1
  fi
  sudo GITHUB_ACTIONS=true bash scripts/ci-apt.sh install -y gcc-mingw-w64-x86-64-win32
fi
rustup target add "$TARGET"

cargo clippy --target "$TARGET" -p gwt -p gwt-core --all-targets --all-features -- -D warnings
