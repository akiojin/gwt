# PR Check Flow (Detailed)

**Read-only mode.** Do not create/switch branches, push, or create/edit PRs.

## Decision Rules

1. Resolve repository, `head` branch, and `base` branch.
   - `head`: current branch (`git rev-parse --abbrev-ref HEAD`)
   - `base`: `develop` when `origin` has it, otherwise the remote default branch (`origin/HEAD`), unless the user specifies
2. Optionally collect local working tree state:
   - `git status --porcelain`
   - Report as context only; do not mutate files.
3. Fetch latest remote refs: `git fetch origin`
4. Resolve the current branch PR with JSON operation `pr.current`.
   - Use JSON operation `pr.view` for detailed inspection when a PR exists.
   - Treat the literal line `no current pull request` as the canonical no-PR sentinel.
   - If an open PR reports `mergeable: CONFLICTING`, `DIRTY`, or `BEHIND` unless its `pr.list` row has `required_status_checks_strict: false` or a `default_action` that starts with `leave:`, route to `FIX` immediately.
   - Treat any lower-level GitHub REST lookup as internal transport, not the normal path.
5. Count the commits the base does not have: `N = git rev-list --count "origin/<base>..HEAD"`.
6. Classify:
   - The PR state, an open PR's merge state, or `N` cannot be read --> `CHECK_FAILED` + `MANUAL_CHECK`
   - Any OPEN PR where `merged_at == null` and one of those merge states applies --> `OPEN_PR_BLOCKED` + `FIX`
   - Any other OPEN PR where `merged_at == null` --> `UNMERGED_PR_EXISTS` + `PUSH_ONLY`, or + `FIX` when `N = 0` (check CI / reviews / conflicts)
   - No open PR and `N = 0` --> `NOTHING_NEW` + `NO_ACTION`
   - No open PR and `N > 0` --> `CREATE_PR`, with `CLOSED_UNMERGED_ONLY` when only closed unmerged PRs exist, otherwise `NO_PR`

## Output Contract

Human-readable summary by default. JSON only if explicitly requested.

### Status values

| Status | Prefix | Action |
|--------|--------|--------|
| `NO_PR` | `>>` | `CREATE PR` |
| `CLOSED_UNMERGED_ONLY` | `>>` | `CREATE PR` |
| `UNMERGED_PR_EXISTS` | `>` / `~` | `PUSH ONLY`, or `FIX` when `N = 0` |
| `OPEN_PR_BLOCKED` | `~` | `FIX` |
| `NOTHING_NEW` | `--` | `NO ACTION` |
| `CHECK_FAILED` | `!!` | `MANUAL CHECK` |

### Per-status format

- **NO_PR:**
  `>> CREATE PR -- <N> new commit(s) for <head> -> <base> not covered by any PR.`

- **UNMERGED_PR_EXISTS:**

  ```text
  > PUSH ONLY -- Unmerged PR open for `<head>`.
     PR: #<number> <url>
  ```

  With `N = 0`: `~ FIX -- PR #<number> open, checking CI/reviews/conflicts.`

- **OPEN_PR_BLOCKED:**

  ```text
  ~ FIX -- PR #<number> is blocked by `mergeable: <merge state>`.
     PR: #<number> <url>
  ```

- **CLOSED_UNMERGED_ONLY:**

  ```text
  >> CREATE PR -- No open PR exists for <head> -> <base>; only closed unmerged PRs were found.
     Last closed PR: #<number> <url>
  ```

- **NOTHING_NEW:**
  `-- NO ACTION -- No commits ahead of <base>, no open PR.`

- **CHECK_FAILED:**

  ```text
  !! MANUAL CHECK -- Could not determine PR status.
     Reason: <reason>
     head: <head> -> base: <base>
  ```

Append when worktree is dirty:

```text
   (!) Worktree has uncommitted changes.
```

## Command Snippet

```bash
head="${HEAD_BRANCH:-$(git rev-parse --abbrev-ref HEAD)}"
base="${BASE_BRANCH:-}"

dirty=0
if [ -n "$(git status --porcelain)" ]; then dirty=1; fi

git fetch origin
if [ -z "$base" ]; then
  base=develop
  git show-ref --verify --quiet refs/remotes/origin/develop ||
    base=$(git symbolic-ref --short refs/remotes/origin/HEAD | sed 's|^origin/||')
fi

commit_count="$(git rev-list --count "origin/$base..HEAD")"
if ! pr_response="$("$GWT_BIN" <<'JSON' 2>/tmp/gwt-pr-current.err
{"schema_version":1,"operation":"pr.current","params":{}}
JSON
)"; then
  pr_status="CHECK_FAILED"; action="MANUAL_CHECK"
  reason="$(cat /tmp/gwt-pr-current.err)"
  printf '!! MANUAL CHECK -- Could not determine PR status.\n   Reason: %s\n' "$reason" >&2
  exit 1
fi
# gwtd prints one JSON envelope; the text lines are its `output`.
if ! pr_summary="$(printf '%s' "$pr_response" | jq -er 'select(.ok) | .output')"; then
  pr_status="CHECK_FAILED"; action="MANUAL_CHECK"
  printf '!! MANUAL CHECK -- Could not determine PR status.\n   Reason: pr.current returned no text output\n' >&2
  exit 1
fi
# The newest PR can be a finished one; only an open PR's merge state routes.
pr_state="$(printf '%s\n' "$pr_summary" | sed -n \
  -e 's/^no current pull request$/NONE/p' \
  -e 's/^PR #[0-9]* \[\([A-Z]*\)\].*/\1/p' | head -n1)"
merge_state="$(printf '%s\n' "$pr_summary" | sed -n 's/^mergeable: //p' | head -n1)"

# What cannot be read decides nothing: stop before anything is written.
missing=""
case "$pr_state" in
  OPEN) [ -n "$merge_state" ] || missing="the merge state" ;;
  NONE|CLOSED|MERGED) ;;
  *) missing="the PR state" ;;
esac
[ -n "$commit_count" ] || missing="the commit count"
if [ -n "$missing" ]; then
  pr_status="CHECK_FAILED"; action="MANUAL_CHECK"
  printf '!! MANUAL CHECK -- Could not determine PR status.\n   Reason: %s is unknown\n' "$missing" >&2
  exit 1
fi

# A failed read or a missing row leaves strict unknown, which synchronizes.
behind_may_stay() {
  number="$(printf '%s\n' "$pr_summary" | sed -n 's/^PR #\([0-9]*\) .*/\1/p' | head -n1)"
  printf '%s' '{"schema_version":1,"operation":"pr.list","params":{}}' | "$GWT_BIN" |
    jq -e --argjson number "${number:-0}" '.data.pull_requests[]
      | select(.number == $number)
      | .required_status_checks_strict == false
        or ((.default_action // "") | startswith("leave:"))' >/dev/null
}

if [ "$pr_state" != OPEN ]; then merge_state=""; fi
if printf '%s\n' "$merge_state" | grep -Eq '^(CONFLICTING|DIRTY)$'; then
  pr_status="OPEN_PR_BLOCKED"; action="FIX"
elif [ "$merge_state" = BEHIND ] && ! behind_may_stay; then
  pr_status="OPEN_PR_BLOCKED"; action="FIX"
elif [ "$pr_state" = OPEN ] && [ "$commit_count" -gt 0 ]; then
  pr_status="UNMERGED_PR_EXISTS"; action="PUSH_ONLY"
elif [ "$pr_state" = OPEN ]; then
  pr_status="UNMERGED_PR_EXISTS"; action="FIX"
elif [ "$commit_count" -eq 0 ]; then
  pr_status="NOTHING_NEW"; action="NO_ACTION"
elif [ "$pr_state" = CLOSED ]; then
  pr_status="CLOSED_UNMERGED_ONLY"; action="CREATE_PR"
else
  # After a merge, the new commits are in no PR.
  pr_status="NO_PR"; action="CREATE_PR"
fi

# For checks/reviews/threads, continue with JSON operations:
# {"operation":"pr.view","params":{"number":123}}
# {"operation":"pr.checks","params":{"number":123}}
# {"operation":"pr.reviews","params":{"number":123}}
# {"operation":"pr.review_threads","params":{"number":123}}
```
