#!/usr/bin/env bash

set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PRE_PUSH="$ROOT_DIR/.husky/pre-push"
PRE_COMMIT="$ROOT_DIR/.husky/pre-commit"
COMMIT_MSG="$ROOT_DIR/.husky/commit-msg"

fail() {
  echo "Husky hook verification failed: $1" >&2
  exit 1
}

require_file() {
  if [ ! -f "$1" ]; then
    fail "Missing file: $1"
  fi
}

require_contains() {
  local file="$1"
  local pattern="$2"
  if ! grep -Fq "$pattern" "$file"; then
    fail "Expected pattern not found in $file: $pattern"
  fi
}

require_not_contains() {
  local file="$1"
  local pattern="$2"
  if grep -Fq -- "$pattern" "$file"; then
    fail "Unexpected pattern found in $file: $pattern"
  fi
}

# Same as require_not_contains, but ignores comment lines so a hook may still
# explain in prose which command it deliberately does not run.
require_code_not_contains() {
  local file="$1"
  local pattern="$2"
  if sed 's/[[:space:]]*#.*$//' "$file" | grep -Fq -- "$pattern"; then
    fail "Unexpected command found in $file: $pattern"
  fi
}

require_file "$PRE_PUSH"
require_contains "$PRE_PUSH" "cargo fmt --all -- --check"
require_contains "$PRE_PUSH" "bash scripts/validate-skill-frontmatter.sh"

# SPEC #3576: `git push` must never start a heavy Cargo job. Those jobs compile
# the workspace and saturate the host's CPU, and they run outside the
# host-wide verification lease because the hook hangs off `git push`, not off
# `gwtd`. Once #4339 made every worktree materialize its hooks, a single push
# per worktree was enough to run several instrumented suites at once, which is
# what produced the wall-clock fixture failures and the misread lease holders.
# Every check removed here is already enforced per pull request by the Lint and
# Test workflows, so this keeps the gate and drops only the duplicate.
require_code_not_contains "$PRE_PUSH" "cargo clippy"
require_code_not_contains "$PRE_PUSH" "cargo llvm-cov"
require_code_not_contains "$PRE_PUSH" "cargo install cargo-llvm-cov --locked"
require_code_not_contains "$PRE_PUSH" "rustup component add llvm-tools-preview"
require_code_not_contains "$PRE_PUSH" "ensure_coverage_tooling"
require_code_not_contains "$PRE_PUSH" "check-coverage-threshold.mjs"
require_code_not_contains "$PRE_PUSH" "cargo test"
require_code_not_contains "$PRE_PUSH" "cargo build"

# Issue #8687: the pre-push hook must not scan untracked directories.
# markdownlint-cli walks a directory argument before applying --ignore, so a
# test HOME left in target/ whose .gwt/runtime links to the shared runtime
# stalled `git push` for 45 minutes. Run the real hook against a throwaway
# repository and compare the files it hands to the linter.
verify_pre_push_lints_tracked_markdown_only() (
  unset GIT_DIR GIT_INDEX_FILE GIT_WORK_TREE GIT_PREFIX \
    GIT_OBJECT_DIRECTORY GIT_ALTERNATE_OBJECT_DIRECTORIES \
    GIT_NAMESPACE GIT_COMMON_DIR
  fixture="$(mktemp -d)"
  trap 'rm -rf "$fixture"' EXIT
  repo="$fixture/repo"
  mkdir -p "$fixture/bin" "$fixture/shared-runtime" "$repo/docs" \
    "$repo/scripts" "$repo/target/fresh-home/.gwt" "$repo/node_modules" "$repo/tasks"
  printf '#!/bin/sh\n' > "$fixture/bin/cargo"
  # shellcheck disable=SC2016 # expanded by the stub, not here
  printf '#!/bin/sh\nprintf "%%s\\n" "$@" >> "$LINT_ARGS"\n' > "$fixture/bin/bunx"
  chmod +x "$fixture/bin/cargo" "$fixture/bin/bunx"
  printf '#!/bin/sh\n' > "$repo/scripts/validate-skill-frontmatter.sh"
  for path in README.md "docs/with space.md" CHANGELOG.md \
    target/scratch.md node_modules/package.md tasks/todo.md; do
    printf '# Fixture\n' > "$repo/$path"
  done
  printf '# Fixture\n' > "$fixture/shared-runtime/package.md"
  ln -s "$fixture/shared-runtime" "$repo/target/fresh-home/.gwt/runtime"
  git -C "$repo" init -q
  git -C "$repo" add README.md docs CHANGELOG.md

  export LINT_ARGS="$fixture/lint-args"
  : > "$LINT_ARGS"
  (cd "$repo" && PATH="$fixture/bin:$PATH" sh "$PRE_PUSH" >/dev/null) \
    || fail "$PRE_PUSH failed in the tracked-Markdown fixture"
  expected="--bun
markdownlint-cli
--config
.markdownlint.json
README.md
docs/with space.md"
  if [ "$(cat "$LINT_ARGS")" != "$expected" ]; then
    fail "$PRE_PUSH must pass only tracked Markdown files to markdownlint, but passed: $(tr '\n' ' ' < "$LINT_ARGS")"
  fi
)
verify_pre_push_lints_tracked_markdown_only

require_file "$COMMIT_MSG"
require_contains "$COMMIT_MSG" 'bunx --package @commitlint/cli commitlint --edit "$1"'

if [ -f "$PRE_COMMIT" ]; then
  require_contains "$PRE_COMMIT" "bash scripts/validate-skill-frontmatter.sh"
  require_contains "$PRE_COMMIT" "bash scripts/run-local-backend-tests-on-commit.sh"
  require_not_contains "$PRE_COMMIT" "cargo clippy --all-targets --all-features -- -D warnings"
  require_not_contains "$PRE_COMMIT" "cargo fmt --all -- --check"
  require_not_contains "$PRE_COMMIT" "markdownlint-cli"
fi

echo "Husky hook verification passed."
