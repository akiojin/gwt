# Project Workspace — Initialization, Clone, Migration

## Background

gwt-tui needs to handle three distinct startup scenarios:

1. **No repository** — launched in an empty or non-repo directory → guide user through cloning
2. **Existing repository** — launched in a git repo → normal workspace entry
3. **Legacy repository** — launched in a bare or legacy gwt repository → migration guidance

Currently, gwt-tui assumes a valid git repository exists and shows an empty Branches screen when no repo is found. This SPEC addresses the initialization flow, clone wizard, and workspace migration.

## User Stories

### US-1: First-time workspace setup (P0)

As a developer launching gwt-tui in a directory without a Git repository, I want to be guided through repository cloning so that I can start working immediately.

**Acceptance Scenarios:**

1. Given gwt-tui is launched in an empty directory, when the TUI starts, then an Initialization screen is displayed (fullscreen, modal, blocks other navigation).
2. Given the Initialization screen is displayed, when the user enters a repository URL and presses Enter, then a Normal Shallow Clone (`git clone --depth=1`) is executed.
3. Given the clone completes successfully, when the TUI transitions, then the workspace reloads in-place (no restart) and the Management layer is shown.
4. Given the clone fails, when the error is shown, then the user is returned to the URL input to retry.
5. Given the Initialization screen is displayed, when the user presses Esc, then gwt-tui exits.
6. Given gwt-tui is launched in a non-empty non-repo directory, then the same Initialization screen is displayed.

### US-2: Normal Clone only (P0)

As a developer, I want gwt to use Normal Clone instead of Bare Clone so that the repository structure is simpler.

**Acceptance Scenarios:**

1. Given the Clone Wizard is invoked, when the user provides a URL, then only Normal Shallow Clone is offered.
2. Given the clone target has a `develop` branch, when cloning completes, then `develop` is checked out.
3. Given the clone target does not have `develop`, when cloning completes, then the default branch is checked out.

### US-3: Existing repository detection (P0)

As a developer, I want gwt-tui to detect an existing Git repository and enter the workspace directly.

**Acceptance Scenarios:**

1. Given gwt-tui is launched inside a Git repository, when the TUI starts, then it detects the repo root and enters Management layer with Branches tab.
2. Given gwt-tui is launched inside a worktree, when the TUI starts, then it resolves to the main repo root.
3. Given the shared project-index runtime is missing or corrupted, when gwt-tui enters an existing repository, then it repairs `~/.gwt/runtime/chroma_index_runner.py` and the managed Python venv before search features are used.

### US-4: Legacy bare repo migration guidance (P1)

As a developer with a legacy bare repository, I want clear guidance on how to migrate to a normal clone.

**Acceptance Scenarios:**

1. Given gwt-tui is launched in a bare repository, when detected, then an error screen displays migration instructions.
2. The migration instructions include the command to re-clone: `git clone --depth=1 <url>`.

### US-5: develop branch commit protection (P1)

As a project maintainer, I want develop to be protected from accidental direct commits.

**Acceptance Scenarios:**

1. Given gwt clones a new repository, when clone completes, then a pre-commit hook is auto-installed blocking commits on develop.
2. Given the hook is installed, when any process attempts `git commit` on develop, then the commit is rejected with a clear error.

## Edge Cases

- Clone URL with authentication required (SSH key, token) — display git error clearly
- Repository with no branches — handle gracefully
- Interrupted clone (Ctrl+C) — clean up partial clone directory
- Pre-commit hook already exists — merge rather than overwrite
- Nested git repositories — use closest parent repo

## Functional Requirements

- **FR-001**: Detect repo type on startup: `Normal`, `Bare`, `NonRepo`. Detection scans the given path, its child directories (for `*.git` bare repos and worktree markers), and parent directories.
- **FR-002**: `ActiveLayer::Initialization` added to model — fullscreen modal, blocks Ctrl+G
- **FR-003**: Initialization screen: URL input field, clone progress, error display
- **FR-004**: Clone uses `git clone --depth=1 <url>`, attempts `-b develop` first
- **FR-005**: After successful clone, `Model::reset(new_repo_root)` reloads all state in-place
- **FR-006**: Bare repo detection shows migration error screen (not Initialization)
- **FR-007**: Pre-commit hook auto-installed after clone, blocking commits on develop/main
- **FR-008**: Hook preserves existing `.git/hooks/pre-commit` content (append, not overwrite)
- **FR-009**: Workspace initialization creates or repairs `~/.gwt/runtime/chroma_index_runner.py` from the repo-tracked runtime asset.
- **FR-010**: Workspace initialization creates or repairs the managed project-index Python venv under `~/.gwt/runtime/chroma-venv`.
- **FR-011**: Existing repository startup runs the same runtime repair path before search features load.
- **FR-012**: Runtime bootstrap failures degrade to a warning notification and do not abort TUI startup or clone completion.
- **FR-013**: Runtime bootstrap validates bootstrap Python candidates by execution and accepts only supported Python 3.9+ candidates before creating the managed search venv.
- **FR-014**: Runtime bootstrap validates Windows launcher candidates by execution instead of path heuristics, accepting any candidate that successfully reports a supported Python 3.9+ runtime.
- **FR-015**: Warning notifications for runtime bootstrap failure include stable project-index classification plus user-facing detail; installation guidance is reserved for true no-candidate cases.
- **FR-016**: Runtime bootstrap discovers versioned `python3.x` executables beyond a fixed baked-in list so future Python minors remain eligible when present on PATH.
- **FR-017**: All vector index data is consolidated under `~/.gwt/index/<repo-hash>/`. The legacy `$WORKTREE/.gwt/index/` location is abolished and removed automatically when detected.
- **FR-018**: `repo-hash` is computed as the SHA256[:16] of the normalized origin URL obtained via `git remote get-url origin`. Normalization strips `.git` suffix, lowercases the host and path, and unifies HTTPS / SSH forms (`https://github.com/akiojin/gwt.git` and `git@github.com:akiojin/gwt.git` produce the same hash).
- **FR-019**: The Issue index lives at `~/.gwt/index/<repo-hash>/issues/` and is Worktree-independent. gwt TUI startup kicks an asynchronous background refresh subject to a fixed 15-minute TTL; startup completion never blocks on the refresh.
- **FR-020**: SPEC and File indexes live at `~/.gwt/index/<repo-hash>/worktrees/<wt-hash>/{specs,files}/` and are scoped per Worktree. `wt-hash` is the SHA256[:16] of the canonicalized absolute Worktree path.
- **FR-021**: gwt TUI maintains a resident `notify` watcher (tokio task) per open Worktree. Filesystem events are debounced for 2 seconds and batched up to 100 paths before incremental re-embedding is triggered. `.gitignore` rules are honored when filtering events.
- **FR-022**: When an agent pane spawns for a Worktree whose watcher is not yet running, the watcher is started and an integrity check compares `manifest.json` (`(path, mtime, size)` tuples) with the current state, re-embedding only the diff.
- **FR-023**: The `chroma_index_runner.py` `search-*` actions automatically build the target index when it is missing, then perform the search. Build progress is emitted as NDJSON on stderr (`{"phase":"indexing","done":N,"total":M}`). The `--no-auto-build` flag suppresses this fallback (used by TUI-driven calls that have already arranged for explicit builds).
- **FR-024**: Each index DB directory is protected by a `.lock` sentinel file. Writers acquire an exclusive lock; readers acquire a shared lock. Python uses `portalocker`, Rust uses `fs2`. Locks are released even on exception/panic.
- **FR-025**: ChromaDB collections use `intfloat/multilingual-e5-base` as the embedding model. The runner transparently prepends a `passage:` prefix when embedding documents and a `query:` prefix when embedding queries; existing prefixes are detected to avoid double-application on re-index.
- **FR-026**: At startup, gwt reconciles `~/.gwt/index/<repo-hash>/worktrees/` with `git worktree list` and removes orphan directories. When the user removes a Worktree via gwt TUI, the corresponding index directory is deleted immediately.
- **FR-027**: At startup, any legacy `$WORKTREE/.gwt/index/` directories are detected and removed silently. No data migration is performed; rebuilds are cheap.
- **FR-028**: When gwt launches an agent pane, the environment variables `GWT_REPO_HASH` and `GWT_WORKTREE_HASH` are exported to the pane so that skill-driven runner calls can reconstruct the DB path without re-deriving from `git remote`.
- **FR-029**: Auto-indexing is always ON. No opt-out configuration is provided.

## Implementation Details

### ActiveLayer Extension

```rust
pub enum ActiveLayer {
    Initialization,  // NEW: shown when no repo detected
    Main,
    Management,
}
```

### Repo Detection Flow

```
startup(path)
  ├─ path/.git exists → Normal → ActiveLayer::Management
  ├─ path/HEAD+objects+refs → Bare → migration screen
  ├─ child dir has *.git bare repo or .git worktree marker → Bare → migration screen
  ├─ child dir has .git/ directory → Normal → ActiveLayer::Management
  ├─ parent dir has .git → Normal → ActiveLayer::Management
  └─ none found → NonRepo → ActiveLayer::Initialization (clone wizard)
```

This means launching gwt in a bare repo workspace directory (e.g., `/path/gwt/` containing `gwt.git/` + `develop/` + `feature/`) correctly detects the Bare layout.

### Clone Command

```bash
# Clone into current directory (must be empty)
git clone --depth=1 -b develop <url> .
# fallback if develop doesn't exist:
git clone --depth=1 <url> .
```

### Worktree Location

Worktrees are created at the same directory level as the repository, using the
branch name itself as the relative directory hierarchy:
```
/home/user/projects/
├── my-repo/            ← main clone (develop checked out)
├── feature/
│   ├── feature-1/      ← git worktree for feature/feature-1
│   └── feature-2/      ← git worktree for feature/feature-2
└── bugfix/
    └── bugfix-1/       ← git worktree for bugfix/bugfix-1
```

### Full Initialization (on first launch in repo)

1. `~/.gwt/config.toml` — create with defaults if not exists
2. `.git/hooks/pre-commit` — install develop/main commit protection
3. `specs/` — create directory if not exists
4. `~/.gwt/runtime/chroma_index_runner.py` — write the repo-tracked project-index runner if missing or outdated
5. `~/.gwt/runtime/chroma-venv/` — create or repair the managed Python venv used for project index operations
6. Skill embedding — deferred to agent launch (per SPEC-1438 lifecycle)

### Project Index Runtime Lifecycle

- Runtime assets live in the repo and are copied into `~/.gwt/runtime/` during workspace initialization and normal startup repair.
- The managed venv lives at `~/.gwt/runtime/chroma-venv/` for backward compatibility with existing skills and user environments.
- If the venv is missing, lacks `chromadb`, or fails the import probe, gwt rebuilds it once before surfacing a warning.
- Bootstrap Python selection is validated by actually executing candidates, so broken aliases do not get chosen for venv creation while working Store/launcher entrypoints remain usable.
- On Windows, bootstrap guidance references `python` and `py -3` because either may be the working entrypoint after installation.
- Startup and clone completion continue even when runtime repair fails; the user sees a warning instead of an app crash.

### Index Storage Layout

```
~/.gwt/
└── index/
    └── <repo-hash>/                       # SHA256(normalized origin URL)[:16]
        ├── meta.json                      # { repo_url, schema_version, created_at }
        ├── issues/                        # Worktree-independent
        │   ├── chroma.sqlite3
        │   ├── .lock                      # flock sentinel
        │   └── meta.json                  # { last_full_refresh, ttl_minutes }
        └── worktrees/
            └── <wt-hash>/                 # SHA256(absolute worktree path)[:16]
                ├── meta.json              # { worktree_path, branch, schema_version }
                ├── manifest.json          # [(rel_path, mtime, size)]
                ├── .lock
                ├── specs/
                │   └── chroma.sqlite3
                └── files/
                    └── chroma.sqlite3     # files_code + files_docs collections
```

The legacy `$WORKTREE/.gwt/index/` location is no longer used. `.gitignore` entries pointing at it remain harmless and are not actively pruned.

### Watcher Lifecycle

```
TUI startup
  ├─ load_initial_data()
  ├─ spawn tokio: reconcile_repo(repo_root)
  │     ├─ remove legacy $WORKTREE/.gwt/index/
  │     └─ GC orphan ~/.gwt/index/<repo>/worktrees/<wt>/
  ├─ spawn tokio: refresh_issues_if_stale(repo_hash, ttl=15min)
  │     └─ if stale: spawn runner index-issues, update meta.json
  └─ for each open worktree: spawn tokio: start_watcher(repo_hash, wt_hash, path)

Pane launch (spawn_pty_for_session)
  ├─ if watcher_for(wt_hash) absent: start_watcher(...)
  └─ spawn tokio: integrity_check(manifest.json vs current fs)
        └─ if diff: runner index-files --mode incremental

Worktree remove (via TUI)
  └─ remove_worktree_index(repo_hash, wt_hash) → rm -rf ~/.gwt/index/<repo>/worktrees/<wt>/
```

### Search Fallback Contract

`chroma_index_runner.py search-*` checks for the existence of the target ChromaDB sqlite file. If absent (and `--no-auto-build` is not set), the runner:

1. Acquires the `.lock` sentinel.
2. Emits `{"phase":"indexing","done":0,"total":N}` NDJSON to stderr.
3. Runs the corresponding `index-*` action in-process (full mode).
4. Streams progress lines as embeddings complete.
5. Releases the lock and re-runs the search.
6. Returns the normal `{"ok":true,"results":[...]}` JSON on stdout.

LLM/skill clients see no difference from a normal successful search except for elapsed time. The first call after a `gwt-search` cold start may take tens of seconds.

### Embedding Model

- Model: `intfloat/multilingual-e5-base` (via `sentence-transformers`).
- The model weights are downloaded on first use to `~/.cache/huggingface/` (~440 MB). Subsequent runs reuse the cache.
- The runner injects a custom Chroma `EmbeddingFunction` that:
  - In `embed_documents()`, prepends `"passage: "` to each input.
  - In `embed_query()`, prepends `"query: "` to each input.
  - Detects existing prefixes to avoid double-application when re-indexing.
- This is mandatory for e5: omitting prefixes degrades retrieval quality severely.

### Skill Embedding Lifecycle (per SPEC-1438)

Skills are embedded on **every agent launch**, NOT during workspace initialization:
- Claude Code: `.claude/skills/`, `.claude/commands/`, `.claude/settings.local.json`
- Codex: `.codex/skills/`, `.codex/hooks.json`
- Gemini: `.gemini/skills/`
- Registration/repair runs on each launch targeting the worktree root
- Generated files excluded via `.git/info/exclude`

### Pre-commit Hook

```bash
#!/bin/sh
# gwt-managed: protect develop and main branches
branch=$(git symbolic-ref --short HEAD 2>/dev/null)
if [ "$branch" = "develop" ] || [ "$branch" = "main" ]; then
  echo "ERROR: Direct commits to $branch are blocked by gwt."
  echo "Create a feature branch: git checkout -b feature/<name>"
  exit 1
fi
```

### Keybindings (Initialization Screen)

| Keybinding | Action |
|------------|--------|
| `Enter` | Start clone |
| `Esc` | Exit gwt-tui |
| Typing | URL input |
| `Backspace` | Delete character |

## Non-Functional Requirements

- **NFR-001**: Clone shows progress indication
- **NFR-002**: Model reset after clone completes within 2 seconds
- **NFR-003**: Pre-commit hook does not interfere with existing hooks
- **NFR-004**: Runtime repair is idempotent; re-running startup without asset drift does not reinstall dependencies.

## Success Criteria

- **SC-001**: gwt-tui in empty directory shows Initialization screen, not empty Branches
- **SC-002**: Clone Wizard offers only Normal Shallow Clone
- **SC-003**: After clone, TUI transitions to Management layer without restart
- **SC-004**: `git commit` on develop is blocked by pre-commit hook
- **SC-005**: Bare repo shows migration instructions
- **SC-006**: Removing `~/.gwt/runtime/chroma_index_runner.py` and restarting gwt recreates the runner automatically.
- **SC-007**: Removing or corrupting `~/.gwt/runtime/chroma-venv` and restarting gwt repairs the managed venv automatically.
- **SC-008**: Runtime bootstrap accepts a working Windows Store / launcher Python entrypoint when it successfully reports Python 3.9+.
- **SC-009**: When only unusable or too-old Python candidates exist, startup or clone completion continues and the warning reports the runtime problem without masquerading it as “Python not installed”.
- **SC-010**: When no executable Python 3.9+ candidate exists, startup or clone completion continues and the warning explains how to install Python and verify `python` or `py -3`.
- **SC-011**: Launching gwt-tui in a repo that has the legacy `$WORKTREE/.gwt/index/` directories causes them to be deleted automatically without user prompts.
- **SC-012**: Running `chroma_index_runner.py --action search-files --repo-hash ... --worktree-hash ...` from a fresh shell (TUI not running) succeeds even when no index exists, by auto-building the index inline.
- **SC-013**: Updating the cached `spec` section of a `gwt-spec` Issue under `~/.gwt/cache/issues/<repo-hash>/` causes the next `gwt-spec-search` query to return the new content, and non-`gwt-spec` Issues are excluded from the SPEC index.
- **SC-014**: Removing a Worktree through gwt TUI causes `~/.gwt/index/<repo-hash>/worktrees/<wt-hash>/` to be deleted before the next event loop tick.
- **SC-015**: gwt TUI startup launches the Issue index refresh as an asynchronous background job; `load_initial_data` and the first interactive frame are not blocked by `gh issue list` latency.
- **SC-016**: Two concurrent runner processes attempting to write the same index DB serialize via flock without producing `crashed-*` directories.
