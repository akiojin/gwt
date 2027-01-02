# PR Creation Flow (Detailed)

## Step 1: Confirm repo + branches

- Repo root: `git rev-parse --show-toplevel`
- Current branch (head): `git rev-parse --abbrev-ref HEAD`
- Base branch: `develop` when `origin` has it, otherwise the remote default branch (`origin/HEAD`), unless the user specifies.

## Step 2: Check local working tree state (preflight)

- Run `git status --porcelain`.
- If empty, continue.
- If non-empty, show detected files and ask the user to choose:
  - Continue as-is
  - Abort
  - Manual cleanup first (`git commit` / `git stash` / `git clean`) and rerun
- Proceed only when the user explicitly chooses continue.

## Step 3: Fetch latest remote state

- `git fetch origin` to ensure accurate comparison

## Step 4: Check branch sync against base (critical)

- Run `git rev-list --left-right --count "HEAD...origin/$base"`.
- Parse the result as `ahead behind`.
- If `behind == 0`, continue.
- If `behind > 0`, do **not** merge just because the base advanced. Merging
  moves HEAD, which voids the canonical verification record and forces the
  whole matrix to run again for a base advance that did not touch this work.
  Probe for a textual conflict without touching the worktree:
  `git merge-tree --write-tree HEAD "origin/$base"`.
  - Exit status `0` (no conflict): keep the verified HEAD and create the PR
    behind the base. `pr.create` gates on the HEAD + diff fingerprint, not on
    the base, so the existing record stays fresh. After creation follow
    BRANCH-BEHIND in [fix-flow.md](fix-flow.md): it says when the PR stays
    `BEHIND` and when to run JSON operation `pr.update_branch`, after which
    required CI validates the merged head.
  - Exit status `1` (conflict): merge with `git merge "origin/$base"` (never
    rebase), resolve only when coherent, push, then re-run the canonical
    matrix (`verify.plan` → `verify.run`) before PR creation. If you cannot
    resolve with high confidence, stop and ask the user.
  - Any other exit status (for example a Git too old for `--write-tree`):
    fall back to the conflict path.
- Local re-verification is skipped only on that conflict-free result. No
  file-overlap heuristic is used; semantic breakage across non-conflicting
  changes is caught by required CI after `pr.update_branch` or by post-merge
  CI.

## Step 5: Check existing PR for head branch

- Use JSON operation `pr.current` as the normal path for current-branch PR discovery.
- Treat the literal line `no current pull request` as the canonical no-PR sentinel.
- Treat `merged_at` as the source of truth for "merged".
- Treat `state == open && merged_at == null` as the source of truth for "existing active PR".
- Treat open PR `mergeable: CONFLICTING` / `DIRTY`, and `BEHIND` unless its `pr.list` row has `required_status_checks_strict: false` or a `default_action` that starts with `leave:`, as blocking states that must enter fix flow before any push-only path.

### Decision rules

1. **Do not create or switch branches.** Always use the current branch as head.
2. **In a repository with `develop`, `main` accepts `develop` or validated `release/vX.Y.Z` snapshots.** A same-repository snapshot must match its merge base's source tree on `develop`, as proven by required `check-source-branch`. Refuse other sources. Prepare Release owns snapshot creation; never create or advance release branches locally.
3. **No PR exists** --> create a new PR when `git rev-list --count "origin/$base..HEAD"` is above 0.
4. **Open unmerged PR exists and its merge state is not blocking** --> push only (do not create a new PR), or fix mode when that count is 0. Only update title/body/labels if explicitly requested.
5. **Open unmerged PR exists and its merge state is blocking** (`CONFLICTING` / `DIRTY`, or `BEHIND` unless its `pr.list` row has `required_status_checks_strict: false` or a `default_action` that starts with `leave:`) --> switch to fix mode before push-only.
6. **No open unmerged PR; at least one merged** --> the same count is the source of truth for new work: create a new PR when it is above 0.
7. **Only closed unmerged PRs** --> create a new PR when that count is above 0.
8. **No open unmerged PR and that count is 0** --> NO ACTION.
9. **The PR state, an open PR's merge state, or that count cannot be read** --> stop before any push or PR write.

## Step 6: Decide PR readiness before pushing

- Apply the Ready PR Gate before any code-changing push or PR write.
- Create a Ready PR. The repository decides whether auto-merge is enabled;
  do not enable it yourself. If the change is not a releaseable slice, has
  known blockers or Remaining acceptance, or lacks pre-PR PASS evidence,
  repair the failure before creating a PR. Report NO ACTION if no safe
  in-scope repair can proceed.

## Step 7: Ensure the head branch is pushed

- Push only after the Ready PR Gate passes.
- If no upstream: `git push -u origin <head>`
- Otherwise: `git push`

## Step 8: Collect PR inputs

- Title, Summary, Context, Changes, Testing, PR Readiness, Risk/Impact, Deployment, Screenshots, Related Links, Notes
- Optional: labels, reviewers, assignees
- Derive missing sections from the diff, linked Issues/SPECs, and executed tests before asking the user.

## Step 9: Build PR body from template

- Template path: the current runtime's `gwt-manage-pr/references/pr-body-template.md`
- Fill all required placeholders.
- If a conditional section does not apply, remove the entire section.
- Remove any `<!-- GUIDE: ... -->` comments from the final output.
- If any required section still contains TODO after inference, ask only for the irreducible missing information.

### Section classification

| Section | Required | Notes |
|---------|----------|-------|
| Summary | **YES** | 1-3 bullet points. Include both the what and the why. |
| Changes | **YES** | Enumerate changes by file or module. |
| Testing | **YES** | List commands or exact manual test steps. |
| PR Readiness | **YES** | State Ready for review. Include releaseable slice, Known blockers, and Remaining acceptance. |
| Closing Issues | **YES** | `Closes #N` or `None`. |
| Related Issues / Links | **YES** | Reference-only. `#N` or URL or `None`. |
| Checklist | **YES** | Review every item; mark checked or N/A with reason. |
| Context | Conditional | Required when 3+ files changed or non-trivial rationale. |
| Decided without asking | Conditional | Required for an autonomous launch. One line for each choice made without asking, or `None`. |
| Risk / Impact | Conditional | Required when breaking, performance-sensitive, or rollback needed. |
| Screenshots | Conditional | Required only for UI changes. |
| Deployment | Optional | Include only when deployment steps exist. |
| Notes | Optional | Include only when reviewers need extra context. |

### Validation (agent must check before creating PR)

1. Do not create a PR if any required section still contains `TODO`.
2. Each Summary bullet must be a single sentence. No vague wording.
3. Changes must reference specific file or module names.
4. Testing must be reproducible. No vague "tested."
5. PR Readiness must be Ready for review after the Ready PR Gate passes. Do not create a PR while the gate fails.
6. Add a reason comment to every unchecked checklist item.
7. Closing Issues: `Closes #N` or `None` only. Bare `#N` without keyword is forbidden.
8. If `#N` in Related Issues should auto-close, it must also appear in Closing Issues as `Closes #N`.

## Step 10: Create or update the PR

- Canonical path:
  - Create: JSON operation `pr.create` with `params.base`, optional `params.head`, `params.title`, `params.body`, and optional `params.labels`, after the Ready PR Gate passes.
  - Update: JSON operation `pr.edit` with `params.number`, optional `params.title`, optional `params.body`, and optional `params.add_labels`.
- Transport note: the current implementation may still use GitHub REST / `gh` internally, but agent-facing workflow should stay on gwtd JSON operations.

## Step 11: Return PR URL

- Read the URL from `pr.create` / `pr.edit` output, or use JSON operation `pr.view`.

## Step 12: Post-PR CI/merge check (automatic)

- After PR creation or push, enter fix mode to inspect CI status, merge state, and review feedback.
- If all CI checks are still pending, poll (30s interval) until complete.
- If conflicts, review issues, or CI failures are detected, proceed with fix workflow.

## Command Snippet

```bash
head=$(git rev-parse --abbrev-ref HEAD)
base=develop
git show-ref --verify --quiet refs/remotes/origin/develop ||
  base=$(git symbolic-ref --short refs/remotes/origin/HEAD | sed 's|^origin/||')
PR_BODY_TEMPLATE="${GWT_MANAGE_PR_TEMPLATE:-}"

if [ -z "$PR_BODY_TEMPLATE" ]; then
  for candidate in \
    ".codex/skills/gwt-manage-pr/references/pr-body-template.md" \
    ".claude/skills/gwt-manage-pr/references/pr-body-template.md"
  do
    if [ -f "$candidate" ]; then
      PR_BODY_TEMPLATE="$candidate"
      break
    fi
  done
fi

base_compare_has_diff() {
  git diff --quiet "origin/$base...HEAD" -- 2>/dev/null
  case $? in
    0) echo "no" ;;
    1) echo "yes" ;;
    *) echo "" ;;
  esac
}

if [ ! -f "$PR_BODY_TEMPLATE" ]; then
  echo "PR template not found: $PR_BODY_TEMPLATE" >&2
  exit 1
fi

# Preflight: local working tree state
status_lines=$(git status --porcelain)
if [ -n "$status_lines" ] && [ "${ALLOW_DIRTY_WORKTREE:-0}" != "1" ]; then
  echo "Detected local uncommitted/untracked changes:" >&2
  echo "$status_lines" >&2
  exit 1
fi

git fetch origin
commit_count="$(git rev-list --count "origin/$base..HEAD" 2>/dev/null || echo "")"

# Check branch sync against base
divergence=$(git rev-list --left-right --count "HEAD...origin/$base" 2>/dev/null) || {
  echo "Failed to compare HEAD with origin/$base" >&2; exit 1
}
behind_count=$(echo "$divergence" | awk '{print $2}')

if [ "${behind_count:-0}" -gt 0 ] &&
  ! git merge-tree --write-tree HEAD "origin/$base" >/dev/null; then
  # Conflict only: merge locally, then re-run verify.plan / verify.run.
  # A conflict-free behind branch keeps its verified HEAD; sync after creation.
  git merge "origin/$base" || { echo "Merge conflicts." >&2; exit 1; }
  git push -u origin "$head"
  echo "Base merged: re-run verify.plan / verify.run before PR creation." >&2
  exit 1
fi

# Check existing PRs (canonical surface)
if ! pr_response="$("$GWT_BIN" <<'JSON' 2>/tmp/gwt-pr-current.err
{"schema_version":1,"operation":"pr.current","params":{}}
JSON
)"; then
  echo "Failed to resolve current PR:" >&2
  cat /tmp/gwt-pr-current.err >&2
  exit 1
fi
# gwtd prints one JSON envelope; the text lines are its `output`.
if ! pr_summary="$(printf '%s' "$pr_response" | jq -er 'select(.ok) | .output')"; then
  echo "Failed to resolve current PR: pr.current returned no text output" >&2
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
  echo "Failed to resolve current PR: $missing is unknown" >&2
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
  action=fix
elif [ "$merge_state" = BEHIND ] && ! behind_may_stay; then
  action=fix
elif [ "$pr_state" = OPEN ] && [ "$commit_count" -gt 0 ]; then
  action=push_only
elif [ "$pr_state" = OPEN ]; then
  action=fix
elif [ "$commit_count" -eq 0 ]; then
  action=none
else
  action=create
fi

case "$action" in
  create)
    git push -u origin "$head"
    body_json="$(jq -Rs . < /tmp/pr-body.md)"
    "$GWT_BIN" <<JSON
{"schema_version":1,"operation":"pr.create","params":{"base":"$base","head":"$head","title":"...","body":$body_json,"draft":false}}
JSON
    ;;
  fix)
    printf '%s\n' "$pr_summary"
    echo "Existing PR is blocked by merge state or has no new commits; enter fix workflow." >&2
    ;;
  push_only)
    git push
    printf '%s\n' "$pr_summary"
    ;;
  none)
    echo "No action needed"
    ;;
esac
```
