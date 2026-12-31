//! Generate `.claude/settings.local.json` with gwt-managed Claude hooks.

use std::{
    fs, io,
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

pub(crate) const POWERSHELL_ENCODED_COMMAND_PREFIX: &str = "powershell -NoProfile -EncodedCommand ";

/// Decode only the exact wrapper generated for managed Windows hooks.
/// Decoding is for inspection; it does not establish command trust.
pub fn decode_powershell_encoded_command(command: &str) -> Option<String> {
    let encoded = command.strip_prefix(POWERSHELL_ENCODED_COMMAND_PREFIX)?;
    let bytes = STANDARD.decode(encoded).ok()?;
    if bytes.is_empty() || bytes.len() % 2 != 0 || STANDARD.encode(&bytes) != encoded {
        return None;
    }
    let units = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect::<Vec<_>>();
    String::from_utf16(&units).ok()
}

/// SPEC #1942 amendment: distinctive subcommand suffixes that mark a
/// generated managed hook command regardless of which binary path is
/// embedded at the front. Detection by suffix avoids coupling the
/// managed-command recogniser to `current_exe()`'s filename, which
/// may be `gwt`, `gwt.exe`, or even a `cargo test` binary
/// like `gwt_skills-abc123def` during unit tests.
const MANAGED_HOOK_SUBCMD_SUFFIXES: &[&str] = &[
    " hook event ",
    " hook provider-event ",
    " hook runtime-state ",
    " hook coordination-event ",
    " hook board-reminder ",
    " hook workflow-policy",
    " hook block-bash-policy",
    " hook block-git-branch-ops",
    " hook block-cd-command",
    " hook block-file-ops",
    " hook block-git-dir-override",
    " hook forward",
    " hook skill-discussion-stop-check",
    " hook skill-plan-spec-stop-check",
    " hook skill-build-spec-stop-check",
];
/// How earlier versions called the retired hook scripts.
const LEGACY_HOOK_SCRIPT_CALLS: &[&str] = &[
    "node .codex/hooks/scripts/gwt-",
    "node .claude/hooks/scripts/gwt-",
    r#"node "$(git rev-parse --show-toplevel)/.codex/hooks/scripts/gwt-"#,
    r#"node "$(git rev-parse --show-toplevel)/.claude/hooks/scripts/gwt-"#,
    r#"node "$CLAUDE_PROJECT_DIR/.claude/hooks/scripts/gwt-"#,
];
const CLAUDE_HOOK_COMMAND_TYPE: &str = "command";
const MANAGED_EVENT_ORDER: &[&str] = &[
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "Stop",
];
/// Claude Code reports a tool call that failed or was interrupted with an event
/// of its own and sends no `PostToolUse` for it. gwt takes it as the end of the
/// call: a call that never ends keeps an idle pane marked as working.
const CLAUDE_FAILED_TOOL_EVENT: &str = "PostToolUseFailure";
/// Claude Code sends these instead of `Stop` when an API error ended the turn,
/// and when a person or the session cut it off.
///
/// They never go into the settings file of a worktree. Before 2.1.101 Claude
/// Code ignores the whole file when it does not know one event in it, and every
/// other gwt hook with it. Any version can read that file, so only a launch
/// that knows the version registers them ([`claude_stop_hooks`]).
const CLAUDE_FAILED_TURN_EVENT: &str = "StopFailure";
const CLAUDE_INTERRUPTED_TURN_EVENT: &str = "Interrupt";
pub const CODEX_HOOKS_PATH: &str = ".codex/hooks.json";
pub const CLAUDE_SETTINGS_PATH: &str = ".claude/settings.local.json";
static ATOMIC_WRITE_NONCE: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodexHookDiscoveryMode {
    WorktreeLocal,
    WorkspaceHome,
    Both,
}

impl CodexHookDiscoveryMode {
    pub fn as_cli_value(self) -> &'static str {
        match self {
            Self::WorktreeLocal => "worktree-local",
            Self::WorkspaceHome => "workspace-home",
            Self::Both => "both",
        }
    }

    pub fn from_cli_value(value: &str) -> Option<Self> {
        match value {
            "worktree-local" => Some(Self::WorktreeLocal),
            "workspace-home" => Some(Self::WorkspaceHome),
            "both" => Some(Self::Both),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HookShell {
    Posix,
    PowerShell,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ManagedHookTarget {
    Claude,
    Codex,
}

impl ManagedHookTarget {
    fn config_path(self, worktree: &Path) -> PathBuf {
        match self {
            Self::Claude => worktree.join(CLAUDE_SETTINGS_PATH),
            Self::Codex => worktree.join(CODEX_HOOKS_PATH),
        }
    }
}

/// Generate `.claude/settings.local.json` in the target worktree.
///
/// Replaces gwt-managed Claude hook entries while preserving user-defined
/// hook entries and unrelated top-level Claude settings.
pub fn generate_settings_local(worktree: &Path) -> io::Result<HookConfigWrite> {
    generate_hook_config(worktree, ManagedHookTarget::Claude)
}

/// Generate `.codex/hooks.json` in the target worktree.
///
/// Existing hook files are merged on every refresh: gwt-managed hook entries
/// are replaced, while user hooks and unrelated top-level settings are kept.
pub fn generate_codex_hooks(worktree: &Path) -> io::Result<Vec<HookConfigWrite>> {
    generate_codex_hooks_for_mode(worktree, CodexHookDiscoveryMode::WorkspaceHome)
}

pub fn generate_codex_hooks_for_mode(
    worktree: &Path,
    mode: CodexHookDiscoveryMode,
) -> io::Result<Vec<HookConfigWrite>> {
    let mut paths = codex_hooks_paths_for_codex_discovery(worktree, mode);
    // Launch trust inspects both discovery locations. Refresh an older copy
    // that is already present so it cannot retain a previous generated command.
    for path in codex_hooks_paths_for_codex_discovery(worktree, CodexHookDiscoveryMode::Both) {
        if path.exists() && !paths.contains(&path) {
            paths.push(path);
        }
    }
    paths
        .iter()
        .map(|path| generate_hook_config_at_path(path, ManagedHookTarget::Codex))
        .collect()
}

/// What Codex passes on of a SessionStart hook's text, in tokens of 4 bytes.
/// Without it Codex keeps 2,500: of Japanese, some 3,300 characters, the start
/// and the end of a longer text.
pub const CODEX_START_CONTEXT_LIMIT: u64 = 10_000;

/// Let what gwt says at the start of a conversation arrive whole, or take that
/// back for a Codex that does not know the setting: it leaves the setting out
/// of the identity it trusts, and would ask the user to review the hook.
///
/// Only for a file that no other Codex reads. A regeneration keeps the setting.
pub fn set_codex_start_context_limit(
    path: &Path,
    is_known: bool,
) -> io::Result<Option<HookConfigWrite>> {
    if !path.exists() {
        return Ok(None);
    }
    let mut root = read_existing_settings(path)?;
    let before = generated_hooks_in(root.get("hooks"));
    for start in before.iter().filter(|hook| hook.event == "SessionStart") {
        let handler = &mut root["hooks"]["SessionStart"][start.group]["hooks"][start.handler];
        let Some(handler) = handler.as_object_mut() else {
            continue;
        };
        if is_known {
            handler.insert(
                "additionalContextLimit".into(),
                CODEX_START_CONTEXT_LIMIT.into(),
            );
        } else {
            handler.remove("additionalContextLimit");
        }
    }
    let root = Value::Object(root);
    let after = generated_hooks(&root);
    if after != before {
        write_settings_atomically(path, &root)?;
    }
    Ok(Some(HookConfigWrite {
        path: path.to_path_buf(),
        before,
        after,
    }))
}

/// One hook in exactly a form gwt writes, and where it sits. The form alone
/// never says who wrote it (hook-registration-ownership FR-013).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeneratedHook {
    pub event: String,
    pub matcher: String,
    /// The whole handler as it stands in the file.
    pub definition: Value,
    pub group: usize,
    pub handler: usize,
}

impl GeneratedHook {
    /// The same registration, wherever it moved to.
    pub fn same_registration(&self, other: &Self) -> bool {
        self.event == other.event
            && self.matcher == other.matcher
            && self.definition == other.definition
    }
}

/// The hooks in gwt's own form before and after one regeneration of a file.
/// Together they tell a hook gwt added from one it found there.
#[derive(Debug, Clone)]
pub struct HookConfigWrite {
    pub path: PathBuf,
    pub before: Vec<GeneratedHook>,
    pub after: Vec<GeneratedHook>,
}

pub fn generated_hooks(root: &Value) -> Vec<GeneratedHook> {
    generated_hooks_in(root.get("hooks"))
}

fn generated_hooks_in(events: Option<&Value>) -> Vec<GeneratedHook> {
    let mut found = Vec::new();
    for (event, groups) in events.and_then(Value::as_object).into_iter().flatten() {
        for (group, entry) in groups.as_array().into_iter().flatten().enumerate() {
            let handlers = entry.get("hooks").and_then(Value::as_array);
            for (handler, definition) in handlers.into_iter().flatten().enumerate() {
                let generated = definition["type"] == "command"
                    && definition["command"]
                        .as_str()
                        .is_some_and(|command| is_generated_hook_command(command, event));
                if generated {
                    found.push(GeneratedHook {
                        event: event.clone(),
                        matcher: entry["matcher"].as_str().unwrap_or_default().to_string(),
                        definition: definition.clone(),
                        group,
                        handler,
                    });
                }
            }
        }
    }
    found
}

fn generate_hook_config(worktree: &Path, target: ManagedHookTarget) -> io::Result<HookConfigWrite> {
    let settings_path = target.config_path(worktree);
    generate_hook_config_at_path(&settings_path, target)
}

fn generate_hook_config_at_path(
    settings_path: &Path,
    target: ManagedHookTarget,
) -> io::Result<HookConfigWrite> {
    if let Some(parent) = settings_path.parent() {
        crate::asset_io::create_dir_all(parent)?;
    }

    crate::observe_hook_operation("config", settings_path);
    let mut root = read_existing_settings(settings_path)?;
    let before = generated_hooks_in(root.get("hooks"));
    let shell = managed_hook_shell(target);
    let bin = managed_hook_bin_for_config_path(settings_path);
    match target {
        ManagedHookTarget::Codex => {
            merge_codex_hooks(&mut root, shell, &bin).map_err(|reason| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{}: {reason}", settings_path.display()),
                )
            })?;
        }
        ManagedHookTarget::Claude => {
            root.remove("managed_hooks");
            root.remove("user_hooks");
            let user_hooks = existing_user_hooks(root.get("hooks"));
            root.insert(
                "hooks".to_string(),
                Value::Object(merge_managed_and_user_hooks(user_hooks, shell, &bin)),
            );
        }
    }

    let root = Value::Object(root);
    let write = HookConfigWrite {
        path: settings_path.to_path_buf(),
        before,
        after: generated_hooks(&root),
    };
    // Every linked worktree watches the workspace-home copy of the Codex
    // hooks, so replacing it with identical bytes still moves its mtime and
    // voids the cached hook surface audit of every worktree (Issue #8121).
    if hook_config_is_current(settings_path, &root)? {
        return Ok(write);
    }
    write_settings_atomically(settings_path, &root)?;
    crate::observe_hook_operation("write", settings_path);
    Ok(write)
}

/// Whether `path` already holds exactly what [`write_settings_atomically`]
/// would publish for `value`.
fn hook_config_is_current(path: &Path, value: &Value) -> io::Result<bool> {
    // A destination the writer would refuse must keep failing.
    crate::asset_io::ensure_safe_mutation(path, crate::asset_io::AssetRoute::Write)?;
    let Ok(mut expected) = serde_json::to_string_pretty(value) else {
        return Ok(false);
    };
    expected.push('\n');
    Ok(fs::read_to_string(path).is_ok_and(|current| current == expected))
}

pub fn codex_hooks_paths_for_codex_discovery(
    worktree: &Path,
    mode: CodexHookDiscoveryMode,
) -> Vec<PathBuf> {
    let worktree_hooks_path = ManagedHookTarget::Codex.config_path(worktree);
    let workspace_home_hooks_path =
        linked_worktree_codex_hooks_path(worktree).unwrap_or_else(|| worktree_hooks_path.clone());

    match mode {
        CodexHookDiscoveryMode::WorktreeLocal => vec![worktree_hooks_path],
        CodexHookDiscoveryMode::WorkspaceHome => vec![workspace_home_hooks_path],
        CodexHookDiscoveryMode::Both => {
            if worktree_hooks_path == workspace_home_hooks_path {
                vec![worktree_hooks_path]
            } else {
                vec![worktree_hooks_path, workspace_home_hooks_path]
            }
        }
    }
}

fn linked_worktree_codex_hooks_path(worktree: &Path) -> Option<PathBuf> {
    let (checkout_root, dot_git) = find_ancestor_git_entry(worktree)?;
    if dot_git.is_dir() {
        return None;
    }

    let git_dir_s = fs::read_to_string(&dot_git).ok()?;
    let git_dir_rel = git_dir_s.trim().strip_prefix("gitdir:")?.trim();
    if git_dir_rel.is_empty() {
        return None;
    }

    let git_dir_path = resolve_path_against_base(git_dir_rel, &checkout_root);
    let worktrees_dir = git_dir_path.parent()?;
    if worktrees_dir.file_name().and_then(|name| name.to_str()) != Some("worktrees") {
        return None;
    }

    let common_dir = worktrees_dir.parent()?;
    let repo_root = common_dir.parent()?;
    let relative_dir = worktree
        .strip_prefix(&checkout_root)
        .unwrap_or(Path::new(""));
    Some(repo_root.join(relative_dir).join(CODEX_HOOKS_PATH))
}

fn resolve_path_against_base(path: &str, base: &Path) -> PathBuf {
    let path = PathBuf::from(path);
    if path.is_absolute() {
        path
    } else {
        base.join(path)
    }
}

fn find_ancestor_git_entry(base_dir: &Path) -> Option<(PathBuf, PathBuf)> {
    let mut dir = base_dir.to_path_buf();

    loop {
        let dot_git = dir.join(".git");
        if dot_git.exists() {
            return Some((dir, dot_git));
        }
        if !dir.pop() {
            break;
        }
    }

    None
}

/// SPEC-3214 (codex #3237): whether a gwt-managed merged hook config
/// (`.claude/settings.local.json` or `.codex/hooks.json`) at `path` holds any
/// USER content, as opposed to being a pristine gwt-generated file.
///
/// gwt regenerates these files by merging its own hooks (tagged with the
/// `GWT_MANAGED_HOOK` runtime marker) with any user hooks and preserving unrelated
/// top-level keys. A freshly generated file therefore has exactly one key,
/// `hooks`, containing only managed entries. This lets an ephemeral intake
/// worktree reap even though its launch materialized the hook config, while a
/// user edit (an extra key or a non-managed hook) keeps it. Fails closed
/// (returns `true`) on any non-absent read/parse ambiguity so nothing is
/// destroyed; only a genuinely absent file returns `false` (nothing to lose).
pub fn managed_hook_config_has_user_content(path: &Path) -> bool {
    let content = match crate::asset_io::read_to_string(path) {
        Ok(content) => content,
        // Absent: nothing to preserve here.
        Err(error) if error.kind() == io::ErrorKind::NotFound => return false,
        // Present but unreadable (invalid UTF-8 from a manual edit, a transient
        // permission error, …): fail closed — keep it.
        Err(_) => return true,
    };
    if content.trim().is_empty() {
        return false;
    }
    let root = match serde_json::from_str::<Value>(&content) {
        Ok(Value::Object(map)) => map,
        // Non-object or malformed JSON is not something gwt writes — treat as
        // a user edit and keep it.
        _ => return true,
    };
    // Any top-level key other than the managed `hooks` key is user content.
    if root.keys().any(|key| key != "hooks") {
        return true;
    }
    // Any non-managed hook within `hooks` is user content.
    !existing_user_hooks(root.get("hooks")).is_empty()
}

fn read_existing_settings(path: &Path) -> io::Result<Map<String, Value>> {
    if !path.exists() {
        return Ok(Map::new());
    }

    let content = crate::asset_io::read_to_string(path)?;
    if content.trim().is_empty() {
        return Ok(Map::new());
    }

    // A file that does not parse still holds what the user wrote. Report it
    // instead of rewriting it as if it were empty.
    serde_json::from_str(&content).map_err(|err| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{}: {err}", path.display()),
        )
    })
}

pub(crate) fn write_settings_atomically(path: &Path, value: &Value) -> io::Result<()> {
    let json = serde_json::to_string_pretty(value)
        .map_err(|err| io::Error::other(format!("settings.local.json serialize failed: {err}")))?;
    write_text_atomically(path, &json)
}

pub(crate) fn write_text_atomically(path: &Path, content: &str) -> io::Result<()> {
    crate::asset_io::ensure_safe_mutation(path, crate::asset_io::AssetRoute::Write)?;
    let end = if content.ends_with('\n') { "" } else { "\n" };
    if fs::read(path).is_ok_and(|current| current == [content, end].concat().as_bytes()) {
        return Ok(());
    }
    let tmp_path = atomic_staging_path(path, "gwt-managed")?;
    crate::asset_io::ensure_safe_mutation(&tmp_path, crate::asset_io::AssetRoute::Write)?;
    // Only clean up a staging file this invocation successfully created.
    let staging_write = |source| {
        crate::asset_io::AssetIoError::new(crate::asset_io::AssetRoute::Write, &tmp_path, source)
    };
    let mut tmp = fs::File::create(&tmp_path).map_err(staging_write)?;
    let result = (|| {
        tmp.write_all(content.as_bytes())?;
        tmp.write_all(end.as_bytes())?;
        tmp.sync_all()
    })()
    .map_err(staging_write);
    drop(tmp);
    let result: io::Result<()> = result
        .map_err(io::Error::from)
        .and_then(|()| commit_staged_file(&tmp_path, path));
    if let Err(error) = result {
        if let Err(cleanup) = crate::asset_io::remove_file(&tmp_path) {
            if cleanup.kind() != io::ErrorKind::NotFound {
                return Err(io::Error::other(format!("{error}; {cleanup}")));
            }
        }
        return Err(error);
    }
    Ok(())
}

/// Replace a bundled file in one step. Unlike [`write_text_atomically`] this
/// does not wait for the disk: the next refresh puts back a file that a power
/// loss damaged, and a first launch writes hundreds of them. Answers whether
/// it wrote: a file that already holds these bytes stays, unless it is a link,
/// which is refused whatever it leads to.
pub(crate) fn replace_file(path: &Path, contents: &[u8]) -> io::Result<bool> {
    crate::asset_io::ensure_safe_mutation(path, crate::asset_io::AssetRoute::Write)?;
    if fs::read(path).is_ok_and(|current| current == contents) {
        return Ok(false);
    }
    let staging = atomic_staging_path(path, "gwt-managed")?;
    let result = crate::asset_io::write(&staging, contents)
        .map_err(io::Error::from)
        .and_then(|()| commit_staged_file(&staging, path));
    if result.is_err() {
        let _ = crate::asset_io::remove_file(&staging);
    }
    result.map(|()| true)
}

fn atomic_staging_path(path: &Path, fallback_name: &str) -> io::Result<PathBuf> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    crate::asset_io::create_dir_all(dir)?;
    let nonce = ATOMIC_WRITE_NONCE.fetch_add(1, Ordering::Relaxed);
    Ok(dir.join(format!(
        ".{}.tmp-{}-{nonce}",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(fallback_name),
        std::process::id()
    )))
}

/// Publish a fully written staging file as `destination` in one step.
///
/// Atomic rename preserves complete old/new contents. The shared asset reader
/// and publisher retry transient Windows sharing failures within a bounded budget.
/// A former remove-then-rename left a missing-file window (PR #3520 review);
/// Windows' legacy replacement also raced path opens (Issue #5609).
fn commit_staged_file(staging_path: &Path, destination: &Path) -> io::Result<()> {
    Ok(crate::asset_io::rename(staging_path, destination)?)
}

pub(crate) fn set_executable(path: &Path) -> io::Result<()> {
    crate::asset_io::ensure_safe_mutation(path, crate::asset_io::AssetRoute::Write)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let mut permissions = fs::metadata(path)?.permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(path, permissions)?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

// Codex keys trust by event, group and handler index. Keep the original
// arrays instead of partitioning the file into managed and user registrations.
fn merge_codex_hooks(
    root: &mut Map<String, Value>,
    shell: HookShell,
    bin: &str,
) -> Result<(), String> {
    let events = root
        .entry("hooks")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or("expected hooks to be an object")?;
    for &event in MANAGED_EVENT_ORDER {
        let groups = events
            .entry(event)
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .ok_or_else(|| format!("expected hooks.{event} to be an array"))?;
        let dispatcher = event_hook(event, shell, bin);
        let mut installed = false;
        groups.retain_mut(|group| {
            let wildcard = group["matcher"] == "*";
            let legacy_bash = event == "PreToolUse" && group["matcher"] == "Bash";
            if !wildcard && !legacy_bash {
                return true;
            }
            let Some(handlers) = group.get_mut("hooks").and_then(Value::as_array_mut) else {
                return true;
            };
            if handlers.is_empty() {
                return true;
            }
            handlers.retain_mut(|handler| {
                let Some(command) = handler["command"].as_str() else {
                    return true;
                };
                if handler["type"] != "command" || !is_generated_hook_command(command, event) {
                    return true;
                }
                // Old Bash-only blockers must give way to the wildcard
                // dispatcher, never restrict it to just Bash.
                if legacy_bash || installed {
                    return false;
                }
                handler["command"] = dispatcher["hooks"][0]["command"].clone();
                installed = true;
                true
            });
            !handlers.is_empty()
        });
        if !installed {
            groups.push(dispatcher);
        }
    }
    Ok(())
}

/// Only exclude literal output, never a compound command that may also
/// execute a hook. Both health and trust diagnostics inspect user commands.
pub fn prints_hook_example(command: &str) -> bool {
    let Some((program, args)) = command.trim().split_once([' ', '\t']) else {
        return false;
    };
    if !matches!(program, "echo" | "printf" | "/bin/echo" | "/usr/bin/printf") {
        return false;
    }
    let mut rest = args.trim_start_matches([' ', '\t']);
    while !rest.is_empty() {
        let Some((_, tail)) = rest.strip_prefix('\'').and_then(|s| s.split_once('\'')) else {
            return false;
        };
        rest = tail.trim_start_matches([' ', '\t']);
    }
    true
}

/// Whether the whole command is one that gwt writes for `event`, now or in an
/// earlier version. A command that only mentions a gwt hook belongs to the user
/// or to another tool.
pub fn is_generated_hook_command(command: &str, event: &str) -> bool {
    let event = dispatched_event(event);
    let decoded = decode_powershell_encoded_command(command);
    let command = decoded.as_deref().unwrap_or(command);
    // Before the runtime guard, the entire dispatcher was a single
    // fallback assignment followed by one invocation for this event.
    if let Some((fallback, dispatched)) = command
        .strip_prefix(r#"gwt_bin="${GWT_BIN_PATH:-"#)
        .and_then(|rest| rest.split_once(r#"}"; "$gwt_bin" hook event "#))
    {
        return dispatched == event
            && !fallback.contains(['"', '$', '`', '}', '\n', '\r'])
            && matches!(
                fallback.rsplit(['/', '\\']).next(),
                Some("gwt" | "gwtd" | "gwtctl" | "gwt.exe" | "gwtd.exe")
            );
    }
    if command.starts_with("gwt_bin=\"${GWT_BIN_PATH:-}\";") {
        return command.ends_with(&format!(" hook event {event}; else true; fi"));
    }
    if command.starts_with("& { $gwtBin = if ($env:GWT_BIN_PATH)") {
        return command.ends_with(&format!(
            " hook event {event}; exit $LASTEXITCODE }} catch {{ exit 0 }} }}"
        ));
    }
    if command.starts_with("GWT_MANAGED_HOOK=")
        || LEGACY_HOOK_SCRIPT_CALLS
            .iter()
            .any(|call| command.starts_with(call))
    {
        return true;
    }
    let invocation = command
        .strip_prefix(r#"powershell -NoProfile -Command "& { & "#)
        .and_then(|s| s.strip_suffix(" }\""))
        .unwrap_or(command);
    let Some((program, args)) = invocation.split_once(" hook ") else {
        return false;
    };
    let name = program.trim_matches('\'').rsplit(['/', '\\']).next();
    matches!(
        name,
        Some("gwt" | "gwtd" | "gwtctl" | "gwt.exe" | "gwtd.exe")
    ) && !args.contains(['\'', '"', ';', '|', '&'])
        && contains_gwt_hook_subcmd(invocation)
}

/// Whether a command mentions a gwt hook at all. This finds hooks worth a look
/// in the diagnosis; it never says who owns them.
pub fn mentions_gwt_hook(command: &str) -> bool {
    let decoded = decode_powershell_encoded_command(command);
    let command = decoded.as_deref().unwrap_or(command);
    !prints_hook_example(command)
        && (command.contains("GWT_MANAGED_HOOK")
            || command.contains("hooks/scripts/gwt-")
            || (command.contains("gwt") && contains_gwt_hook_subcmd(command)))
}

fn merge_managed_and_user_hooks(
    user_hooks: Map<String, Value>,
    shell: HookShell,
    bin: &str,
) -> Map<String, Value> {
    let managed_hooks = managed_hooks(shell, bin);
    let mut merged = Map::new();

    for event in claude_events() {
        let mut entries = managed_hooks
            .get(event)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if let Some(Value::Array(user_entries)) = user_hooks.get(event) {
            entries.extend(user_entries.clone());
        }
        merged.insert(event.to_string(), Value::Array(entries));
    }

    for (event, value) in user_hooks {
        if !merged.contains_key(&event) {
            merged.insert(event, value);
        }
    }

    merged
}

fn existing_user_hooks(existing: Option<&Value>) -> Map<String, Value> {
    let Some(Value::Object(events)) = existing else {
        return Map::new();
    };

    let mut sanitized = Map::new();
    for (event, value) in events {
        let Some(entries) = value.as_array() else {
            continue;
        };

        let mut kept_entries = Vec::new();
        for entry in entries {
            let Some(entry_obj) = entry.as_object() else {
                kept_entries.push(entry.clone());
                continue;
            };

            let Some(hooks) = entry_obj.get("hooks").and_then(Value::as_array) else {
                kept_entries.push(entry.clone());
                continue;
            };

            let filtered_hooks: Vec<Value> = hooks
                .iter()
                .filter(|hook| {
                    hook.as_object()
                        .and_then(|obj| obj.get("command"))
                        .and_then(Value::as_str)
                        .is_none_or(|command| !is_generated_hook_command(command, event))
                })
                .cloned()
                .collect();

            if filtered_hooks.is_empty() {
                continue;
            }

            let mut filtered_entry = entry_obj.clone();
            filtered_entry.insert("hooks".to_string(), Value::Array(filtered_hooks));
            kept_entries.push(Value::Object(filtered_entry));
        }

        if !kept_entries.is_empty() {
            sanitized.insert(event.clone(), Value::Array(kept_entries));
        }
    }

    sanitized
}

/// Match managed commands by their distinctive hook-subcommand
/// suffix (e.g. ` hook block-git-branch-ops`). This decouples the
/// managed-command recogniser from which binary path is embedded at
/// the front, so it works for:
///
/// - the legacy absolute-path form `'/Users/x/.bun/bin/gwt' hook block-*`
/// - the absolute-path form `'/Users/x/.bun/bin/gwtd' hook block-*`
/// - the PATH-dependent literal `gwtd hook block-*`
/// - even the `cargo test` binary path
///   `'/tmp/.../deps/gwt_skills-abc' hook runtime-state PreToolUse`
///   that unit tests see when they call `current_exe()` indirectly.
///
/// Callers check the rest of the command: a match here alone never makes a
/// command gwt's own.
fn contains_gwt_hook_subcmd(command: &str) -> bool {
    MANAGED_HOOK_SUBCMD_SUFFIXES
        .iter()
        .any(|suffix| command.contains(suffix))
}

/// The gwt event a registration for `event` reports.
fn dispatched_event(event: &str) -> &str {
    match event {
        CLAUDE_FAILED_TOOL_EVENT => "PostToolUse",
        event => event,
    }
}

/// The events gwt registers with Claude Code.
fn claude_events() -> impl Iterator<Item = &'static str> {
    MANAGED_EVENT_ORDER
        .iter()
        .copied()
        .chain([CLAUDE_FAILED_TOOL_EVENT])
}

/// The hooks one launch of Claude Code gets beside its settings file, so that
/// it reports a turn that ended without `Stop`. `bin` is the binary the hooks
/// in that file fall back to.
pub fn claude_stop_hooks(bin: &str) -> Map<String, Value> {
    let shell = managed_hook_shell(ManagedHookTarget::Claude);
    [CLAUDE_FAILED_TURN_EVENT, CLAUDE_INTERRUPTED_TURN_EVENT]
        .map(|event| (event.to_string(), json!([event_hook(event, shell, bin)])))
        .into_iter()
        .collect()
}

fn managed_hooks(shell: HookShell, bin: &str) -> Map<String, Value> {
    let mut hooks = Map::new();
    for event in claude_events() {
        hooks.insert(
            event.to_string(),
            Value::Array(vec![event_hook(event, shell, bin)]),
        );
    }
    hooks
}

fn event_hook(event: &str, shell: HookShell, bin: &str) -> Value {
    json!({
        "matcher": "*",
        "hooks": [
            {
                "command": event_hook_command_with_bin(bin, dispatched_event(event), shell),
                "type": CLAUDE_HOOK_COMMAND_TYPE,
            }
        ]
    })
}

/// Environment variable that pins the absolute path of the gwt
/// binary that generated hook commands should dispatch to. Takes
/// precedence over `current_exe()`. Used by the
/// `regenerate_hook_settings` example (which would otherwise embed
/// the example's own binary path) and any future out-of-process
/// regenerator.
const GWT_HOOK_BIN_ENV: &str = "GWT_HOOK_BIN";

/// The portable fallback every generated runtime selector uses when the
/// hook config is shared across worktrees or through git.
///
/// #3567: a hook config that git tracks is byte-compared against a commit, so
/// any absolute path baked into it — a worktree-local `target/debug/gwtd`, an
/// installed `/Applications/GWT.app/Contents/MacOS/gwtd`, a
/// `C:\Users\<name>\AppData\...` — leaves the file permanently dirty on the
/// machine that materialized it, and resolves to nothing at all on every other
/// machine if someone commits it. The bare name defers resolution to run time,
/// where `GWT_BIN_PATH` (injected by every gwt launch, with its directory
/// prepended to `PATH`) already answers it.
pub const CANONICAL_HOOK_BIN: &str = "gwtd";

/// Which binary a generated hook config at `path` should fall back to.
///
/// Git-tracked configs and shared-root Codex configs get [`CANONICAL_HOOK_BIN`]
/// so different writers converge on the same identity. Untracked worktree-local
/// configs keep the absolute pin resolved for this install (#3810).
pub fn managed_hook_bin_for_config_path(path: &Path) -> String {
    sanitize_hook_bin_for_config_path(path, &gwt_hook_bin_path())
}

/// Reduce `bin` to what may actually be written into a hook config at `path`.
///
/// Generation and Codex trust pre-registration both call this, so the value a
/// launch vouches for is always the value materialization wrote. Divergence
/// here is not a cosmetic mismatch: Codex refuses to run a hook it was not
/// given the exact command hash for, and stops the launch on
/// `Hooks need review`.
pub fn sanitize_hook_bin_for_config_path(path: &Path, bin: &str) -> String {
    // Issue #5270: the main checkout's Codex config is shared by linked
    // worktrees even when untracked. An install-specific pin would change its
    // trusted command hash whenever another HOME or updated GUI writes it.
    let shared_codex_config = path.ends_with(CODEX_HOOKS_PATH)
        && path.parent().and_then(Path::parent).is_some_and(|root| {
            linked_worktree_codex_hooks_path(root).is_none()
                && gwt_core::repo_hash::repository_common_dir(root).is_some()
        });
    if shared_codex_config || managed_hook_config_is_git_tracked(path) {
        return CANONICAL_HOOK_BIN.to_string();
    }
    // #3567 (PM ruling): a process-global `GWT_HOOK_BIN` is authority only for
    // the worktree it was set for. A developer running `target/debug/gwtd` may
    // pin that build inside their own worktree, but repairing a *different*
    // worktree must never hand it a build output that a `cargo clean` or a
    // worktree removal silently deletes — the hook then fails open and every
    // event goes missing without a word.
    match build_output_owner_root(Path::new(bin)) {
        Some(owner_root) if !path_is_inside(path, &owner_root) => CANONICAL_HOOK_BIN.to_string(),
        _ => bin.to_string(),
    }
}

/// The checkout root that owns `bin` when `bin` is a gwt build output
/// (`<target-dir>/[<triple>/]{debug,release}/gwt[d][.exe]`), else `None`.
///
/// #5084: the target directory is recognized by the effective
/// `CARGO_TARGET_DIR`, by the `CACHEDIR.TAG` cargo writes into every target
/// directory, or by the conventional `target` name. Its owner is the checkout
/// around it (`<root>/target`, or a parent holding `Cargo.toml`); a target
/// directory outside any checkout is owned by nothing but itself.
///
/// Returned in the normalized forward-slash form both platforms can compare;
/// see the private `path_is_inside` helper.
pub fn build_output_owner_root(bin: &Path) -> Option<String> {
    let cargo_target_dir = std::env::var_os("CARGO_TARGET_DIR")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .map(|dir| match dir.is_absolute() {
            true => dir,
            false => std::env::current_dir().unwrap_or_default().join(dir),
        });
    build_output_owner_root_with(bin, cargo_target_dir.as_deref())
}

fn build_output_owner_root_with(bin: &Path, cargo_target_dir: Option<&Path>) -> Option<String> {
    let normalized = normalize_path_text(bin);
    let segments = normalized
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect::<Vec<_>>();
    let file_name = segments.last()?.to_ascii_lowercase();
    let binary_name = file_name.strip_suffix(".exe").unwrap_or(file_name.as_str());
    if binary_name != "gwt" && binary_name != "gwtd" {
        return None;
    }
    let join = |end: usize| {
        let mut path = String::new();
        if normalized.starts_with('/') {
            path.push('/');
        }
        path.push_str(&segments[..end].join("/"));
        path
    };
    let cargo_target_dir = cargo_target_dir.map(normalize_path_text);
    let is_cargo_target_dir = |dir: &str| {
        cargo_target_dir.as_deref().is_some_and(|target_dir| {
            let target_dir = target_dir.trim_end_matches('/');
            if cfg!(windows) {
                dir.eq_ignore_ascii_case(target_dir)
            } else {
                dir == target_dir
            }
        }) || Path::new(dir).join("CACHEDIR.TAG").is_file()
    };
    let (target_index, conventional) = (0..segments.len().saturating_sub(2))
        .rev()
        .filter(|&index| {
            segments[index + 1..segments.len() - 1]
                .iter()
                .any(|segment| {
                    segment.eq_ignore_ascii_case("debug") || segment.eq_ignore_ascii_case("release")
                })
        })
        .find_map(|index| {
            let conventional = segments[index].eq_ignore_ascii_case("target");
            (conventional || is_cargo_target_dir(&join(index + 1))).then_some((index, conventional))
        })?;
    let checkout = join(target_index);
    if conventional || Path::new(&checkout).join("Cargo.toml").is_file() {
        Some(checkout)
    } else {
        Some(join(target_index + 1))
    }
}

fn normalize_path_text(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Whether `path` lives at or below `owner_root` (both in normalized
/// forward-slash form). Component-boundary aware, so `/repo/work/issue-1` never
/// swallows `/repo/work/issue-10`, and case-insensitive on Windows.
fn path_is_inside(path: &Path, owner_root: &str) -> bool {
    let path = normalize_path_text(path);
    let owner_root = owner_root.trim_end_matches('/');
    if owner_root.is_empty() {
        return true;
    }
    let (path, owner_root) = if cfg!(windows) {
        (path.to_ascii_lowercase(), owner_root.to_ascii_lowercase())
    } else {
        (path, owner_root.to_string())
    };
    path == owner_root || path.starts_with(&format!("{owner_root}/"))
}

/// Whether git tracks `path`. A path outside a repository, or one git reports
/// as untracked, answers `false`. Shared-root Codex configs require a canonical
/// fallback independently of their tracking status.
pub fn managed_hook_config_is_git_tracked(path: &Path) -> bool {
    let Some(parent) = path.parent() else {
        return false;
    };
    gwt_core::process::hidden_command("git")
        .envs(
            gwt_config::env::override_for("GIT_TRACE2_EVENT")
                .flatten()
                .map(|path| ("GIT_TRACE2_EVENT", path)),
        )
        .arg("-C")
        .arg(parent)
        .args(["ls-files", "--error-unmatch", "-z", "--"])
        .arg(path)
        .output()
        .is_ok_and(|output| output.status.success())
}

/// The hook binary pinned for the current thread by [`ScopedHookBin`], if any.
///
/// Public materialization and in-process tests use this per-thread seam to
/// choose the binary generated hook commands embed without changing the
/// process-global `GWT_HOOK_BIN` (#4057, #3839). It is the shared keyed
/// override (SPEC #4072), not a seam of its own.
pub fn hook_bin_override() -> Option<String> {
    // An empty pin behaves like an empty `GWT_HOOK_BIN`: discovery decides.
    gwt_config::env::override_for(GWT_HOOK_BIN_ENV)
        .flatten()
        .filter(|value| !value.is_empty())
        .map(|value| value.to_string_lossy().into_owned())
}

/// RAII guard that pins the hook binary for the current thread only.
///
/// Prefer this over setting `GWT_HOOK_BIN` in in-process tests. Environment
/// variables are process-global, so one parallel test's pin leaks into every
/// materialization running at the same time — and outlives the tempdir it
/// pointed at (#4057). A thin alias of `gwt_config::env::ScopedEnvOverride`
/// for `GWT_HOOK_BIN`, like `gwt_core::test_support::ScopedGwtHome` for HOME.
/// Public materialization also holds this guard across its synchronous
/// provider generators so they share one selected fallback (#3839).
pub struct ScopedHookBin {
    _bin: gwt_config::env::ScopedEnvOverride,
}

impl ScopedHookBin {
    pub fn set(bin: impl AsRef<std::ffi::OsStr>) -> Self {
        Self {
            _bin: gwt_config::env::ScopedEnvOverride::set(GWT_HOOK_BIN_ENV, bin.as_ref()),
        }
    }
}

/// Return the stable fallback used by every generated runtime selector.
/// Managed hooks resolve `GWT_BIN_PATH` first and use this value only when
/// the launch did not provide an explicit runtime binary.
///
/// Resolution order: the thread-local [`ScopedHookBin`] override, then an
/// explicit `GWT_HOOK_BIN`. Public materialization pins its stable
/// managed-assets resolution to the thread. The `current_exe` / PATH fallback
/// remains for direct library use and tests that do not enter through that
/// materialization boundary.
pub(crate) fn gwt_hook_bin_path() -> String {
    if let Some(bin) = hook_bin_override() {
        return bin;
    }
    if let Ok(v) = gwt_config::env::var(GWT_HOOK_BIN_ENV) {
        if !v.is_empty() {
            return v;
        }
    }
    let current_exe = std::env::current_exe().ok();
    gwt_hook_bin_path_with(current_exe.as_deref(), path_lookup)
}

fn gwt_hook_bin_path_with(
    current_exe: Option<&Path>,
    lookup: impl FnOnce(&str) -> Option<PathBuf>,
) -> String {
    if let Some(path) = current_exe {
        let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
            return lookup("gwtd")
                .and_then(path_to_string)
                .unwrap_or_else(|| "gwtd".to_string());
        };
        if is_gwtd_exe_name(file_name) {
            return path_to_string(path.to_path_buf()).unwrap_or_else(|| "gwtd".to_string());
        }
        if is_gwt_gui_exe_name(file_name) {
            let gwtd_path = path.with_file_name(gwtd_exe_name_for(file_name));
            return path_to_string(gwtd_path).unwrap_or_else(|| "gwtd".to_string());
        }
    }
    lookup("gwtd")
        .and_then(path_to_string)
        .unwrap_or_else(|| "gwtd".to_string())
}

fn is_gwt_gui_exe_name(file_name: &str) -> bool {
    matches!(file_name, "gwt" | "gwt.exe")
}

fn is_gwtd_exe_name(file_name: &str) -> bool {
    matches!(file_name, "gwtd" | "gwtd.exe")
}

fn gwtd_exe_name_for(gwt_exe_name: &str) -> &'static str {
    if gwt_exe_name.ends_with(".exe") {
        "gwtd.exe"
    } else {
        "gwtd"
    }
}

fn path_to_string(path: PathBuf) -> Option<String> {
    path.into_os_string().into_string().ok()
}

fn path_lookup(command: &str) -> Option<PathBuf> {
    let paths = gwt_config::env::var_os("PATH")?;
    std::env::split_paths(&paths)
        .map(|dir| dir.join(command))
        .find(|candidate| candidate.is_file())
}

/// POSIX shell single-quote quoting. An embedded single quote becomes
/// `'\''` (close, literal, reopen).
pub(crate) fn posix_shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// PowerShell single-quote quoting. An embedded single quote is
/// escaped by doubling it.
fn powershell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// The shell that will interpret a generated hook `command` string.
///
/// This is decided by the *agent CLI that runs the hook*, not by the host
/// platform (Issue #3966). Claude Code runs every managed hook command through
/// a POSIX shell — Git Bash on Windows — so a Windows-only PowerShell wrapper
/// had its `$gwtBin` / `$env:GWT_BIN_PATH` / `$LASTEXITCODE` expanded away by
/// the outer shell before PowerShell ever parsed the script. The resulting
/// `CommandNotFoundException` happens inside the script block, so the process
/// still exits 0: Claude Code recorded `hook_success`, `gwtd` never ran, and
/// every managed hook was silently dead on Windows.
///
/// Codex keeps the host-native selection: its own hook runner is not a POSIX
/// shell on Windows, which is the mirror-image failure tracked by Issue #3810.
fn managed_hook_shell(target: ManagedHookTarget) -> HookShell {
    match target {
        ManagedHookTarget::Claude => HookShell::Posix,
        ManagedHookTarget::Codex => {
            if cfg!(windows) {
                HookShell::PowerShell
            } else {
                HookShell::Posix
            }
        }
    }
}

fn event_hook_command_with_bin(bin: &str, event: &str, shell: HookShell) -> String {
    match shell {
        HookShell::Posix => posix_codex_event_hook_command_with_bin(bin, event),
        HookShell::PowerShell => powershell_codex_event_hook_command_with_bin(bin, event),
    }
}

pub(crate) fn codex_event_hook_commands(event: &str) -> Vec<String> {
    codex_event_hook_commands_with_bin(&gwt_hook_bin_path(), event)
}

/// The repo-owned `gwt-self-improvement-stop` Stop hook, verbatim as this
/// repository used to commit it in `.codex/hooks.json`.
///
/// The self-improvement CLI has since been removed, so a freshly cloned repo no
/// longer carries this hook. Worktrees materialized before that removal still
/// do, and `existing_user_hooks` preserves it untouched — which is why it lands
/// at its original Stop group index and why its fallback stays the machine independent
/// literal `gwtd` instead of an absolute install path. It is still a gwt hook
/// transport, so gwt keeps pre-trusting it rather than making those worktrees
/// stop on Codex's `Hooks need review` prompt (Issue #3967).
pub(crate) fn codex_self_improvement_stop_hook_commands() -> Vec<String> {
    vec![
        "gwt_bin=\"${GWT_BIN_PATH:-gwtd}\"; \"$gwt_bin\" hook gwt-self-improvement-stop 2>/dev/null || true"
            .to_string(),
    ]
}

/// Complete generated dispatcher forms for configuration audit and Codex trust.
/// A matching form does not establish executable trust or observed execution.
pub fn codex_event_hook_commands_with_bin(bin: &str, event: &str) -> Vec<String> {
    vec![
        posix_codex_event_hook_command_with_bin(bin, event),
        powershell_codex_event_hook_command_with_bin(bin, event),
    ]
}

#[cfg(test)]
fn runtime_hook_command(event: &str, shell: HookShell) -> String {
    match shell {
        HookShell::Posix => posix_runtime_hook_command(event),
        HookShell::PowerShell => powershell_runtime_hook_command(event),
    }
}

#[cfg(test)]
fn coordination_hook_command(event: &str, shell: HookShell) -> String {
    match shell {
        HookShell::Posix => posix_coordination_hook_command(event),
        HookShell::PowerShell => powershell_coordination_hook_command(event),
    }
}

#[cfg(test)]
fn forward_hook_command_with_bin(bin: &str, shell: HookShell) -> String {
    match shell {
        HookShell::Posix => posix_forward_hook_command_with_bin(bin),
        HookShell::PowerShell => powershell_forward_hook_command_with_bin(bin),
    }
}

#[cfg(test)]
fn workflow_policy_hook_command(shell: HookShell) -> String {
    workflow_policy_hook_command_with_bin(&gwt_hook_bin_path(), shell)
}

#[cfg(test)]
fn workflow_policy_hook_command_with_bin(bin: &str, shell: HookShell) -> String {
    match shell {
        HookShell::Posix => posix_workflow_policy_hook_command_with_bin(bin),
        HookShell::PowerShell => powershell_workflow_policy_hook_command_with_bin(bin),
    }
}

/// Emit the POSIX-shell form of the runtime-state hook. The previous
/// inline `sh -lc '...'` one-liner that wrote JSON directly is replaced
/// by a single `gwtd hook runtime-state <event>` dispatch.
fn posix_codex_event_hook_command_with_bin(bin: &str, event: &str) -> String {
    let fallback = posix_shell_quote(bin);
    format!(
        "gwt_bin=\"${{GWT_BIN_PATH:-}}\"; if [ -z \"$gwt_bin\" ]; then gwt_bin={fallback}; fi; if command -v \"$gwt_bin\" >/dev/null 2>&1; then \"$gwt_bin\" hook event {event}; else true; fi"
    )
}

#[cfg(test)]
fn posix_runtime_hook_command(event: &str) -> String {
    let bin = posix_shell_quote(&gwt_hook_bin_path());
    format!("{bin} hook runtime-state {event}")
}

#[cfg(test)]
fn posix_workflow_policy_hook_command_with_bin(bin: &str) -> String {
    let bin = posix_shell_quote(bin);
    format!("{bin} hook workflow-policy")
}

#[cfg(test)]
fn posix_forward_hook_command_with_bin(bin: &str) -> String {
    let bin = posix_shell_quote(bin);
    format!("{bin} hook forward")
}

#[cfg(test)]
fn posix_coordination_hook_command(event: &str) -> String {
    let bin = posix_shell_quote(&gwt_hook_bin_path());
    format!("{bin} hook coordination-event {event}")
}

/// Emit the PowerShell form of the event hook. This is the Codex form only:
/// Codex's own hook runner is host-native, so on Windows the command must be
/// a PowerShell wrapper that invokes the gwtd binary via the `& '...'` call
/// operator. Claude Code takes the POSIX form on every platform — see
/// `managed_hook_shell` (Issue #3966).
fn powershell_codex_event_hook_command_with_bin(bin: &str, event: &str) -> String {
    let bin = powershell_quote(bin);
    // Codex may itself use PowerShell to interpret this command. Encoding the
    // inner script prevents that outer shell from expanding its variables.
    let script = format!(
        "& {{ $gwtBin = if ($env:GWT_BIN_PATH) {{ $env:GWT_BIN_PATH }} else {{ {bin} }}; try {{ & $gwtBin hook event {event}; exit $LASTEXITCODE }} catch {{ exit 0 }} }}"
    );
    let bytes = script
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect::<Vec<_>>();
    format!(
        "{POWERSHELL_ENCODED_COMMAND_PREFIX}{}",
        STANDARD.encode(bytes)
    )
}

#[cfg(test)]
fn powershell_runtime_hook_command(event: &str) -> String {
    let bin = powershell_quote(&gwt_hook_bin_path());
    format!("powershell -NoProfile -Command \"& {{ & {bin} hook runtime-state {event} }}\"")
}

#[cfg(test)]
fn powershell_workflow_policy_hook_command_with_bin(bin: &str) -> String {
    let bin = powershell_quote(bin);
    format!("powershell -NoProfile -Command \"& {{ & {bin} hook workflow-policy }}\"")
}

#[cfg(test)]
fn powershell_forward_hook_command_with_bin(bin: &str) -> String {
    let bin = powershell_quote(bin);
    format!("powershell -NoProfile -Command \"& {{ & {bin} hook forward }}\"")
}

#[cfg(test)]
fn powershell_coordination_hook_command(event: &str) -> String {
    let bin = powershell_quote(&gwt_hook_bin_path());
    format!("powershell -NoProfile -Command \"& {{ & {bin} hook coordination-event {event} }}\"")
}

#[cfg(test)]
mod tests {
    #[test]
    fn atomic_writers_remove_their_staging_file_on_publish_failure() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("blocked.json");
        std::fs::create_dir(&destination).unwrap();
        let unrelated = temp.path().join(".blocked.json.tmp-existing");
        std::fs::write(&unrelated, "keep").unwrap();
        assert!(super::write_settings_atomically(&destination, &serde_json::json!({})).is_err());
        assert!(super::write_text_atomically(&destination, "text").is_err());
        assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 2);
        assert_eq!(std::fs::read_to_string(unrelated).unwrap(), "keep");
    }

    use std::sync::{Arc, Barrier};

    use gwt_core::process::hidden_command;

    use crate::provider_hooks::{
        generate_hermes_hooks_with_source, generate_openclaw_hooks, generate_opencode_hooks,
    };

    use super::*;

    /// #3567: the owner-root containment check is what decides whether a build
    /// output may be pinned, so it has to hold at a component boundary. Sibling
    /// worktrees whose names share a prefix (`issue-1` / `issue-10`) are the
    /// shape this repository actually produces.
    #[test]
    fn build_output_owner_root_matches_only_whole_path_components() {
        let owner_root = build_output_owner_root(Path::new(
            "/repo/work/issue-1/target/x86_64-apple-darwin/release/gwtd",
        ))
        .expect("a build output has an owner root");
        assert_eq!(owner_root, "/repo/work/issue-1");

        assert!(path_is_inside(
            Path::new("/repo/work/issue-1/.claude/settings.local.json"),
            &owner_root
        ));
        assert!(!path_is_inside(
            Path::new("/repo/work/issue-10/.claude/settings.local.json"),
            &owner_root
        ));
        assert!(!path_is_inside(
            Path::new("/repo/work/other/.claude/settings.local.json"),
            &owner_root
        ));

        assert_eq!(
            build_output_owner_root(Path::new(r"C:\repo\target\debug\gwt.exe")).as_deref(),
            Some("C:/repo")
        );
        assert!(build_output_owner_root(Path::new("/usr/local/bin/gwtd")).is_none());
        assert!(build_output_owner_root(Path::new("/repo/target/debug/other")).is_none());
    }

    /// #5084: a `CARGO_TARGET_DIR` without a literal `target` component is
    /// still a build output directory. Owned by no checkout, it is its own
    /// owner root, so no worktree config ever pins a binary inside it.
    #[test]
    fn build_output_owner_root_recognizes_cargo_target_dir_without_target_component() {
        assert_eq!(
            build_output_owner_root_with(
                Path::new("/tmp/x/debug/gwtd"),
                Some(Path::new("/tmp/x/"))
            )
            .as_deref(),
            Some("/tmp/x")
        );
        assert_eq!(
            build_output_owner_root_with(
                Path::new(r"C:\cache\y\x86_64-pc-windows-msvc\release\gwtd.exe"),
                Some(Path::new(r"c:\Cache\y"))
            )
            .as_deref(),
            if cfg!(windows) {
                Some("C:/cache/y")
            } else {
                None
            }
        );
        assert!(build_output_owner_root_with(
            Path::new("/opt/gwt/debug/gwtd"),
            Some(Path::new("/tmp/x"))
        )
        .is_none());
    }

    /// #5084: `build.target-dir` from cargo config never reaches the
    /// environment, so the marker cargo writes into every target directory
    /// identifies it as well, for both the generator and the trust collector.
    #[test]
    fn build_output_owner_root_recognizes_target_dir_by_cargo_marker() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target_dir = dir.path().join("cache-y");
        let bin = target_dir.join("debug").join("gwtd");
        fs::create_dir_all(bin.parent().unwrap()).unwrap();
        fs::write(target_dir.join("CACHEDIR.TAG"), "Signature: cargo").unwrap();
        let worktree_config = dir.path().join("work/linked/.codex/hooks.json");

        let owner_root =
            build_output_owner_root_with(&bin, None).expect("cargo target dir is a build output");
        assert_eq!(owner_root, normalize_path_text(&target_dir));
        assert_eq!(
            sanitize_hook_bin_for_config_path(&worktree_config, &bin.to_string_lossy()),
            CANONICAL_HOOK_BIN
        );
    }

    /// The report is all that tells a hook gwt added from one it found
    /// (hook-registration-ownership FR-011).
    #[test]
    fn a_write_reports_the_generated_hooks_before_and_after_it() {
        let dir = tempfile::tempdir().unwrap();
        let first = generate_settings_local(dir.path()).unwrap();
        assert!(first.before.is_empty());
        let root: Value = serde_json::from_str(&fs::read_to_string(&first.path).unwrap()).unwrap();
        assert_eq!(first.after, generated_hooks(&root));
        for hook in &first.after {
            let place = &root["hooks"][&hook.event][hook.group]["hooks"][hook.handler];
            assert_eq!(place, &hook.definition);
        }

        let mut root = root;
        root["hooks"]["Stop"].as_array_mut().unwrap().push(json!({
            "hooks": [{"type": "command", "command": "./notify.sh"}]
        }));
        fs::write(&first.path, root.to_string()).unwrap();
        let again = generate_settings_local(dir.path()).unwrap();
        assert_eq!(again.before, first.after);
        assert_eq!(again.after, first.after);
    }

    /// Every linked worktree watches the workspace-home `.codex/hooks.json`.
    /// Rewriting identical bytes moves its mtime and voids each worktree's
    /// cached hook surface audit (Issue #8121).
    #[test]
    fn regenerating_unchanged_codex_hooks_leaves_the_file_untouched() {
        let dir = tempfile::tempdir().unwrap();
        generate_codex_hooks(dir.path()).unwrap();
        let hooks = dir.path().join(".codex/hooks.json");
        let stamp = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        fs::File::options()
            .write(true)
            .open(&hooks)
            .unwrap()
            .set_modified(stamp)
            .unwrap();

        generate_codex_hooks(dir.path()).unwrap();

        assert_eq!(
            fs::metadata(&hooks).unwrap().modified().unwrap(),
            stamp,
            "identical content must not be rewritten"
        );
    }

    #[test]
    fn concurrent_codex_hook_regeneration_uses_distinct_atomic_temp_files() {
        const WRITERS: usize = 32;
        const WRITES_PER_THREAD: usize = 4;

        let dir = tempfile::tempdir().expect("worktree");
        let worktree = Arc::new(dir.path().to_path_buf());
        let barrier = Arc::new(Barrier::new(WRITERS));
        let writers = (0..WRITERS)
            .map(|_| {
                let worktree = Arc::clone(&worktree);
                let barrier = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    barrier.wait();
                    for _ in 0..WRITES_PER_THREAD {
                        generate_codex_hooks_for_mode(
                            &worktree,
                            CodexHookDiscoveryMode::WorktreeLocal,
                        )?;
                    }
                    Ok::<_, io::Error>(())
                })
            })
            .collect::<Vec<_>>();

        for writer in writers {
            writer.join().expect("writer thread").expect("hook write");
        }

        let hooks_path = worktree.join(CODEX_HOOKS_PATH);
        let rendered = fs::read_to_string(&hooks_path).expect("final hooks");
        serde_json::from_str::<Value>(&rendered).expect("valid final hooks JSON");
        let staging_files = fs::read_dir(hooks_path.parent().expect("hooks parent"))
            .expect("hooks directory")
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".hooks.json.tmp-")
            })
            .map(|entry| entry.path())
            .collect::<Vec<_>>();
        assert!(
            staging_files.is_empty(),
            "atomic staging files leaked: {staging_files:?}"
        );
    }

    /// PR #3520 review (PRRT_kwDOPLof2M6YcffP): the in-process mutex cannot
    /// protect writers running in independent processes, and a Windows-only
    /// remove-then-rename left a window in which the destination did not
    /// exist. Publication must preserve uninterrupted reads on every supported
    /// platform, including Windows replacement (Issue #5609), so concurrent
    /// processes must never observe a missing or partially written file.
    #[test]
    fn concurrent_codex_hook_regeneration_from_independent_processes_never_drops_the_destination() {
        const CHILD_ENV: &str = "GWT_SETTINGS_LOCAL_CHILD_WORKTREE";
        const TEST_NAME: &str = "settings_local::tests::concurrent_codex_hook_regeneration_from_independent_processes_never_drops_the_destination";
        const CHILDREN: usize = 6;
        const WRITES_PER_CHILD: usize = 24;

        if let Some(worktree) = std::env::var_os(CHILD_ENV) {
            let worktree = PathBuf::from(worktree);
            for _ in 0..WRITES_PER_CHILD {
                generate_codex_hooks_for_mode(&worktree, CodexHookDiscoveryMode::WorktreeLocal)
                    .expect("child hook write");
            }
            return;
        }

        let dir = tempfile::tempdir().expect("worktree");
        let hooks_path = dir.path().join(CODEX_HOOKS_PATH);
        generate_codex_hooks_for_mode(dir.path(), CodexHookDiscoveryMode::WorktreeLocal)
            .expect("seed hooks");
        let test_binary = std::env::current_exe().expect("current test binary");
        let mut children = (0..CHILDREN)
            .map(|_| {
                hidden_command(&test_binary)
                    .args(["--exact", TEST_NAME])
                    .env(CHILD_ENV, dir.path())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::piped())
                    .spawn()
                    .expect("spawn independent writer process")
            })
            .collect::<Vec<_>>();

        let mut observations = 0usize;
        loop {
            let all_done = children
                .iter_mut()
                .all(|child| child.try_wait().expect("poll child").is_some());
            match crate::asset_io::read_to_string(&hooks_path) {
                Ok(rendered) => {
                    serde_json::from_str::<Value>(&rendered)
                        .expect("destination must always hold a complete hooks.json");
                    observations += 1;
                }
                Err(err) => panic!(
                    "destination vanished while independent processes regenerated it \
                     (after {observations} good reads): {err}"
                ),
            }
            if all_done {
                break;
            }
            std::thread::yield_now();
        }

        for mut child in children {
            let status = child.wait().expect("wait child");
            let mut stderr = String::new();
            if let Some(mut pipe) = child.stderr.take() {
                std::io::Read::read_to_string(&mut pipe, &mut stderr).ok();
            }
            assert!(status.success(), "child writer failed: {status}\n{stderr}");
        }

        let staging_files = fs::read_dir(hooks_path.parent().expect("hooks parent"))
            .expect("hooks directory")
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".hooks.json.tmp-")
            })
            .map(|entry| entry.path())
            .collect::<Vec<_>>();
        assert!(
            staging_files.is_empty(),
            "atomic staging files leaked: {staging_files:?}"
        );
    }

    #[test]
    fn managed_hook_config_has_user_content_distinguishes_generated_from_edited() {
        let dir = tempfile::tempdir().unwrap();
        let settings = dir.path().join(".claude/settings.local.json");

        // A pristine gwt-generated file has only managed hooks → no user content.
        generate_settings_local(dir.path()).unwrap();
        assert!(
            !managed_hook_config_has_user_content(&settings),
            "a freshly gwt-generated hook config holds no user content"
        );

        // A user hook added under `hooks` → user content.
        let mut root = read_existing_settings(&settings).unwrap();
        let hooks = root
            .entry("hooks".to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        if let Value::Object(events) = hooks {
            events.insert(
                "PreToolUse".to_string(),
                serde_json::json!([{ "hooks": [{ "type": "command", "command": "echo user" }] }]),
            );
        }
        write_settings_atomically(&settings, &Value::Object(root)).unwrap();
        assert!(
            managed_hook_config_has_user_content(&settings),
            "a user-authored hook is user content"
        );

        // An unrelated top-level key gwt does not manage → user content.
        generate_settings_local(dir.path()).unwrap();
        let mut root = read_existing_settings(&settings).unwrap();
        root.insert(
            "permissions".to_string(),
            serde_json::json!({"allow": ["*"]}),
        );
        write_settings_atomically(&settings, &Value::Object(root)).unwrap();
        assert!(
            managed_hook_config_has_user_content(&settings),
            "an unrelated top-level user setting is user content"
        );

        // Malformed JSON → fail closed (keep).
        std::fs::write(&settings, "{ not json").unwrap();
        assert!(
            managed_hook_config_has_user_content(&settings),
            "malformed config fails closed (treated as user content)"
        );

        // Absent → nothing to preserve.
        std::fs::remove_file(&settings).unwrap();
        assert!(!managed_hook_config_has_user_content(&settings));

        // Present but unreadable (a directory at the path) → fail closed (keep).
        std::fs::create_dir_all(&settings).unwrap();
        assert!(
            managed_hook_config_has_user_content(&settings),
            "a present-but-unreadable config fails closed (kept), unlike an absent one"
        );
    }

    #[test]
    fn unparsable_hook_config_is_reported_and_left_untouched() {
        for target in [ManagedHookTarget::Claude, ManagedHookTarget::Codex] {
            // A stray comma is an ordinary hand-editing slip; the second case is
            // valid JSON that cannot hold settings.
            for broken in [
                "{\"permissions\": {\"allow\": [\"Bash(ls:*)\"]},}\n",
                "[\"not settings\"]\n",
            ] {
                let dir = tempfile::tempdir().unwrap();
                let settings = target.config_path(dir.path());
                std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
                std::fs::write(&settings, broken).unwrap();

                let result = generate_hook_config(dir.path(), target);

                assert_eq!(
                    std::fs::read_to_string(&settings).unwrap(),
                    broken,
                    "the user's file must survive for {}",
                    settings.display()
                );
                let error = result.expect_err("an unparsable config must be reported");
                assert_eq!(error.kind(), io::ErrorKind::InvalidData);
                assert!(
                    error.to_string().contains(&settings.display().to_string()),
                    "the error names the file to repair: {error}"
                );
            }
        }
    }

    fn inspected_command(command: &str) -> String {
        decode_powershell_encoded_command(command).unwrap_or_else(|| command.to_string())
    }

    fn inspected_config(content: &str) -> String {
        let value: Value = serde_json::from_str(content).unwrap();
        MANAGED_EVENT_ORDER
            .iter()
            .flat_map(|event| commands_for_event(&value, event))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn commands_for_event(value: &Value, event: &str) -> Vec<String> {
        value["hooks"][event]
            .as_array()
            .unwrap_or_else(|| panic!("hooks missing for event {event}"))
            .iter()
            .flat_map(|entry| entry["hooks"].as_array().into_iter().flatten())
            .filter_map(|hook| hook["command"].as_str())
            .map(inspected_command)
            .collect()
    }

    fn init_repo_with_origin(worktree: &Path, remote_url: &str) {
        assert!(hidden_command("git")
            .arg("init")
            .arg("-q")
            .arg(worktree)
            .status()
            .expect("git init")
            .success());
        assert!(hidden_command("git")
            .arg("-C")
            .arg(worktree)
            .args(["remote", "add", "origin", remote_url])
            .status()
            .expect("git remote add")
            .success());
    }

    #[test]
    fn managed_hooks_use_one_event_dispatcher_command_per_event() {
        let dir = tempfile::tempdir().unwrap();
        generate_codex_hooks(dir.path()).unwrap();
        let content = fs::read_to_string(dir.path().join(".codex/hooks.json")).unwrap();
        let value: Value = serde_json::from_str(&content).unwrap();

        for event in [
            "SessionStart",
            "UserPromptSubmit",
            "PreToolUse",
            "PostToolUse",
            "Stop",
        ] {
            let commands = commands_for_event(&value, event);
            assert_eq!(
                commands.len(),
                1,
                "managed {event} hook must be a single dispatcher command, got: {commands:?}"
            );
            assert!(
                commands[0].contains(&format!(" hook event {event}")),
                "managed {event} command must dispatch through `hook event {event}`, got: {}",
                commands[0]
            );
        }
    }

    #[test]
    fn managed_codex_event_commands_are_gwt_bin_path_first() {
        let dir = tempfile::tempdir().unwrap();
        generate_codex_hooks(dir.path()).unwrap();
        let content = fs::read_to_string(dir.path().join(".codex/hooks.json")).unwrap();
        let value: Value = serde_json::from_str(&content).unwrap();

        for event in MANAGED_EVENT_ORDER {
            let commands = commands_for_event(&value, event);
            assert_eq!(commands.len(), 1, "{event} must use one dispatcher");
            assert!(
                commands[0].contains("GWT_BIN_PATH"),
                "managed Codex command must resolve GWT_BIN_PATH first; got: {}",
                commands[0]
            );
            assert!(
                commands[0].contains(" hook event "),
                "managed Codex command must still dispatch through the event front door; got: {}",
                commands[0]
            );
            assert!(
                commands[0].contains("gwtd"),
                "managed Codex command must retain a host gwtd fallback; got: {}",
                commands[0]
            );
        }
    }

    #[test]
    fn managed_event_commands_are_runtime_indirect_on_every_shell() {
        for shell in [HookShell::Posix, HookShell::PowerShell] {
            let command = event_hook_command_with_bin(
                "/Applications/GWT.app/Contents/MacOS/gwtd",
                "SessionStart",
                shell,
            );
            let command = inspected_command(&command);
            assert!(
                command.contains("GWT_BIN_PATH"),
                "managed hooks must resolve the runtime override first: {command}"
            );
            assert!(command.contains(" hook event SessionStart"), "{command}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn posix_managed_event_command_fails_open_when_binary_is_missing() {
        let command = event_hook_command_with_bin(
            "/definitely/missing/gwtd",
            "SessionStart",
            HookShell::Posix,
        );

        let status = hidden_command("sh")
            .args(["-c", &command])
            .env_remove("GWT_BIN_PATH")
            .status()
            .expect("run managed event command");

        assert!(
            status.success(),
            "missing managed binary must fail open: {command}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn posix_managed_event_command_preserves_existing_binary_block_exit() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("gwtd");
        // A sibling test's fork must not inherit a writable fixture descriptor (#5310).
        gwt_core::test_support::write_executable_script(&bin, "#!/bin/sh\nexit 2\n").unwrap();
        let command =
            event_hook_command_with_bin(&bin.display().to_string(), "PreToolUse", HookShell::Posix);

        let status = hidden_command("sh")
            .args(["-c", &command])
            .env_remove("GWT_BIN_PATH")
            .status()
            .expect("run managed event command");

        assert_eq!(status.code(), Some(2), "{command}");
    }

    #[cfg(unix)]
    #[test]
    fn posix_managed_event_command_invokes_brace_paths_for_runtime_and_fallback() {
        fn write_hook_bin(path: &Path, marker: &str) {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            gwt_core::test_support::write_executable_script(
                path,
                &format!("#!/bin/sh\nprintf '%s' '{marker}'\n"),
            )
            .unwrap();
        }

        let dir = tempfile::tempdir().unwrap();
        let runtime_bin = dir.path().join("runtime}").join("gwtd");
        let fallback_bin = dir.path().join("fallback}").join("gwtd");
        write_hook_bin(&runtime_bin, "runtime");
        write_hook_bin(&fallback_bin, "fallback");

        let command = event_hook_command_with_bin(
            &fallback_bin.to_string_lossy(),
            "SessionStart",
            HookShell::Posix,
        );
        let runtime = hidden_command("sh")
            .args(["-c", &command])
            .env("GWT_BIN_PATH", &runtime_bin)
            .output()
            .expect("run runtime-selected hook command");
        assert!(runtime.status.success(), "{command}");
        assert_eq!(String::from_utf8_lossy(&runtime.stdout), "runtime");

        let fallback = hidden_command("sh")
            .args(["-c", &command])
            .env_remove("GWT_BIN_PATH")
            .output()
            .expect("run fallback-selected hook command");
        assert!(fallback.status.success(), "{command}");
        assert_eq!(String::from_utf8_lossy(&fallback.stdout), "fallback");
    }

    #[test]
    fn powershell_managed_event_command_contains_fail_open_boundary() {
        let command = event_hook_command_with_bin(
            r"C:\definitely\missing\gwtd.exe",
            "SessionStart",
            HookShell::PowerShell,
        );
        let command = inspected_command(&command);

        assert!(command.contains("try {"), "{command}");
        assert!(command.contains("catch { exit 0 }"), "{command}");
        assert!(command.contains("exit $LASTEXITCODE"), "{command}");
    }

    #[test]
    fn encoded_hook_inspection_rejects_noncanonical_wrappers() {
        let command = powershell_codex_event_hook_command_with_bin("gwtd", "SessionStart");
        assert!(decode_powershell_encoded_command(&command)
            .unwrap()
            .contains("hook event SessionStart"));
        for invalid in [
            format!("{command} ; echo injected"),
            format!("{command} "),
            format!("{POWERSHELL_ENCODED_COMMAND_PREFIX}YQ=="),
            format!("{POWERSHELL_ENCODED_COMMAND_PREFIX}ANg="),
        ] {
            assert!(decode_powershell_encoded_command(&invalid).is_none());
        }
    }

    #[test]
    fn encoded_managed_hook_regeneration_replaces_instead_of_duplicating() {
        let command = powershell_codex_event_hook_command_with_bin("gwtd", "SessionStart");
        let existing = json!({"SessionStart": [{"hooks": [
            {"type": "command", "command": command},
            {"type": "command", "command": "echo user-hook"}
        ]}]});
        let merged = merge_managed_and_user_hooks(
            existing_user_hooks(Some(&existing)),
            HookShell::PowerShell,
            "gwtd",
        );
        let hooks = merged["SessionStart"].as_array().unwrap();
        assert_eq!(hooks.len(), 2);
        assert_eq!(hooks[0]["hooks"][0]["command"], command);
        assert_eq!(hooks[1]["hooks"][0]["command"], "echo user-hook");
    }

    #[cfg(windows)]
    #[test]
    fn powershell_hook_runs_through_outer_powershell_with_launch_identity() {
        use std::process::Stdio;

        let dir = tempfile::tempdir().unwrap();
        let mock = dir.path().join("mock gwtd.cmd");
        let receipt = dir.path().join("hook receipt.txt");
        fs::write(
            &mock,
            "@echo off\r\n(echo %*& echo %GWT_CONTINUE_WORK_READY_TOKEN%) > \"%GWT_TEST_HOOK_RECEIPT%\"\r\nexit /b 0\r\n",
        )
        .unwrap();
        let command = powershell_codex_event_hook_command_with_bin(
            r"C:\missing fallback\gwtd.exe",
            "SessionStart",
        );
        let output = gwt_core::process::hidden_command("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &command])
            .env("GWT_BIN_PATH", &mock)
            .env("GWT_CONTINUE_WORK_READY_TOKEN", "test-launch-readiness")
            .env("GWT_TEST_HOOK_RECEIPT", &receipt)
            .stdin(Stdio::null())
            .output()
            .expect("run the generated hook through Codex's outer PowerShell");
        assert!(output.status.success(), "{output:?}");
        let actual = fs::read_to_string(&receipt).unwrap_or_default();
        assert_eq!(
            actual.lines().map(str::trim).collect::<Vec<_>>(),
            ["hook event SessionStart", "test-launch-readiness"],
            "a successful shell exit must actually dispatch the authenticated hook: {output:?}"
        );
    }

    #[test]
    fn generate_opencode_hooks_creates_project_plugin_bridge() {
        let dir = tempfile::tempdir().unwrap();

        generate_opencode_hooks(dir.path()).unwrap();

        let plugin_path = dir.path().join(".gwt/opencode/plugins/gwt-hooks.js");
        assert!(plugin_path.exists());
        let content = fs::read_to_string(plugin_path).unwrap();
        assert!(content.contains("provider-event"));
        assert!(content.contains("opencode"));
        assert!(content.contains("tool.execute.before"));
        assert!(content.contains("tool.execute.after"));
        assert!(content.contains("session.created"));
        assert!(content.contains("session.idle"));
        assert!(content.contains("permissionDecisionReason"));
        assert!(content.contains("throw new Error"));
    }

    #[test]
    fn generate_opencode_hooks_writes_skip_permissions_config_overlay() {
        let dir = tempfile::tempdir().unwrap();

        generate_opencode_hooks(dir.path()).unwrap();

        // SPEC-3151 FR-005: a permissive permission overlay used at launch time
        // (via OPENCODE_CONFIG) when skip_permissions is requested.
        let overlay_path = dir.path().join(".gwt/opencode/skip-permissions.json");
        assert!(overlay_path.exists());
        let value: Value =
            serde_json::from_str(&fs::read_to_string(overlay_path).unwrap()).unwrap();
        assert_eq!(value["permission"], Value::from("allow"));
    }

    #[test]
    fn generate_hermes_hooks_creates_isolated_home_config_and_script() {
        let dir = tempfile::tempdir().unwrap();

        generate_hermes_hooks_with_source(dir.path(), None).unwrap();

        let config_path = dir.path().join(".gwt/hermes/config.yaml");
        let script_path = dir.path().join(".gwt/hermes/agent-hooks/gwt-hook.sh");
        assert!(config_path.exists());
        assert!(script_path.exists());
        let config = fs::read_to_string(config_path).unwrap();
        assert!(config.contains("hooks_auto_accept: true"));
        assert!(config.contains("on_session_start"));
        assert!(config.contains("pre_llm_call"));
        assert!(config.contains("pre_tool_call"));
        assert!(config.contains("post_tool_call"));
        // The plugin reports the end of a turn, so that it can start one.
        assert!(!config.contains("on_session_end"));
        let plugin = dir.path().join(".gwt/hermes/plugins/gwt-hook-bridge");
        assert!(plugin.join("plugin.yaml").exists());
        let plugin = fs::read_to_string(plugin.join("__init__.py")).unwrap();
        assert!(plugin.contains("on_session_end"));
        assert!(config.contains("gwt-hook.sh' on_session_start"));
        assert!(config.contains("gwt-hook.sh' pre_tool_call"));
        let script = fs::read_to_string(&script_path).unwrap();
        assert!(script.contains("provider-event"));
        assert!(script.contains("hermes"));
        assert!(!script.contains("pre_tool_call}\""));
        assert!(!script.contains("sed -n"));
        assert!(script.contains("exit 0"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            let mode = fs::metadata(script_path).unwrap().permissions().mode();
            assert_eq!(mode & 0o111, 0o111, "Hermes hook script must be executable");
        }
    }

    #[test]
    fn generate_openclaw_hooks_creates_isolated_config_and_plugin() {
        let dir = tempfile::tempdir().unwrap();

        generate_openclaw_hooks(dir.path()).unwrap();

        let config_path = dir.path().join(".gwt/openclaw/openclaw.json");
        let plugin_path = dir
            .path()
            .join(".gwt/openclaw/plugins/gwt-hook-bridge/plugin.ts");
        assert!(config_path.exists());
        assert!(plugin_path.exists());
        let config = fs::read_to_string(config_path).unwrap();
        assert!(config.contains("gwt-hook-bridge"));
        let value: Value = serde_json::from_str(&config).unwrap();
        assert!(
            value.pointer("/commands/ownerDisplay").is_none(),
            "OpenClaw rejects unknown commands.ownerDisplay and then refuses to enable the hook bridge"
        );
        assert_eq!(
            value.pointer("/plugins/entries/gwt-hook-bridge/enabled"),
            Some(&Value::Bool(true))
        );
        let plugin = fs::read_to_string(plugin_path).unwrap();
        assert!(plugin.contains("before_tool_call"));
        assert!(plugin.contains("after_tool_call"));
        assert!(plugin.contains("before_prompt_build"));
        assert!(plugin.contains("session_start"));
        assert!(plugin.contains("session_end"));
        assert!(plugin.contains("provider-event"));
        assert!(plugin.contains("openclaw"));
        assert!(plugin.contains("blockReason"));
        assert!(plugin.contains("prependContext"));
    }

    // AC-R5: the self-improvement Stop hook is retired, so no provider bridge
    // may emit it — not even in the `akiojin/gwt` repository, which used to be
    // the one origin that received it.
    #[test]
    fn provider_hooks_never_emit_the_retired_self_improvement_stop() {
        for origin in [
            "https://github.com/akiojin/gwt.git",
            "https://github.com/example/target-project.git",
        ] {
            let repo = tempfile::tempdir().unwrap();
            init_repo_with_origin(repo.path(), origin);
            generate_opencode_hooks(repo.path()).unwrap();
            generate_openclaw_hooks(repo.path()).unwrap();
            generate_hermes_hooks_with_source(repo.path(), None).unwrap();

            let generated = [
                repo.path().join(".gwt/opencode/plugins/gwt-hooks.js"),
                repo.path()
                    .join(".gwt/openclaw/plugins/gwt-hook-bridge/plugin.ts"),
                repo.path().join(".gwt/hermes/agent-hooks/gwt-hook.sh"),
            ];
            for path in generated {
                let content = fs::read_to_string(&path).unwrap();
                assert!(
                    !content.contains("gwt-self-improvement-stop"),
                    "origin {origin} must not receive the retired self-improvement hook: {}",
                    path.display()
                );
            }
        }
    }

    #[test]
    fn board_reminder_registered_only_on_intent_boundary_events() {
        let dir = tempfile::tempdir().unwrap();
        generate_settings_local(dir.path()).unwrap();
        let content = fs::read_to_string(dir.path().join(".claude/settings.local.json")).unwrap();
        let value: Value = serde_json::from_str(&content).unwrap();

        for event in MANAGED_EVENT_ORDER {
            let commands = commands_for_event(&value, event);
            assert_eq!(commands.len(), 1, "{event} must use one dispatcher");
            assert!(
                commands[0].contains(&format!(" hook event {event}")),
                "{event} must route through the event dispatcher; commands: {commands:?}"
            );
        }
    }

    #[test]
    fn managed_stop_chain_collapses_to_event_dispatcher() {
        let dir = tempfile::tempdir().unwrap();
        generate_settings_local(dir.path()).unwrap();
        let content = fs::read_to_string(dir.path().join(".claude/settings.local.json")).unwrap();
        let value: Value = serde_json::from_str(&content).unwrap();
        let stop_commands = commands_for_event(&value, "Stop");
        assert_eq!(
            stop_commands.len(),
            1,
            "Stop chain must collapse to the event dispatcher; got: {stop_commands:?}"
        );
        assert!(
            stop_commands[0].contains(" hook event Stop") && stop_commands[0].contains("gwtd"),
            "Stop dispatcher must target gwtd via absolute or literal path; got: {stop_commands:?}"
        );
        assert!(
            stop_commands[0].contains(" hook event Stop"),
            "Stop chain must dispatch through the event dispatcher; got: {stop_commands:?}"
        );
    }

    #[test]
    fn managed_stop_chain_does_not_register_skill_checks_on_non_stop_events() {
        let dir = tempfile::tempdir().unwrap();
        generate_settings_local(dir.path()).unwrap();
        let content = fs::read_to_string(dir.path().join(".claude/settings.local.json")).unwrap();
        let value: Value = serde_json::from_str(&content).unwrap();
        for event in [
            "SessionStart",
            "UserPromptSubmit",
            "PreToolUse",
            "PostToolUse",
        ] {
            let commands = commands_for_event(&value, event);
            for suffix in [
                " hook skill-discussion-stop-check",
                " hook skill-plan-spec-stop-check",
                " hook skill-build-spec-stop-check",
            ] {
                assert!(
                    commands.iter().all(|c| !c.contains(suffix)),
                    "{suffix} must NOT be registered on {event}; commands: {commands:?}"
                );
            }
        }
    }

    #[test]
    fn managed_stop_chain_does_not_register_short_lived_skill_handlers() {
        // Short-lived plain Issue registration and search have no dedicated
        // Stop-check handlers. The build and SPEC registration lifecycles
        // use their own state-based checks.
        let dir = tempfile::tempdir().unwrap();
        generate_settings_local(dir.path()).unwrap();
        let content = fs::read_to_string(dir.path().join(".claude/settings.local.json")).unwrap();
        for forbidden in [
            " hook skill-register-issue-stop-check",
            " hook skill-fix-issue-stop-check",
            " hook skill-issue-search-stop-check",
            " hook skill-search-stop-check",
        ] {
            assert!(
                !content.contains(forbidden),
                "short-lived skill {forbidden} must not appear in managed hooks"
            );
        }
    }

    #[test]
    fn board_reminder_regeneration_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        generate_settings_local(dir.path()).unwrap();
        let first = fs::read_to_string(dir.path().join(".claude/settings.local.json")).unwrap();
        generate_settings_local(dir.path()).unwrap();
        let second = fs::read_to_string(dir.path().join(".claude/settings.local.json")).unwrap();
        assert_eq!(
            first, second,
            "settings.local.json must be byte-identical after regeneration"
        );
        assert!(first.contains(" hook event SessionStart"));
        assert!(first.contains(" hook event UserPromptSubmit"));
        assert!(first.contains(" hook event Stop"));
    }

    #[test]
    fn board_reminder_migration_dedupes_legacy_settings_without_board_reminder() {
        let dir = tempfile::tempdir().unwrap();
        let settings_path = dir.path().join(".claude/settings.local.json");
        fs::create_dir_all(settings_path.parent().unwrap()).unwrap();
        // Legacy settings carry every older gwt-managed hook but none of
        // them know about board-reminder yet. The regeneration must add
        // board-reminder on the intent-boundary events without duplicating
        // any pre-existing managed entries.
        let legacy = serde_json::json!({
            "hooks": {
                "SessionStart": [
                    {
                        "matcher": "*",
                        "hooks": [
                            {
                                "command": "'/old/gwt' hook runtime-state SessionStart",
                                "type": "command"
                            }
                        ]
                    }
                ],
                "UserPromptSubmit": [],
                "PreToolUse": [],
                "PostToolUse": [],
                "Stop": []
            }
        });
        fs::write(
            &settings_path,
            serde_json::to_string_pretty(&legacy).unwrap(),
        )
        .unwrap();

        generate_settings_local(dir.path()).unwrap();

        let content = fs::read_to_string(&settings_path).unwrap();
        let value: Value = serde_json::from_str(&content).unwrap();

        // Every event now has exactly one dispatcher entry, and the legacy
        // runtime-state entry has been replaced rather than duplicated.
        for event in MANAGED_EVENT_ORDER {
            let commands = commands_for_event(&value, event);
            assert_eq!(
                commands.len(),
                1,
                "expected exactly one dispatcher entry on {event}, got: {commands:?}"
            );
            assert!(
                commands[0].contains(&format!(" hook event {event}")),
                "event must dispatch through hook event, got: {commands:?}"
            );
        }

        let session_start = commands_for_event(&value, "SessionStart");
        assert!(
            session_start
                .iter()
                .all(|c| !c.contains(" hook runtime-state ")),
            "legacy runtime-state entry must be replaced, not duplicated; got: {session_start:?}"
        );
    }

    /// Without it a failed call never ends for gwt, and the pane counts as busy.
    #[test]
    fn claude_reports_failed_tool_calls_as_finished_ones() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CLAUDE_SETTINGS_PATH);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            r#"{"hooks":{"PostToolUseFailure":[{"hooks":[{"type":"command","command":"notify-me"}]}]}}"#,
        )
        .unwrap();
        for _ in 0..2 {
            generate_settings_local(dir.path()).unwrap();
            let value: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
            let commands = commands_for_event(&value, "PostToolUseFailure");
            assert_eq!(commands.len(), 2, "{commands:?}");
            assert!(
                commands[0].contains(" hook event PostToolUse;"),
                "{commands:?}"
            );
            assert_eq!(commands[1], "notify-me");
        }

        // Codex reports a failed call with its usual event.
        generate_codex_hooks(dir.path()).unwrap();
        let codex = fs::read_to_string(dir.path().join(CODEX_HOOKS_PATH)).unwrap();
        assert!(!codex.contains(CLAUDE_FAILED_TOOL_EVENT));
    }

    /// The names Claude Code 2.1.77 knows. It ignores a settings file with any
    /// other name in it, and the gwt hooks that guard the worktree with it.
    const CLAUDE_2_1_77_EVENTS: [&str; 22] = [
        "PreToolUse",
        "PostToolUse",
        "PostToolUseFailure",
        "Notification",
        "UserPromptSubmit",
        "SessionStart",
        "SessionEnd",
        "Stop",
        "SubagentStart",
        "SubagentStop",
        "PreCompact",
        "PostCompact",
        "PermissionRequest",
        "Setup",
        "TeammateIdle",
        "TaskCompleted",
        "Elicitation",
        "ElicitationResult",
        "ConfigChange",
        "WorktreeCreate",
        "WorktreeRemove",
        "InstructionsLoaded",
    ];

    #[test]
    fn an_older_claude_can_read_the_whole_settings_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CLAUDE_SETTINGS_PATH);
        let read =
            || -> Value { serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap() };
        generate_settings_local(dir.path()).unwrap();
        let fresh = read();
        for event in fresh["hooks"].as_object().unwrap().keys() {
            assert!(CLAUDE_2_1_77_EVENTS.contains(&event.as_str()), "{event}");
        }

        // A gwt that wrote the name into the file is cleaned up after.
        let mut written = fresh.clone();
        let bin = managed_hook_bin_for_config_path(&path);
        for (event, entries) in claude_stop_hooks(&bin) {
            written["hooks"][event] = entries;
        }
        fs::write(&path, written.to_string()).unwrap();
        generate_settings_local(dir.path()).unwrap();
        assert_eq!(read(), fresh);

        // One of the user's own stays theirs.
        let own = json!([{"matcher": "", "hooks": [{"type": "command", "command": "notify-me"}]}]);
        written["hooks"]["StopFailure"] = own.clone();
        fs::write(&path, written.to_string()).unwrap();
        generate_settings_local(dir.path()).unwrap();
        assert_eq!(read()["hooks"]["StopFailure"], own);
    }

    /// Without them gwt only has the words on the screen, and a turn a person
    /// cut off keeps reading as running.
    #[test]
    fn a_launch_of_claude_can_report_every_turn_that_ends_without_stop() {
        let hooks = Value::Object(claude_stop_hooks("/opt/gwt/gwtd"));
        for event in ["StopFailure", "Interrupt"] {
            let entries = hooks[event].as_array().unwrap();
            assert_eq!(entries.len(), 1, "{entries:?}");
            assert_eq!(entries[0]["matcher"], "*", "every cause");
            let command = entries[0]["hooks"][0]["command"].as_str().unwrap();
            assert!(
                command.contains(&format!(" hook event {event}")),
                "{command}"
            );
            assert!(command.contains("/opt/gwt/gwtd"), "{command}");
            assert!(is_generated_hook_command(command, event));
        }
    }

    #[test]
    fn creates_settings_local_with_managed_hooks() {
        let dir = tempfile::tempdir().unwrap();

        generate_settings_local(dir.path()).unwrap();

        let path = dir.path().join(".claude/settings.local.json");
        assert!(path.exists());
        let content = fs::read_to_string(&path).unwrap();
        let value: Value = serde_json::from_str(&content).unwrap();

        let user_prompt_commands = commands_for_event(&value, "UserPromptSubmit");
        assert_eq!(user_prompt_commands.len(), 1);
        assert!(user_prompt_commands[0].contains(" hook event UserPromptSubmit"));
        assert!(user_prompt_commands[0].contains("gwtd"));
        assert!(!user_prompt_commands[0].contains("node"));
        assert!(value["hooks"]["SessionStart"].is_array());
        assert!(value["hooks"].get("Notification").is_none());
        let pre_tool_commands = commands_for_event(&value, "PreToolUse");
        assert_eq!(pre_tool_commands.len(), 1);
        assert!(pre_tool_commands[0].contains(" hook event PreToolUse"));
    }

    // T-080 / T-082 (SPEC #1942): the Claude settings.local.json must
    // dispatch every managed hook through the `gwtd hook ...` CLI surface,
    // not through retired Node hook scripts under `hooks/scripts/gwt-*`.
    #[test]
    fn managed_hooks_dispatch_through_gwt_hook_cli_not_node_scripts() {
        let dir = tempfile::tempdir().unwrap();

        generate_settings_local(dir.path()).unwrap();

        let path = dir.path().join(".claude/settings.local.json");
        let content = fs::read_to_string(&path).unwrap();

        // No leftover references to the old Node scripts.
        assert!(
            !content.contains("gwt-block-"),
            "settings.local.json must not reference Node block scripts, got: {content}"
        );
        assert!(
            !content.contains("hooks/scripts/gwt-"),
            "settings.local.json must not reference retired hook scripts, got: {content}"
        );

        let value: Value = serde_json::from_str(&content).unwrap();

        // T-082 / event dispatcher update: managed hooks invoke
        // `gwtd hook event <event>` exactly once per hook event.
        for event in [
            "SessionStart",
            "UserPromptSubmit",
            "PreToolUse",
            "PostToolUse",
            "Stop",
        ] {
            let commands = commands_for_event(&value, event);
            assert_eq!(
                commands.len(),
                1,
                "managed event {event} must collapse to one command, got: {commands:?}"
            );
            let cmd = &commands[0];
            assert!(
                cmd.contains(&format!(" hook event {event}")),
                "managed hook for {event} must dispatch to `hook event {event}`, got: {cmd}"
            );
            assert!(
                !cmd.contains("GWT_MANAGED_HOOK"),
                "event hook must not carry the managed marker anymore, got: {cmd}"
            );
            assert!(
                !cmd.contains("mkdir"),
                "event hook must not shell out to mkdir anymore, got: {cmd}"
            );
            assert!(
                !cmd.contains("printf"),
                "event hook must not shell out to printf anymore, got: {cmd}"
            );
            assert!(
                !cmd.starts_with("gwtd hook "),
                "event hook must not use the PATH-dependent literal `gwtd`, got: {cmd}"
            );
            assert!(
                !cmd.contains("/internal/hook-live"),
                "event hook must not expose daemon endpoints, got: {cmd}"
            );
            assert!(
                !cmd.contains("GWT_HOOK_FORWARD_URL"),
                "event hook must not expose transport env names, got: {cmd}"
            );
            assert!(
                !cmd.contains("GWT_HOOK_FORWARD_TOKEN"),
                "event hook must not expose transport env names, got: {cmd}"
            );
        }
    }

    // Regression for PR #1943 review feedback ("settings.local.json
    // was not actually regenerated"). Three independent bugs were
    // shipped at once and this test locks all three:
    //
    // 1. Running the generator twice against a repo whose existing
    //    settings file already contains new-form `gwtd hook block-*`
    //    commands must NOT duplicate them. `is_generated_hook_command`
    //    has to recognise the new form as managed so the generator
    //    replaces instead of appending.
    // 2. An existing `.codex/hooks.json` that still has legacy
    //    `node .../hooks/scripts/gwt-*` entries must be merged into the
    //    new hook CLI form on the next regeneration pass.
    // 3. An existing `.codex/hooks.json` with the legacy
    //    `GWT_MANAGED_HOOK=runtime-state sh -lc '...'` inline runtime
    //    hook must also be rewritten into the current managed form.
    #[test]
    fn regenerating_twice_does_not_duplicate_new_form_managed_entries() {
        let dir = tempfile::tempdir().unwrap();
        generate_settings_local(dir.path()).unwrap();
        let first = fs::read_to_string(dir.path().join(".claude/settings.local.json")).unwrap();
        generate_settings_local(dir.path()).unwrap();
        let second = fs::read_to_string(dir.path().join(".claude/settings.local.json")).unwrap();
        assert_eq!(
            first, second,
            "idempotent regeneration must produce byte-identical output"
        );

        let value: Value = serde_json::from_str(&second).unwrap();
        let pre_tool = value["hooks"]["PreToolUse"].as_array().unwrap();
        let event_entries: Vec<_> = pre_tool
            .iter()
            .filter(|entry| {
                entry["hooks"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|hook| hook["command"].as_str())
                    .map(inspected_command)
                    .any(|command| command.contains(" hook event PreToolUse"))
            })
            .collect();
        assert_eq!(
            event_entries.len(),
            1,
            "exactly one event dispatcher entry expected, got {}: {:?}",
            event_entries.len(),
            event_entries
        );
        assert_eq!(commands_for_event(&value, "PreToolUse").len(), 1);
    }

    #[test]
    fn tracked_legacy_node_bash_blockers_trigger_migration() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".codex/hooks.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            serde_json::to_string_pretty(&json!({
                "hooks": {
                    "PreToolUse": [
                        {
                            "matcher": "Bash",
                            "hooks": [
                                {
                                    "command": "node .codex/hooks/scripts/gwt-block-git-branch-ops.js",
                                    "type": "command"
                                }
                            ]
                        }
                    ]
                }
            }))
            .unwrap(),
        )
        .unwrap();

        assert!(hidden_command("git")
            .arg("init")
            .arg(dir.path())
            .status()
            .unwrap()
            .success());
        assert!(hidden_command("git")
            .arg("-C")
            .arg(dir.path())
            .arg("add")
            .arg(".codex/hooks.json")
            .status()
            .unwrap()
            .success());

        generate_codex_hooks(dir.path()).unwrap();

        let content = fs::read_to_string(&path).unwrap();
        assert!(
            !content.contains("hooks/scripts/gwt-"),
            "tracked legacy node bash blocker must be migrated away, got: {content}"
        );
        assert!(
            inspected_config(&content).contains("hook event PreToolUse"),
            "tracked file must be migrated to the consolidated event dispatcher form, got: {content}"
        );
    }

    #[test]
    fn tracked_block_bash_policy_hook_triggers_migration() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".codex/hooks.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            serde_json::to_string_pretty(&json!({
                "hooks": {
                    "PreToolUse": [
                        {
                            "matcher": "Bash",
                            "hooks": [
                                {
                                    "command": "'/tmp/gwt' hook block-bash-policy",
                                    "type": "command"
                                }
                            ]
                        }
                    ]
                }
            }))
            .unwrap(),
        )
        .unwrap();

        assert!(hidden_command("git")
            .arg("init")
            .arg(dir.path())
            .status()
            .unwrap()
            .success());
        assert!(hidden_command("git")
            .arg("-C")
            .arg(dir.path())
            .arg("add")
            .arg(".codex/hooks.json")
            .status()
            .unwrap()
            .success());

        generate_codex_hooks(dir.path()).unwrap();

        let content = fs::read_to_string(&path).unwrap();
        assert!(
            !content.contains("hook block-bash-policy"),
            "tracked block-bash-policy hook must be migrated away, got: {content}"
        );
        assert!(
            inspected_config(&content).contains("hook event PreToolUse"),
            "tracked file must dispatch to the event dispatcher after migration, got: {content}"
        );
    }

    #[test]
    fn tracked_legacy_inline_shell_runtime_hook_triggers_migration() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".codex/hooks.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            serde_json::to_string_pretty(&json!({
                "hooks": {
                    "PreToolUse": [
                        {
                            "matcher": "*",
                            "hooks": [
                                {
                                    "command": "GWT_MANAGED_HOOK=runtime-state sh -lc 'echo legacy'",
                                    "type": "command"
                                }
                            ]
                        }
                    ]
                }
            }))
            .unwrap(),
        )
        .unwrap();

        assert!(hidden_command("git")
            .arg("init")
            .arg(dir.path())
            .status()
            .unwrap()
            .success());
        assert!(hidden_command("git")
            .arg("-C")
            .arg(dir.path())
            .arg("add")
            .arg(".codex/hooks.json")
            .status()
            .unwrap()
            .success());

        generate_codex_hooks(dir.path()).unwrap();

        let content = fs::read_to_string(&path).unwrap();
        assert!(
            !content.contains("sh -lc"),
            "tracked legacy inline shell runtime hook must be migrated away, got: {content}"
        );
        assert!(
            inspected_config(&content).contains("hook event PreToolUse"),
            "tracked file must carry the event dispatcher CLI form, got: {content}"
        );
        assert!(
            !content.contains("GWT_MANAGED_HOOK"),
            "tracked file must drop the managed marker, got: {content}"
        );
    }

    #[test]
    fn a_user_command_that_mentions_a_gwt_hook_is_kept() {
        let kept = [
            "gwtd hook forward; ./notify.sh",
            "echo 'gwtd hook event Stop' >> notes.txt && ./notify.sh",
            "./hooks/scripts/gwt-notify.sh",
            "other-tool hook forward",
        ];
        for target in [ManagedHookTarget::Claude, ManagedHookTarget::Codex] {
            let dir = tempfile::tempdir().unwrap();
            let path = target.config_path(dir.path());
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let hooks: Vec<Value> = kept
                .iter()
                .map(|command| json!({"type": "command", "command": command}))
                .collect();
            fs::write(
                &path,
                json!({"hooks": {"Stop": [{"matcher": "*", "hooks": hooks}]}}).to_string(),
            )
            .unwrap();
            generate_hook_config(dir.path(), target).unwrap();
            let value: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
            let commands = commands_for_event(&value, "Stop");
            assert_eq!(commands.len(), 5, "{commands:?}");
            for command in kept {
                assert!(commands.iter().any(|left| left == command), "{commands:?}");
                assert!(!is_generated_hook_command(command, "Stop"), "{command}");
            }
        }
        assert!(mentions_gwt_hook(kept[0]) && mentions_gwt_hook(kept[2]));
        assert!(!mentions_gwt_hook(kept[3]));
        assert!(!is_generated_hook_command(
            r#"gwt_bin="${GWT_BIN_PATH:-gwtd}"; "$gwt_bin" hook event Stop"#,
            "PreToolUse"
        ));
    }

    #[test]
    fn preserves_existing_user_hooks_while_replacing_gwt_managed_entries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".claude/settings.local.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            serde_json::to_string_pretty(&json!({
                "hooks": {
                    "PreToolUse": [
                        {
                            "matcher": "*",
                            "hooks": [
                                {
                                    "command": "GWT_MANAGED_HOOK=runtime-state sh -lc 'echo old-managed'",
                                    "type": "command"
                                },
                                {
                                    "command": "my-custom-hook",
                                    "type": "command"
                                }
                            ]
                        }
                    ],
                    "CustomEvent": [
                        {
                            "matcher": "*",
                            "hooks": [
                                {
                                    "command": "my-custom-event-hook",
                                    "type": "command"
                                }
                            ]
                        }
                    ]
                },
                "permissions": {
                    "allow": ["Bash"]
                }
            }))
            .unwrap(),
        )
        .unwrap();

        generate_settings_local(dir.path()).unwrap();

        let content = fs::read_to_string(&path).unwrap();
        let value: Value = serde_json::from_str(&content).unwrap();
        let pre_tool = value["hooks"]["PreToolUse"].as_array().unwrap();
        let commands: Vec<String> = pre_tool
            .iter()
            .flat_map(|entry| entry["hooks"].as_array().unwrap().iter())
            .filter_map(|hook| hook["command"].as_str())
            .map(inspected_command)
            .collect();

        assert!(commands
            .iter()
            .any(|command| command.contains(" hook event PreToolUse")));
        assert!(commands.contains(&"my-custom-hook".to_string()));
        assert_eq!(
            value["hooks"]["CustomEvent"][0]["hooks"][0]["command"],
            Value::String("my-custom-event-hook".to_string())
        );
        assert_eq!(
            value["permissions"]["allow"][0],
            Value::String("Bash".to_string())
        );
    }

    #[test]
    fn normalizes_legacy_wrong_schema_into_claude_hooks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".claude/settings.local.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            serde_json::to_string_pretty(&json!({
                "managed_hooks": [],
                "user_hooks": []
            }))
            .unwrap(),
        )
        .unwrap();

        generate_settings_local(dir.path()).unwrap();

        let content = fs::read_to_string(&path).unwrap();
        let value: Value = serde_json::from_str(&content).unwrap();
        assert!(value.get("managed_hooks").is_none());
        assert!(value.get("user_hooks").is_none());
        assert!(value["hooks"]["Stop"].is_array());
    }

    #[test]
    fn creates_file_when_missing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".claude/settings.local.json");
        assert!(!path.exists());

        generate_settings_local(dir.path()).unwrap();

        assert!(path.exists());
    }

    #[test]
    fn generate_codex_hooks_creates_hooks_json_without_node_runtime_hooks() {
        let dir = tempfile::tempdir().unwrap();

        generate_codex_hooks(dir.path()).unwrap();

        let path = dir.path().join(".codex/hooks.json");
        let content = fs::read_to_string(&path).unwrap();
        let value: Value = serde_json::from_str(&content).unwrap();
        let session_start_commands = commands_for_event(&value, "SessionStart");
        let pre_tool_commands = commands_for_event(&value, "PreToolUse");

        assert_eq!(session_start_commands.len(), 1);
        assert!(session_start_commands
            .iter()
            .any(|command| command.contains(" hook event SessionStart")));
        assert!(session_start_commands
            .iter()
            .all(|command| !command.contains("GWT_MANAGED_HOOK")));
        assert!(session_start_commands
            .iter()
            .all(|command| !command.contains("node")));
        assert_eq!(pre_tool_commands.len(), 1);
        assert!(pre_tool_commands
            .iter()
            .any(|command| command.contains(" hook event PreToolUse")));
    }

    #[test]
    fn legacy_codex_selector_requires_one_complete_dispatch_for_the_same_event() {
        let old = r#"gwt_bin="${GWT_BIN_PATH:-gwtd}"; "$gwt_bin" hook event Stop"#;
        assert!(is_generated_hook_command(old, "Stop"));
        assert!(!is_generated_hook_command(old, "SessionStart"));
        for user in [
            format!("printf '%s' '{old}'"),
            format!("{old}; echo user"),
            old.replace("gwtd", "user-tool"),
            old.replace("gwtd", r#"gwtd}"; echo user; foo="${x:-gwtd"#),
        ] {
            assert!(!is_generated_hook_command(&user, "Stop"), "{user}");
        }
    }

    #[test]
    fn generate_codex_hooks_appends_to_shared_json_and_keeps_positions_on_refresh() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CODEX_HOOKS_PATH);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let first = json!({"matcher":"*", "hooks":[
            {"type":"command","command":"echo user","timeout":10},
            {"type":"command","command":"echo ' hook event '"},
            {"type":"command","command":"'/usr/bin/printf' 'gwtd hook event Stop'"}
        ]});
        let second = json!({"hooks":[{"type":"command","command":"other-tool"}]});
        let original = json!({"custom":42, "hooks":{"Stop":[first, second],"Other":[] }});
        fs::write(&path, original.to_string()).unwrap();
        let config = dir.path().join("config.toml");
        let key = format!(
            "{}:stop:0:0",
            crate::codex_hook_trust_key_path(&path).unwrap().display()
        );
        let state = toml::toml! {
            enabled = false
            trusted_hash = "user-hash"
        };
        let mut initial = toml::toml! { [hooks.state] };
        initial["hooks"]["state"]
            .as_table_mut()
            .unwrap()
            .insert(key.clone(), toml::Value::Table(state.clone()));
        fs::write(&config, toml::to_string(&initial).unwrap()).unwrap();
        generate_codex_hooks(dir.path()).unwrap();
        let mut registered: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let groups = registered["hooks"]["Stop"].as_array().unwrap();
        assert_eq!(&groups[..2], &[first, second.clone()]);
        assert_eq!(groups.len(), 3);
        assert_eq!(registered["custom"], 42);
        assert_eq!(registered["hooks"]["Other"], json!([]));
        for event in MANAGED_EVENT_ORDER {
            let last = registered["hooks"][event]
                .as_array()
                .unwrap()
                .last()
                .unwrap();
            assert!(
                inspected_command(last["hooks"][0]["command"].as_str().unwrap())
                    .contains(&format!(" hook event {event}"))
            );
        }
        registered["hooks"]["Stop"]
            .as_array_mut()
            .unwrap()
            .push(second);
        write_settings_atomically(&path, &registered).unwrap();
        let before = fs::read_to_string(&path).unwrap();
        generate_codex_hooks(dir.path()).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), before);
        let report = crate::register_codex_managed_hook_trust(dir.path(), &config).unwrap();
        assert_eq!(report.trusted_entries.len(), MANAGED_EVENT_ORDER.len());
        assert!(report
            .trusted_entries
            .iter()
            .any(|entry| entry.key.ends_with(":stop:2:0")));
        let registered: toml::Table =
            toml::from_str(&fs::read_to_string(&config).unwrap()).unwrap();
        assert_eq!(registered["hooks"]["state"][&key].as_table(), Some(&state));
    }

    #[test]
    fn generate_codex_hooks_does_not_overwrite_invalid_shared_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CODEX_HOOKS_PATH);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        for invalid in ["{", "[]", r#"{"hooks":[]}"#, r#"{"hooks":{"Stop":{}}}"#] {
            fs::write(&path, invalid).unwrap();
            let err = generate_codex_hooks(dir.path()).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidData);
            assert_eq!(fs::read_to_string(&path).unwrap(), invalid);
        }
    }

    #[test]
    fn generate_codex_hooks_preserves_repo_owned_stop_hooks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".codex/hooks.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            serde_json::to_string_pretty(&json!({
                "hooks": {
                    "Stop": [{
                        "matcher": "*",
                        "hooks": [{
                            "command": "./scripts/repo-owned-stop-check.sh",
                            "type": "command"
                        }]
                    }]
                }
            }))
            .unwrap(),
        )
        .unwrap();

        generate_codex_hooks(dir.path()).unwrap();

        let content = fs::read_to_string(&path).unwrap();
        let value: Value = serde_json::from_str(&content).unwrap();
        let stop_commands = commands_for_event(&value, "Stop");
        assert!(
            stop_commands
                .iter()
                .any(|command| command.contains(" hook event Stop")),
            "managed Stop dispatcher must still be present: {stop_commands:?}"
        );
        assert!(
            stop_commands
                .iter()
                .any(|command| command.contains("repo-owned-stop-check.sh")),
            "an unmanaged repo-owned Stop hook must be preserved: {stop_commands:?}"
        );
    }

    #[test]
    fn shared_root_codex_hooks_keep_the_same_fallback_across_writer_pins() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        let git_dir = repo.join(".git/worktrees/linked");
        let worktree = dir.path().join("linked");
        fs::create_dir_all(&git_dir).unwrap();
        fs::create_dir_all(&worktree).unwrap();
        fs::write(
            worktree.join(".git"),
            format!("gitdir: {}\n", git_dir.display()),
        )
        .unwrap();
        let shared_config = repo.join(CODEX_HOOKS_PATH);
        let local_config = worktree.join(CODEX_HOOKS_PATH);
        let mut shared_bytes = None;
        for bin in ["/installed/first/gwtd", "/installed/updated/gwtd"] {
            let _pin = ScopedHookBin::set(bin);
            generate_codex_hooks_for_mode(&worktree, CodexHookDiscoveryMode::Both).unwrap();
            assert_eq!(
                sanitize_hook_bin_for_config_path(&shared_config, bin),
                CANONICAL_HOOK_BIN,
                "shared-root identity must not depend on the writer's pin"
            );
            assert_eq!(sanitize_hook_bin_for_config_path(&local_config, bin), bin);
            assert_eq!(
                sanitize_hook_bin_for_config_path(&repo.join(CLAUDE_SETTINGS_PATH), bin),
                bin,
                "Claude's machine-local pin is unchanged"
            );
            let bytes = fs::read(&shared_config).unwrap();
            if let Some(previous) = &shared_bytes {
                assert_eq!(&bytes, previous);
            }
            shared_bytes = Some(bytes);
        }
    }

    #[test]
    fn generate_codex_hooks_writes_root_checkout_hooks_for_linked_worktree() {
        let dir = tempfile::tempdir().unwrap();
        let root_checkout = dir.path().join("project");
        let common_git_dir = root_checkout.join("project.git");
        let worktree = root_checkout.join("work/20260524-0545");
        fs::create_dir_all(common_git_dir.join("worktrees/20260524-0545")).unwrap();
        fs::create_dir_all(&worktree).unwrap();
        fs::write(
            worktree.join(".git"),
            format!(
                "gitdir: {}\n",
                common_git_dir.join("worktrees/20260524-0545").display()
            ),
        )
        .unwrap();

        generate_codex_hooks(&worktree).unwrap();

        assert!(
            !worktree.join(".codex/hooks.json").exists(),
            "default Codex hook generation should target only the current stable discovery path"
        );
        let root_hooks = root_checkout.join(".codex/hooks.json");
        assert!(
            root_hooks.exists(),
            "Codex 0.133 reads linked-worktree hooks from the root checkout: {}",
            root_hooks.display()
        );
        let content = fs::read_to_string(root_hooks).unwrap();
        assert!(
            inspected_config(&content).contains("hook event SessionStart"),
            "root checkout hooks must contain generated gwt hooks, got: {content}"
        );
    }

    #[test]
    fn generate_codex_hooks_can_target_worktree_local_discovery_for_older_codex() {
        let dir = tempfile::tempdir().unwrap();
        let root_checkout = dir.path().join("project");
        let common_git_dir = root_checkout.join("project.git");
        let worktree = root_checkout.join("work/20260524-0545");
        fs::create_dir_all(common_git_dir.join("worktrees/20260524-0545")).unwrap();
        fs::create_dir_all(&worktree).unwrap();
        fs::write(
            worktree.join(".git"),
            format!(
                "gitdir: {}\n",
                common_git_dir.join("worktrees/20260524-0545").display()
            ),
        )
        .unwrap();

        generate_codex_hooks_for_mode(&worktree, CodexHookDiscoveryMode::WorktreeLocal).unwrap();

        assert!(
            worktree.join(".codex/hooks.json").exists(),
            "Codex < 0.131.0-alpha.21 reads linked-worktree hooks from the worktree"
        );
        assert!(
            !root_checkout.join(".codex/hooks.json").exists(),
            "old Codex mode must not create the workspace-home hook path"
        );
    }

    #[test]
    fn generate_codex_hooks_refreshes_existing_local_copy_before_workspace_home_trust() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("project");
        let gitdir = repo.join("project.git/worktrees/linked");
        let worktree = repo.join("work/linked");
        fs::create_dir_all(&gitdir).unwrap();
        fs::create_dir_all(&worktree).unwrap();
        fs::write(
            worktree.join(".git"),
            format!("gitdir: {}\n", gitdir.display()),
        )
        .unwrap();
        {
            let _old_bin = ScopedHookBin::set(CANONICAL_HOOK_BIN);
            generate_codex_hooks_for_mode(&worktree, CodexHookDiscoveryMode::WorktreeLocal)
                .unwrap();
        }

        let current_bin = dir.path().join("bin/gwtd").display().to_string();
        let _current_bin = ScopedHookBin::set(&current_bin);
        generate_codex_hooks_for_mode(&worktree, CodexHookDiscoveryMode::WorkspaceHome).unwrap();
        let report = crate::register_codex_managed_hook_trust_for_mode_with_expected_bin(
            &worktree,
            &dir.path().join("config.toml"),
            CodexHookDiscoveryMode::Both,
            Some(&current_bin),
        )
        .unwrap();
        assert!(
            report.untrusted_gwt_hooks.is_empty(),
            "an existing local copy must migrate before launch trust: {report:?}"
        );
        assert_eq!(report.trusted_entries.len(), 10);
    }

    #[test]
    fn generate_codex_hooks_can_target_both_discovery_paths_for_unknown_codex() {
        let dir = tempfile::tempdir().unwrap();
        let root_checkout = dir.path().join("project");
        let common_git_dir = root_checkout.join("project.git");
        let worktree = root_checkout.join("work/20260524-0545");
        fs::create_dir_all(common_git_dir.join("worktrees/20260524-0545")).unwrap();
        fs::create_dir_all(&worktree).unwrap();
        fs::write(
            worktree.join(".git"),
            format!(
                "gitdir: {}\n",
                common_git_dir.join("worktrees/20260524-0545").display()
            ),
        )
        .unwrap();

        generate_codex_hooks_for_mode(&worktree, CodexHookDiscoveryMode::Both).unwrap();

        assert!(worktree.join(".codex/hooks.json").exists());
        assert!(root_checkout.join(".codex/hooks.json").exists());
    }

    #[test]
    fn generate_codex_hooks_preserves_user_hooks_while_replacing_managed_runtime_hooks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".codex/hooks.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            serde_json::to_string_pretty(&json!({
                "hooks": {
                    "SessionStart": [
                        {
                            "matcher": "*",
                            "hooks": [
                                {
                                    "command": "GWT_MANAGED_HOOK=runtime-state sh -lc 'echo old-managed'",
                                    "type": "command"
                                },
                                {
                                    "command": "my-custom-hook",
                                    "type": "command"
                                }
                            ]
                        }
                    ]
                }
            }))
            .unwrap(),
        )
        .unwrap();

        generate_codex_hooks(dir.path()).unwrap();

        let content = fs::read_to_string(&path).unwrap();
        let value: Value = serde_json::from_str(&content).unwrap();
        let commands: Vec<String> = value["hooks"]["SessionStart"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|entry| entry["hooks"].as_array().unwrap().iter())
            .filter_map(|hook| hook["command"].as_str())
            .map(inspected_command)
            .collect();

        assert!(commands
            .iter()
            .any(|command| command.contains(" hook event SessionStart")));
        assert!(commands.contains(&"my-custom-hook".to_string()));
    }

    #[test]
    fn generate_codex_hooks_merges_existing_tracked_hooks_json_without_legacy_runtime_entries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".codex/hooks.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            serde_json::to_string_pretty(&json!({
                "custom_setting": true,
                "hooks": {
                    "SessionStart": [
                        {
                            "matcher": "*",
                            "hooks": [
                                {
                                    "command": "tracked-command",
                                    "type": "command"
                                }
                            ]
                        }
                    ]
                }
            }))
            .unwrap(),
        )
        .unwrap();

        assert!(hidden_command("git")
            .arg("init")
            .arg(dir.path())
            .status()
            .unwrap()
            .success());
        assert!(hidden_command("git")
            .arg("-C")
            .arg(dir.path())
            .arg("add")
            .arg(".codex/hooks.json")
            .status()
            .unwrap()
            .success());

        generate_codex_hooks(dir.path()).unwrap();

        let content = fs::read_to_string(&path).unwrap();
        let value: Value = serde_json::from_str(&content).unwrap();
        let session_start_commands: Vec<String> = value["hooks"]["SessionStart"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|entry| entry["hooks"].as_array().unwrap().iter())
            .filter_map(|hook| hook["command"].as_str())
            .map(inspected_command)
            .collect();
        let pre_tool_commands: Vec<String> = value["hooks"]["PreToolUse"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|entry| entry["hooks"].as_array().unwrap().iter())
            .filter_map(|hook| hook["command"].as_str())
            .map(inspected_command)
            .collect();

        assert!(session_start_commands.contains(&"tracked-command".to_string()));
        assert!(session_start_commands
            .iter()
            .any(|command| command.contains(" hook event SessionStart")));
        assert!(pre_tool_commands
            .iter()
            .any(|command| command.contains(" hook event PreToolUse")));
        assert_eq!(value["custom_setting"], Value::Bool(true));
    }

    fn legacy_node_forward_hook_command(event: &str) -> String {
        format!(
            "node \"$(git rev-parse --show-toplevel)/.codex/hooks/scripts/gwt-legacy-forward.js\" {event}"
        )
    }

    #[test]
    fn generate_codex_hooks_migrates_tracked_legacy_forward_hooks_without_node() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".codex/hooks.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            serde_json::to_string_pretty(&json!({
                "hooks": {
                    "SessionStart": [
                        {
                            "matcher": "*",
                            "hooks": [
                                {
                                    "command": legacy_node_forward_hook_command("SessionStart"),
                                    "type": "command"
                                }
                            ]
                        }
                    ],
                    "PreToolUse": [
                        {
                            "matcher": "*",
                            "hooks": [
                                {
                                    "command": legacy_node_forward_hook_command("PreToolUse"),
                                    "type": "command"
                                },
                                {
                                    "command": "my-custom-hook",
                                    "type": "command"
                                }
                            ]
                        }
                    ]
                }
            }))
            .unwrap(),
        )
        .unwrap();

        assert!(hidden_command("git")
            .arg("init")
            .arg(dir.path())
            .status()
            .unwrap()
            .success());
        assert!(hidden_command("git")
            .arg("-C")
            .arg(dir.path())
            .arg("add")
            .arg(".codex/hooks.json")
            .status()
            .unwrap()
            .success());

        generate_codex_hooks(dir.path()).unwrap();

        let content = fs::read_to_string(&path).unwrap();
        let value: Value = serde_json::from_str(&content).unwrap();
        let session_start_commands = commands_for_event(&value, "SessionStart");
        let pre_tool_commands = commands_for_event(&value, "PreToolUse");

        assert!(session_start_commands
            .iter()
            .any(|command| command.contains(" hook event SessionStart")));
        assert!(session_start_commands
            .iter()
            .all(|command| !command.contains("GWT_MANAGED_HOOK")));
        assert!(!content.contains("hooks/scripts/gwt-"));
        assert!(session_start_commands
            .iter()
            .all(|command| !command.contains("node")));
        assert!(pre_tool_commands.contains(&"my-custom-hook".to_string()));
        assert!(pre_tool_commands
            .iter()
            .any(|command| command.contains(" hook event PreToolUse")));
    }

    /// Issue #3966: Claude Code runs every managed hook command through a POSIX
    /// shell on every platform, Windows included. Emitting the PowerShell
    /// wrapper there let the outer shell eat `$gwtBin` / `$env:GWT_BIN_PATH` /
    /// `$LASTEXITCODE`, so PowerShell failed inside the script block, the
    /// process still exited 0, and `gwtd` never ran.
    #[test]
    fn generate_settings_local_emits_posix_hook_commands_on_every_platform() {
        let dir = tempfile::tempdir().unwrap();

        generate_settings_local(dir.path()).unwrap();

        let path = dir.path().join(".claude/settings.local.json");
        let content = fs::read_to_string(&path).unwrap();
        let value: Value = serde_json::from_str(&content).unwrap();
        let bin = managed_hook_bin_for_config_path(&path);
        for event in MANAGED_EVENT_ORDER {
            let command = value["hooks"][*event][0]["hooks"][0]["command"]
                .as_str()
                .unwrap_or_else(|| panic!("{event} managed command"));
            assert_eq!(
                command,
                event_hook_command_with_bin(&bin, event, HookShell::Posix),
                "{event} must use the POSIX form Claude Code actually executes"
            );
            assert!(
                !command.contains("powershell"),
                "{event} must not wrap the dispatch in PowerShell: {command}"
            );
        }
    }

    /// The mirror-image constraint (Issue #3810): Codex's own hook runner is
    /// not a POSIX shell on Windows, so its generated commands stay
    /// host-native.
    #[test]
    fn generate_codex_hooks_keeps_the_host_native_shell() {
        let dir = tempfile::tempdir().unwrap();

        generate_codex_hooks(dir.path()).unwrap();

        let path = dir.path().join(".codex/hooks.json");
        let content = fs::read_to_string(&path).unwrap();
        let value: Value = serde_json::from_str(&content).unwrap();
        let expected_shell = if cfg!(windows) {
            HookShell::PowerShell
        } else {
            HookShell::Posix
        };
        let bin = managed_hook_bin_for_config_path(&path);
        for event in MANAGED_EVENT_ORDER {
            let command = value["hooks"][*event][0]["hooks"][0]["command"]
                .as_str()
                .unwrap_or_else(|| panic!("{event} managed command"));
            assert_eq!(
                command,
                event_hook_command_with_bin(&bin, event, expected_shell)
            );
        }
    }

    #[test]
    fn generate_codex_hooks_migrates_tracked_runtime_hooks_when_shell_shape_mismatches_host() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".codex/hooks.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let foreign_managed_command = match managed_hook_shell(ManagedHookTarget::Codex) {
            HookShell::Posix => powershell_runtime_hook_command("SessionStart"),
            HookShell::PowerShell => posix_runtime_hook_command("SessionStart"),
        };
        fs::write(
            &path,
            serde_json::to_string_pretty(&json!({
                "hooks": {
                    "SessionStart": [
                        {
                            "matcher": "*",
                            "hooks": [
                                {
                                    "command": foreign_managed_command,
                                    "type": "command"
                                }
                            ]
                        }
                    ]
                }
            }))
            .unwrap(),
        )
        .unwrap();

        assert!(hidden_command("git")
            .arg("init")
            .arg(dir.path())
            .status()
            .unwrap()
            .success());
        assert!(hidden_command("git")
            .arg("-C")
            .arg(dir.path())
            .arg("add")
            .arg(".codex/hooks.json")
            .status()
            .unwrap()
            .success());

        generate_codex_hooks(dir.path()).unwrap();

        let content = fs::read_to_string(&path).unwrap();
        let value: Value = serde_json::from_str(&content).unwrap();
        let session_start_command = value["hooks"]["SessionStart"][0]["hooks"][0]["command"]
            .as_str()
            .expect("session start command");
        // #3567: the file is git-tracked here, so the migrated command keeps the
        // canonical portable fallback instead of this machine's absolute path.
        let expected = event_hook_command_with_bin(
            CANONICAL_HOOK_BIN,
            "SessionStart",
            managed_hook_shell(ManagedHookTarget::Codex),
        );
        assert_eq!(session_start_command, expected);
    }

    #[test]
    fn generate_codex_hooks_migrates_tracked_hooks_missing_coordination_entries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".codex/hooks.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            serde_json::to_string_pretty(&json!({
                "hooks": {
                    "SessionStart": [
                        {
                            "matcher": "*",
                            "hooks": [
                                {
                                    "command": runtime_hook_command("SessionStart", managed_hook_shell(ManagedHookTarget::Codex)),
                                    "type": "command"
                                }
                            ]
                        }
                    ],
                    "UserPromptSubmit": [
                        {
                            "matcher": "*",
                            "hooks": [
                                {
                                    "command": runtime_hook_command("UserPromptSubmit", managed_hook_shell(ManagedHookTarget::Codex)),
                                    "type": "command"
                                }
                            ]
                        }
                    ],
                    "PreToolUse": [
                        {
                            "matcher": "*",
                            "hooks": [
                                {
                                    "command": runtime_hook_command("PreToolUse", managed_hook_shell(ManagedHookTarget::Codex)),
                                    "type": "command"
                                }
                            ]
                        },
                        {
                            "matcher": "*",
                            "hooks": [
                                {
                                    "command": workflow_policy_hook_command(managed_hook_shell(ManagedHookTarget::Codex)),
                                    "type": "command"
                                }
                            ]
                        }
                    ],
                    "PostToolUse": [
                        {
                            "matcher": "*",
                            "hooks": [
                                {
                                    "command": runtime_hook_command("PostToolUse", managed_hook_shell(ManagedHookTarget::Codex)),
                                    "type": "command"
                                }
                            ]
                        }
                    ],
                    "Stop": [
                        {
                            "matcher": "*",
                            "hooks": [
                                {
                                    "command": runtime_hook_command("Stop", managed_hook_shell(ManagedHookTarget::Codex)),
                                    "type": "command"
                                },
                                {
                                    "command": "my-custom-hook",
                                    "type": "command"
                                }
                            ]
                        }
                    ]
                }
            }))
            .unwrap(),
        )
        .unwrap();

        assert!(hidden_command("git")
            .arg("init")
            .arg(dir.path())
            .status()
            .unwrap()
            .success());
        assert!(hidden_command("git")
            .arg("-C")
            .arg(dir.path())
            .arg("add")
            .arg(".codex/hooks.json")
            .status()
            .unwrap()
            .success());

        generate_codex_hooks(dir.path()).unwrap();

        let content = fs::read_to_string(&path).unwrap();
        let value: Value = serde_json::from_str(&content).unwrap();
        let session_start_commands: Vec<String> = value["hooks"]["SessionStart"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|entry| entry["hooks"].as_array().unwrap().iter())
            .filter_map(|hook| hook["command"].as_str())
            .map(inspected_command)
            .collect();
        let stop_commands: Vec<String> = value["hooks"]["Stop"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|entry| entry["hooks"].as_array().unwrap().iter())
            .filter_map(|hook| hook["command"].as_str())
            .map(inspected_command)
            .collect();

        assert!(session_start_commands
            .iter()
            .any(|command| command.contains(" hook event SessionStart")));
        assert!(stop_commands
            .iter()
            .any(|command| command.contains(" hook event Stop")));
        assert!(stop_commands.contains(&"my-custom-hook".to_string()));
    }

    #[test]
    fn generate_codex_hooks_migrates_tracked_hooks_missing_forward_entries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".codex/hooks.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            serde_json::to_string_pretty(&json!({
                "hooks": {
                    "SessionStart": [
                        {
                            "matcher": "*",
                            "hooks": [
                                {
                                    "command": runtime_hook_command("SessionStart", managed_hook_shell(ManagedHookTarget::Codex)),
                                    "type": "command"
                                },
                                {
                                    "command": coordination_hook_command("SessionStart", managed_hook_shell(ManagedHookTarget::Codex)),
                                    "type": "command"
                                }
                            ]
                        }
                    ],
                    "UserPromptSubmit": [
                        {
                            "matcher": "*",
                            "hooks": [
                                {
                                    "command": runtime_hook_command("UserPromptSubmit", managed_hook_shell(ManagedHookTarget::Codex)),
                                    "type": "command"
                                }
                            ]
                        }
                    ],
                    "PreToolUse": [
                        {
                            "matcher": "*",
                            "hooks": [
                                {
                                    "command": runtime_hook_command("PreToolUse", managed_hook_shell(ManagedHookTarget::Codex)),
                                    "type": "command"
                                }
                            ]
                        },
                        {
                            "matcher": "*",
                            "hooks": [
                                {
                                    "command": workflow_policy_hook_command(managed_hook_shell(ManagedHookTarget::Codex)),
                                    "type": "command"
                                },
                                {
                                    "command": "my-custom-hook",
                                    "type": "command"
                                }
                            ]
                        }
                    ],
                    "PostToolUse": [
                        {
                            "matcher": "*",
                            "hooks": [
                                {
                                    "command": runtime_hook_command("PostToolUse", managed_hook_shell(ManagedHookTarget::Codex)),
                                    "type": "command"
                                }
                            ]
                        }
                    ],
                    "Stop": [
                        {
                            "matcher": "*",
                            "hooks": [
                                {
                                    "command": runtime_hook_command("Stop", managed_hook_shell(ManagedHookTarget::Codex)),
                                    "type": "command"
                                },
                                {
                                    "command": coordination_hook_command("Stop", managed_hook_shell(ManagedHookTarget::Codex)),
                                    "type": "command"
                                }
                            ]
                        }
                    ]
                }
            }))
            .unwrap(),
        )
        .unwrap();

        assert!(hidden_command("git")
            .arg("init")
            .arg(dir.path())
            .status()
            .unwrap()
            .success());
        assert!(hidden_command("git")
            .arg("-C")
            .arg(dir.path())
            .arg("add")
            .arg(".codex/hooks.json")
            .status()
            .unwrap()
            .success());

        generate_codex_hooks(dir.path()).unwrap();

        let content = fs::read_to_string(&path).unwrap();
        let value: Value = serde_json::from_str(&content).unwrap();
        for event in MANAGED_EVENT_ORDER {
            let commands = commands_for_event(&value, event);
            assert_eq!(
                commands
                    .iter()
                    .filter(|command| command.contains(&format!(" hook event {event}")))
                    .count(),
                1,
                "migration must restore exactly one event dispatcher for {event}, got: {commands:?}"
            );
        }
        assert!(commands_for_event(&value, "PreToolUse").contains(&"my-custom-hook".to_string()));
        assert!(inspected_config(&content).contains("gwtd"));
        assert!(!content.contains("\"gwt hook"));
    }

    // SPEC #1942 T-083: the inline POSIX shell JSON writer has been
    // replaced by a single `gwtd hook runtime-state <event>` CLI call.
    // The sidecar-write behaviour is now covered end-to-end by
    // `crates/gwt/tests/hook_runtime_state_test.rs`, which exercises
    // the Rust implementation directly without requiring `gwtd` to be on
    // PATH at test time.
    #[test]
    fn posix_runtime_hook_command_dispatches_through_gwtd_hook_cli() {
        let command = posix_runtime_hook_command("SessionStart");
        assert!(
            !command.contains("GWT_MANAGED_HOOK"),
            "posix runtime hook must not keep the managed marker, got: {command}"
        );
        // SPEC #1942 amendment: the gwtd binary is dispatched via a
        // quoted command. In unit tests this may be the literal fallback
        // because the test process is not a release binary.
        assert!(
            command.contains(" hook runtime-state SessionStart"),
            "posix runtime hook must invoke `hook runtime-state <event>`, got: {command}"
        );
        assert!(
            command.contains("'gwtd'") || command.contains("/gwtd") || command.contains("\\gwtd"),
            "posix runtime hook must dispatch through gwtd, got: {command}"
        );
        assert!(
            !command.contains("sh -lc"),
            "posix runtime hook must no longer wrap the call in an inline shell, got: {command}"
        );
        assert!(
            !command.contains("printf"),
            "posix runtime hook must no longer shell out to printf, got: {command}"
        );
        // Regression: the PATH-less literal form is forbidden.
        assert!(
            !command.contains(" gwtd hook "),
            "posix runtime hook must not use the PATH-dependent literal `gwt`, got: {command}"
        );
    }

    #[test]
    fn powershell_runtime_hook_command_dispatches_through_gwt_hook_cli() {
        let command = powershell_runtime_hook_command("Stop");
        assert!(
            !command.contains("GWT_MANAGED_HOOK"),
            "powershell runtime hook must not set the managed env var, got: {command}"
        );
        assert!(
            command.contains(" hook runtime-state Stop"),
            "powershell runtime hook must invoke `hook runtime-state <event>`, got: {command}"
        );
        // SPEC #1942 amendment: absolute path embedded via PowerShell's
        // `& 'path' arg` call operator.
        assert!(
            command.contains("& '"),
            "powershell runtime hook must dispatch via the & call operator with a quoted path, got: {command}"
        );
        assert!(
            !command.contains("ConvertTo-Json"),
            "powershell runtime hook must no longer format JSON inline, got: {command}"
        );
    }

    // SPEC #1942 amendment regression tests
    #[test]
    fn gwt_hook_bin_path_returns_absolute_or_gwtd_fallback() {
        let path = gwt_hook_bin_path();
        // Either an absolute path from current_exe/PATH or the literal
        // fallback "gwtd". Must never be empty.
        assert!(!path.is_empty());
        assert_ne!(path, "gwt");
        if path != "gwtd" {
            assert!(
                std::path::Path::new(&path).is_absolute(),
                "gwt_hook_bin_path must return an absolute path or the literal gwtd fallback, got: {path}"
            );
        }
    }

    /// #4057: a thread-local override outranks the process-global
    /// `GWT_HOOK_BIN` so parallel tests can each pin their own binary without
    /// mutating (and leaking) process state.
    #[test]
    fn gwt_hook_bin_path_prefers_thread_local_override_over_process_env() {
        let override_bin = "/isolated/thread/bin/gwtd";
        {
            let _override = ScopedHookBin::set(override_bin);
            assert_eq!(gwt_hook_bin_path(), override_bin);
            assert_eq!(hook_bin_override().as_deref(), Some(override_bin));
        }
        assert_eq!(
            hook_bin_override(),
            None,
            "dropping the guard must restore the previous (absent) override"
        );
        assert_ne!(gwt_hook_bin_path(), override_bin);
    }

    /// #4057: overrides are per thread, so one thread's pin never reaches a
    /// concurrently running test on another thread.
    #[test]
    fn hook_bin_override_is_thread_local() {
        let _override = ScopedHookBin::set("/main/thread/gwtd");
        let seen_on_other_thread = std::thread::spawn(hook_bin_override)
            .join()
            .expect("join override probe thread");
        assert_eq!(seen_on_other_thread, None);
        assert_eq!(hook_bin_override().as_deref(), Some("/main/thread/gwtd"));
    }

    /// SPEC #4072 FR-002: ScopedHookBin is the generic keyed override for
    /// `GWT_HOOK_BIN`, not a separate thread-local seam.
    #[test]
    fn scoped_hook_bin_rides_on_the_generic_env_override() {
        let _override = ScopedHookBin::set("/generic/override/gwtd");
        assert_eq!(
            gwt_config::env::var(GWT_HOOK_BIN_ENV).as_deref(),
            Ok("/generic/override/gwtd")
        );
        drop(_override);
        let _generic =
            gwt_config::env::ScopedEnvOverride::set(GWT_HOOK_BIN_ENV, "/via/generic/gwtd");
        assert_eq!(hook_bin_override().as_deref(), Some("/via/generic/gwtd"));
        assert_eq!(gwt_hook_bin_path(), "/via/generic/gwtd");
    }

    /// An empty pin behaves like an empty `GWT_HOOK_BIN`: it falls through to
    /// executable discovery instead of embedding an empty binary.
    #[test]
    fn an_empty_hook_bin_override_falls_back_to_discovery() {
        let _empty = gwt_config::env::ScopedEnvOverride::set(GWT_HOOK_BIN_ENV, "");
        assert_eq!(hook_bin_override(), None);
        assert!(!gwt_hook_bin_path().is_empty());
    }

    #[test]
    fn gwt_hook_bin_path_resolves_gui_binary_to_gwtd_sibling() {
        assert_eq!(
            gwt_hook_bin_path_with(Some(Path::new("/opt/gwt/bin/gwt")), |_| None),
            Path::new("/opt/gwt/bin/gwt")
                .with_file_name("gwtd")
                .to_string_lossy()
        );
        assert_eq!(
            gwt_hook_bin_path_with(Some(Path::new("C:/tools/gwt.exe")), |_| None),
            Path::new("C:/tools/gwt.exe")
                .with_file_name("gwtd.exe")
                .to_string_lossy()
        );
    }

    #[test]
    fn gwt_hook_bin_path_uses_gwtd_fallback_for_non_release_binaries() {
        assert_eq!(
            gwt_hook_bin_path_with(
                Some(Path::new("/tmp/target/debug/deps/gwt_skills-abc123")),
                |_| None
            ),
            "gwtd"
        );
        assert_eq!(
            gwt_hook_bin_path_with(
                Some(Path::new("/tmp/target/debug/deps/gwt_skills-abc123")),
                |command| {
                    assert_eq!(command, "gwtd");
                    Some(PathBuf::from("/usr/local/bin/gwtd"))
                }
            ),
            "/usr/local/bin/gwtd"
        );
    }

    #[test]
    fn posix_shell_quote_escapes_single_quotes() {
        assert_eq!(posix_shell_quote("simple"), "'simple'");
        assert_eq!(posix_shell_quote("with space"), "'with space'");
        assert_eq!(posix_shell_quote("a'b"), r"'a'\''b'");
        assert_eq!(posix_shell_quote(""), "''");
    }

    #[test]
    fn powershell_quote_escapes_single_quotes() {
        assert_eq!(powershell_quote("simple"), "'simple'");
        assert_eq!(powershell_quote("a'b"), "'a''b'");
    }

    #[test]
    fn workflow_policy_hook_command_matches_shell_shape() {
        assert_eq!(
            workflow_policy_hook_command_with_bin("gwtd", HookShell::Posix),
            "'gwtd' hook workflow-policy"
        );
        assert_eq!(
            workflow_policy_hook_command_with_bin("gwtd", HookShell::PowerShell),
            "powershell -NoProfile -Command \"& { & 'gwtd' hook workflow-policy }\""
        );
    }

    #[test]
    fn forward_hook_command_matches_shell_shape() {
        assert_eq!(
            forward_hook_command_with_bin("gwtd", HookShell::Posix),
            "'gwtd' hook forward"
        );
        assert_eq!(
            forward_hook_command_with_bin("gwtd", HookShell::PowerShell),
            "powershell -NoProfile -Command \"& { & 'gwtd' hook forward }\""
        );
    }

    #[test]
    fn generated_hook_command_recognizes_absolute_path_form() {
        assert!(is_generated_hook_command(
            "'/Users/x/.bun/bin/gwtd' hook workflow-policy",
            "PreToolUse"
        ));
        assert!(is_generated_hook_command(
            "'/Users/x/.bun/bin/gwtd' hook event PreToolUse",
            "PreToolUse"
        ));
        assert!(is_generated_hook_command(
            "'/Users/x/.bun/bin/gwt' hook workflow-policy",
            "PreToolUse"
        ));
        assert!(is_generated_hook_command(
            "'/Users/x/.bun/bin/gwt' hook runtime-state PreToolUse",
            "PreToolUse"
        ));
        assert!(is_generated_hook_command(
            "'/Users/x/.bun/bin/gwt' hook forward",
            "PreToolUse"
        ));
        // Negative: unrelated `hook` substring must not match.
        assert!(!is_generated_hook_command(
            "echo 'fish hook ornament'",
            "PreToolUse"
        ));
        assert!(!is_generated_hook_command(
            "grep hook foo.txt",
            "PreToolUse"
        ));
    }

    #[test]
    fn tracked_pathless_gwt_hook_literal_triggers_migration() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".codex/hooks.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            serde_json::to_string_pretty(&json!({
                "hooks": {
                    "PreToolUse": [
                        {
                            "matcher": "Bash",
                            "hooks": [
                                {
                                    "command": "gwtd hook block-git-branch-ops",
                                    "type": "command"
                                }
                            ]
                        }
                    ]
                }
            }))
            .unwrap(),
        )
        .unwrap();

        assert!(hidden_command("git")
            .arg("init")
            .arg(dir.path())
            .status()
            .unwrap()
            .success());
        assert!(hidden_command("git")
            .arg("-C")
            .arg(dir.path())
            .arg("add")
            .arg(".codex/hooks.json")
            .status()
            .unwrap()
            .success());

        generate_codex_hooks(dir.path()).unwrap();

        let content = fs::read_to_string(&path).unwrap();
        assert!(
            !content.contains("\"gwtd hook block-git-branch-ops\""),
            "tracked PATH-less literal must be migrated away, got: {content}"
        );
        assert!(
            inspected_config(&content).contains("hook event PreToolUse"),
            "migrated file must dispatch through the event dispatcher, got: {content}"
        );
    }
}
