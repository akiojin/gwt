//! Codex hook trust-state registration for gwt-managed project hooks.

use std::{
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use fs2::FileExt;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::asset_io::{ensure_safe_mutation, AssetRoute};
use crate::codex_config_edit::render_codex_config;
use crate::settings_local::{
    codex_event_hook_commands, codex_event_hook_commands_with_bin,
    codex_hooks_paths_for_codex_discovery, codex_self_improvement_stop_hook_commands,
    decode_powershell_encoded_command, write_text_atomically, CodexHookDiscoveryMode,
    POWERSHELL_ENCODED_COMMAND_PREFIX,
};

const CODEX_DEFAULT_COMMAND_TIMEOUT_SECONDS: u64 = 600;
/// Distinctive substrings that mark a command as a dispatch into gwt's own hook
/// transports. Recognising the transport says only "gwt owns this hook", never
/// "this hook is safe" — new trust still requires an exact match against a
/// command gwt emits; an existing Codex review applies only to its exact hash.
const GWT_HOOK_TRANSPORT_MARKERS: &[&str] = &[" hook event ", " hook gwt-self-improvement-stop"];
/// How long a mutation waits for another writer to finish before giving up.
/// Sized for a burst of concurrent launches against a large shared config, not
/// for a wedged holder: past it, failing with the lock path beats hanging the
/// launch forever.
const CODEX_CONFIG_LOCK_TIMEOUT: Duration = Duration::from_secs(30);
const CODEX_CONFIG_LOCK_POLL_INTERVAL: Duration = Duration::from_millis(25);
const MANAGED_EVENTS: &[(&str, &str)] = &[
    ("SessionStart", "session_start"),
    ("UserPromptSubmit", "user_prompt_submit"),
    ("PreToolUse", "pre_tool_use"),
    ("PostToolUse", "post_tool_use"),
    ("Stop", "stop"),
];
const CODEX_HOOK_TRUST_RECOVERY: &str = "Recovery: run `hook.doctor` with `repair:true` to regenerate managed hooks, then `hook.register_codex_managed_hook_trust`";

fn codex_hook_trust_recovery(config_path: &Path) -> String {
    let params = json!({
        "project_root": "<affected project_root>",
        "codex_config": config_path,
        "codex_hook_discovery": "both"
    });
    format!("{CODEX_HOOK_TRUST_RECOVERY} with `{params}` to register and verify all discovered hook files")
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct CodexHookTrustEntry {
    pub key: String,
    pub trusted_hash: String,
}

/// Issue #4071 AC-2: what the scan compared one hooks file against. A
/// `Hooks need review` refusal quotes it so the reader can tell a command /
/// trusted_hash mismatch from a registration that never ran.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct CodexHookTrustExpectation {
    /// The hooks file in the same form the trust keys use.
    pub hooks_path: PathBuf,
    /// The resolved fallback accepted alongside the exact portable generated
    /// command. Foreign checkout build outputs retain the generator's path
    /// ownership restriction (#3567).
    pub expected_gwt_bin: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct CodexHookTrustReport {
    pub config_path: PathBuf,
    /// Current hook identities whose exact hash was observed in the config.
    pub trusted_entries: Vec<CodexHookTrustEntry>,
    /// Issue #3967 AC-4: gwt hooks the pre-registration could not vouch for,
    /// as `<hooks.json>:<event>:<group>:<handler>`. Each one is a Codex
    /// `Hooks need review` prompt waiting to happen, so the caller must fail
    /// loudly instead of launching an unattended agent into it. User hooks are
    /// never listed here — reviewing those is the user's own business.
    pub untrusted_gwt_hooks: Vec<String>,
    /// Issue #4071 AC-2: one entry per hooks file the scan read.
    pub expectations: Vec<CodexHookTrustExpectation>,
    /// Issue #3967: the command string behind each entry of
    /// [`Self::untrusted_gwt_hooks`], in the same order. The expected fallback
    /// binary alone did not say what the file actually held, so diagnosing a
    /// recurrence meant reading the machine's `.codex/hooks.json` by hand.
    pub untrusted_gwt_hook_commands: Vec<String>,
    /// Whether registration wrote and read back `config_path`. Read-only
    /// inspections and registrations with nothing to trust leave this false.
    pub wrote_trust_state: bool,
    /// Per-key failure reason, expected/actual command and Codex identity hash.
    pub hash_diagnostics: Vec<String>,
    /// Diagnostic only: absent canonical event dispatchers, as `<path>:<event>`.
    /// Explicit Codex review does not prove that an event is gwt-generated.
    pub missing_managed_events: Vec<String>,
    /// Diagnostic only: recognized gwt transports that differ from generation,
    /// including exact identities a user has already reviewed in Codex.
    pub modified_gwt_hooks: Vec<String>,
    /// Diagnostic only: gwt hooks that the user switched off in Codex. They
    /// stay off and are no fault.
    pub disabled_gwt_hooks: Vec<String>,
}

impl CodexHookTrustReport {
    /// Issue #4071 AC-2: the launch-blocking reason for the gwt hooks Codex
    /// would still ask a human about, or `None` when every gwt hook is
    /// trusted. It states whether any trust state was written and which
    /// fallback binary each hooks file was compared against, so a skipped
    /// registration and a command / path-form mismatch read differently in
    /// the failure record.
    pub fn hooks_need_review_reason(&self) -> Option<String> {
        if self.untrusted_gwt_hooks.is_empty() {
            return None;
        }
        let mut reason = format!(
            "Codex hook trust is incomplete: Codex would stop this launch on `Hooks need review` for {}. ",
            self.untrusted_gwt_hooks.join(", ")
        );
        if self.wrote_trust_state {
            reason.push_str(&format!(
                "gwt wrote the config to {}; ",
                self.config_path.display()
            ));
        } else {
            reason.push_str(&format!(
                "gwt wrote no trust entry to {}; ",
                self.config_path.display()
            ));
        }
        reason.push_str(&format!(
            "verified {} current trusted identities; the remaining per-hook trust problems are listed below. ",
            self.trusted_entries.len()
        ));
        let expectations = self
            .expectations
            .iter()
            .map(|expectation| {
                format!(
                    "{} => `{}`",
                    expectation.hooks_path.display(),
                    expectation.expected_gwt_bin
                )
            })
            .collect::<Vec<_>>()
            .join("; ");
        reason.push_str(&format!(
            "Expected fallback binary per hooks file: {expectations}."
        ));
        // Issue #3967: quote what the file actually holds. Without it a
        // recurrence only says which hooks Codex would stop on, and telling a
        // stale command apart from a mismatched binary needs the machine.
        if let Some(command) = self.untrusted_gwt_hook_commands.first() {
            reason.push_str(&format!(" First untrusted command: `{command}`."));
        }
        for diagnostic in &self.hash_diagnostics {
            reason.push_str(&format!(" {diagnostic}."));
        }
        reason.push_str(&format!(
            " {}.",
            codex_hook_trust_recovery(&self.config_path)
        ));
        Some(reason)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexProjectTrustReport {
    pub config_path: PathBuf,
    pub project_path: PathBuf,
    /// Whether registering it changed what the config said about it.
    pub changed: bool,
}

pub fn collect_codex_managed_hook_trust_entries(
    worktree: &Path,
) -> io::Result<Vec<CodexHookTrustEntry>> {
    collect_codex_managed_hook_trust_entries_for_mode(
        worktree,
        CodexHookDiscoveryMode::WorkspaceHome,
    )
}

pub fn collect_codex_managed_hook_trust_entries_for_mode(
    worktree: &Path,
    mode: CodexHookDiscoveryMode,
) -> io::Result<Vec<CodexHookTrustEntry>> {
    collect_codex_managed_hook_trust_entries_for_mode_with_expected_bin(worktree, mode, None)
}

#[cfg(test)]
fn collect_codex_managed_hook_trust_entries_with_expected_bin(
    worktree: &Path,
    expected_gwt_bin: Option<&str>,
) -> io::Result<Vec<CodexHookTrustEntry>> {
    collect_codex_managed_hook_trust_entries_for_mode_with_expected_bin(
        worktree,
        CodexHookDiscoveryMode::WorkspaceHome,
        expected_gwt_bin,
    )
}

fn collect_codex_managed_hook_trust_entries_for_mode_with_expected_bin(
    worktree: &Path,
    mode: CodexHookDiscoveryMode,
    expected_gwt_bin: Option<&str>,
) -> io::Result<Vec<CodexHookTrustEntry>> {
    Ok(
        scan_codex_hook_trust_for_mode(worktree, mode, expected_gwt_bin)?
            .hooks
            .into_iter()
            .filter(|hook| hook.generated)
            .map(|hook| hook.entry)
            .collect(),
    )
}

/// Everything one scan of the discovered `.codex/hooks.json` files learned:
/// the hooks gwt can vouch for, and the gwt hooks it could not.
#[derive(Debug, Default)]
struct CodexHookTrustScan {
    hooks: Vec<ScannedCodexHook>,
    expectations: Vec<CodexHookTrustExpectation>,
    missing_managed_events: Vec<String>,
}

#[derive(Debug)]
struct ScannedCodexHook {
    entry: CodexHookTrustEntry,
    actual_command: String,
    expected_command: String,
    generated: bool,
}

fn scan_codex_hook_trust_for_mode(
    worktree: &Path,
    mode: CodexHookDiscoveryMode,
    expected_gwt_bin: Option<&str>,
) -> io::Result<CodexHookTrustScan> {
    let mut scan = CodexHookTrustScan::default();
    for hooks_path in codex_hooks_paths_for_codex_discovery(worktree, mode) {
        let path_scan = scan_codex_hook_trust_from_path(&hooks_path, expected_gwt_bin)?;
        scan.hooks.extend(path_scan.hooks);
        scan.expectations.extend(path_scan.expectations);
        scan.missing_managed_events
            .extend(path_scan.missing_managed_events);
    }
    Ok(scan)
}

/// Walk every hook group and every handler in the file. Codex keys its trust
/// state by `<path>:<event>:<group index>:<handler index>`, so a gwt hook that
/// does not sit at `0:0` — the repo-owned `gwt-self-improvement-stop` Stop hook
/// is appended after the managed group — is a hook Codex still asks a human
/// about (Issue #3967 AC-1).
fn scan_codex_hook_trust_from_path(
    hooks_path: &Path,
    expected_gwt_bin: Option<&str>,
) -> io::Result<CodexHookTrustScan> {
    let key_source = codex_hook_trust_key_path(hooks_path)?;
    let mut scan = CodexHookTrustScan {
        missing_managed_events: MANAGED_EVENTS
            .iter()
            .map(|(event, _)| format!("{}:{event}", key_source.display()))
            .collect(),
        ..Default::default()
    };
    if !hooks_path.exists() {
        return Ok(scan);
    }

    // Keep the resolved install as a recognized exact fallback even when a
    // tracked config now generates the portable form. A foreign checkout's
    // build output still follows the generator's ownership restriction (#3567).
    let resolved_gwt_bin =
        expected_gwt_bin.map_or_else(crate::settings_local::gwt_hook_bin_path, str::to_string);
    let sanitized_expected_gwt_bin =
        crate::settings_local::sanitize_hook_bin_for_config_path(hooks_path, &resolved_gwt_bin);
    let expected_gwt_bin =
        if crate::settings_local::build_output_owner_root(Path::new(&resolved_gwt_bin)).is_some() {
            sanitized_expected_gwt_bin.as_str()
        } else {
            resolved_gwt_bin.as_str()
        };

    // Issue #4071: Codex derives this key from the hooks path it discovered,
    // normalized but never canonicalized — on Windows that is the plain
    // `E:\...` form. `std::fs::canonicalize` yields the `\\?\` verbatim
    // form there, and an entry under that key is inert. On macOS even dunce
    // resolves /var to /private/var, which also differs from Codex discovery.
    let content = fs::read_to_string(hooks_path)?;
    let root: Value = serde_json::from_str(&content).map_err(|err| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Codex hooks JSON parse failed: {err}"),
        )
    })?;

    let Some(hooks_by_event) = root.get("hooks").and_then(Value::as_object) else {
        return Ok(scan);
    };

    scan.expectations.push(CodexHookTrustExpectation {
        hooks_path: key_source.clone(),
        expected_gwt_bin: expected_gwt_bin.to_string(),
    });
    for (event_json_name, event_snake_name) in MANAGED_EVENTS {
        let Some(groups) = hooks_by_event
            .get(*event_json_name)
            .and_then(Value::as_array)
        else {
            continue;
        };
        for (group_index, group) in groups.iter().enumerate() {
            let Some(group) = group.as_object() else {
                continue;
            };
            let matcher = group
                .get("matcher")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let Some(hooks) = group.get("hooks").and_then(Value::as_array) else {
                continue;
            };
            for (handler_index, hook) in hooks.iter().enumerate() {
                let Some(hook) = hook.as_object() else {
                    continue;
                };
                let Some(command) = hook.get("command").and_then(Value::as_str) else {
                    continue;
                };
                if hook.get("type").and_then(Value::as_str) != Some("command") {
                    continue;
                }
                let key = hook_key(&key_source, event_snake_name, group_index, handler_index);
                if matcher == "*"
                    && is_generated_gwt_event_command(
                        command,
                        event_json_name,
                        Some(expected_gwt_bin),
                    )
                {
                    let event_key = format!("{}:{event_json_name}", key_source.display());
                    scan.missing_managed_events.retain(|key| key != &event_key);
                }
                let generated = matcher == "*"
                    && is_trusted_gwt_hook_command(
                        command,
                        event_json_name,
                        event_snake_name,
                        Some(expected_gwt_bin),
                    );
                if generated || is_gwt_hook_transport_command(command) {
                    let expected_command = if generated {
                        command.to_string()
                    } else {
                        let commands = expected_generated_gwt_event_commands(
                            event_json_name,
                            Some(expected_gwt_bin),
                        );
                        commands[usize::from(command.starts_with("powershell "))].clone()
                    };
                    scan.hooks.push(ScannedCodexHook {
                        entry: CodexHookTrustEntry {
                            key,
                            trusted_hash: command_hook_identity_hash(
                                event_snake_name,
                                matcher,
                                hook,
                            )?,
                        },
                        actual_command: command.to_string(),
                        expected_command,
                        generated,
                    });
                }
            }
        }
    }

    Ok(scan)
}

/// Codex normalizes discovered paths lexically, without following symlinks.
/// Derive the path form Codex keys a `[hooks.state]` entry by.
///
/// Issue #4071: preserve plain lexical paths rather than Windows verbatim paths.
/// Issue #4879: this is the single derivation every caller — the registration
/// side and the tests that assert what it wrote — must use. Codex normalizes
/// the hooks path it discovered but never canonicalizes it, so the key is
/// lexical: `..` and `.` are folded away, symlinks are not resolved, and the
/// Windows `\\?\` verbatim form `std::fs::canonicalize` returns never appears.
///
/// Do not substitute `dunce::canonicalize` here or in a caller's expectation.
/// On macOS it resolves a `/var/...` launch path to `/private/var/...`, which
/// is a key Codex never looks up: the entry is inert and the launch stops on
/// "Hooks need review". The repository checkout is reached through git's
/// `gitdir`, which is already canonical, so only the worktree-local copy
/// differs — a mismatch no single-path test can see, which is why the
/// derivation is shared rather than restated.
pub fn codex_hook_trust_key_path(path: &Path) -> io::Result<PathBuf> {
    let absolute =
        std::path::absolute(gwt_core::paths::normalize_windows_child_process_path(path))?;
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            std::path::Component::ParentDir => {
                normalized.pop();
            }
            std::path::Component::CurDir => {}
            _ => normalized.push(component.as_os_str()),
        }
    }
    Ok(normalized)
}

pub fn register_codex_managed_hook_trust(
    worktree: &Path,
    config_path: &Path,
) -> io::Result<CodexHookTrustReport> {
    register_codex_managed_hook_trust_for_mode(
        worktree,
        config_path,
        CodexHookDiscoveryMode::WorkspaceHome,
    )
}

/// Register only the paths returned by discovery for `mode`.
///
/// The host launch deliberately passes `Both`, even when generation uses
/// `WorkspaceHome`: self-heal can leave both hook files on disk (#3967).
/// This lower-level operation does not widen the caller's discovery mode.
pub fn register_codex_managed_hook_trust_for_mode(
    worktree: &Path,
    config_path: &Path,
    mode: CodexHookDiscoveryMode,
) -> io::Result<CodexHookTrustReport> {
    register_codex_managed_hook_trust_for_mode_with_expected_bin(worktree, config_path, mode, None)
}

/// Inspect the exact trust state Codex would read, without registering hooks.
pub fn inspect_codex_managed_hook_trust_for_mode_with_expected_bin(
    worktree: &Path,
    config_path: &Path,
    mode: CodexHookDiscoveryMode,
    expected_gwt_bin: Option<&str>,
) -> io::Result<CodexHookTrustReport> {
    let scan = scan_codex_hook_trust_for_mode(worktree, mode, expected_gwt_bin)?;
    Ok(hook_trust_report(
        scan,
        config_path,
        &read_codex_config(config_path)?,
        false,
    ))
}

/// Register trust for the hooks materialization just generated, told exactly
/// which fallback binary it wrote.
///
/// Issue #3967 (recurrence in v9.93.1): the binary a generated hook command
/// falls back to is resolved once, by materialization, and pinned only for the
/// duration of that materialization. Re-deriving it here instead answers with
/// this library's own `current_exe` fallback, and for a gwt started from a
/// checkout build (`target/debug/gwt`) that is the build output — where
/// materialization had written the installed absolute path. Every managed hook
/// then fails the exact-command match, lands in `untrusted_gwt_hooks`, and
/// Codex stops the launch on `Hooks need review`. Callers that generated the
/// hooks must pass the value they generated them with; `None` keeps the
/// library fallback for callers that did not.
pub fn register_codex_managed_hook_trust_for_mode_with_expected_bin(
    worktree: &Path,
    config_path: &Path,
    mode: CodexHookDiscoveryMode,
    expected_gwt_bin: Option<&str>,
) -> io::Result<CodexHookTrustReport> {
    register_codex_managed_hook_trust_with_writer(
        worktree,
        config_path,
        mode,
        expected_gwt_bin,
        write_text_atomically,
    )
}

fn register_codex_managed_hook_trust_with_writer(
    worktree: &Path,
    config_path: &Path,
    mode: CodexHookDiscoveryMode,
    expected_gwt_bin: Option<&str>,
    mut write_config: impl FnMut(&Path, &str) -> io::Result<()>,
) -> io::Result<CodexHookTrustReport> {
    let mut scan = scan_codex_hook_trust_for_mode(worktree, mode, expected_gwt_bin)?;

    // Issue #4071: read, mutate and publish as one critical section. A
    // concurrent launch that reads between our read and our write would
    // otherwise write back a copy without our entries.
    with_codex_config_lock(config_path, |resolved| {
        let mut wrote_trust_state = false;
        // Issue #7270: a concurrent `Both`-mode refresh (startup self-heal)
        // can create the other discovery copy after the scan. A hooks file
        // that appeared since the scan gets the same decision, bounded.
        for attempt in 1..=CODEX_HOOK_TRUST_REGISTRATION_PASSES {
            let mut root = read_codex_config(resolved)?;
            // Codex's existing review is authority for this exact handler identity.
            // Do not make a new trust decision for an unrecognized command.
            let trusted_entries: Vec<_> = scan
                .hooks
                .iter()
                .filter(|hook| {
                    hook.generated
                        || stored_hook_hash(&root, &hook.entry.key)
                            == Some(hook.entry.trusted_hash.as_str())
                })
                .map(|hook| hook.entry.clone())
                .collect();
            if trusted_entries.is_empty() {
                return Ok(hook_trust_report(
                    scan,
                    config_path,
                    &root,
                    wrote_trust_state,
                ));
            }
            let root_table = root.as_table_mut().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Codex config root must be a TOML table",
                )
            })?;
            collect_missing_codex_managed_hook_state(root_table, expected_gwt_bin)?;
            let hooks_table = ensure_child_table(root_table, "hooks")?;
            let state_table = ensure_child_table(hooks_table, "state")?;

            for entry in &trusted_entries {
                let hook_state = ensure_child_table(state_table, &entry.key)?;
                enable_hook_unless_explicitly_disabled(hook_state);
                hook_state.insert(
                    "trusted_hash".to_string(),
                    toml::Value::String(entry.trusted_hash.clone()),
                );
            }

            let rendered = render_codex_config(resolved, &root)?;
            write_config(resolved, &rendered)?;
            wrote_trust_state = true;
            // The shared lock prevents gwt writers from losing each other's rows.
            // A successful writer alone still does not prove what Codex will read.
            let recovery = codex_hook_trust_recovery(config_path);
            let persisted = read_codex_config(resolved).map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!(
                        "Codex hook trust write verification failed for {}: {error}. {recovery}",
                        config_path.display()
                    ),
                )
            })?;
            let missing: Vec<_> = trusted_entries
                .iter()
                .filter(|entry| {
                    stored_hook_hash(&persisted, &entry.key) != Some(entry.trusted_hash.as_str())
                })
                .cloned()
                .collect();
            if !missing.is_empty() {
                return Err(io::Error::other(format!(
                    "Codex hook trust write verification failed for {}: {}. {recovery}",
                    config_path.display(),
                    hook_hash_diagnostics(&persisted, &missing).join("; ")
                )));
            }
            let current_scan = scan_codex_hook_trust_for_mode(worktree, mode, expected_gwt_bin)?;
            // A changed identity in a file we already decided on still blocks.
            let appeared = current_scan.expectations.iter().any(|current| {
                !scan
                    .expectations
                    .iter()
                    .any(|seen| seen.hooks_path == current.hooks_path)
            });
            if !appeared || attempt == CODEX_HOOK_TRUST_REGISTRATION_PASSES {
                return Ok(hook_trust_report(
                    current_scan,
                    config_path,
                    &persisted,
                    true,
                ));
            }
            scan = current_scan;
        }
        unreachable!("the final registration pass always returns")
    })
}

/// Issue #7270: a launch and a concurrent refresh write at most both discovery
/// copies, so one extra pass covers a copy created during registration.
const CODEX_HOOK_TRUST_REGISTRATION_PASSES: usize = 2;

/// Reclaim trust for missing generated hooks without registering any new trust.
/// Unknown fingerprints and existing files are retained. The missing-file check
/// and publication share the same config lock as concurrent launch registration.
pub fn garbage_collect_codex_managed_hook_trust(
    config_path: &Path,
    expected_gwt_bin: Option<&str>,
) -> io::Result<usize> {
    garbage_collect_codex_managed_hook_trust_with_writer(
        config_path,
        expected_gwt_bin,
        write_text_atomically,
    )
}

fn garbage_collect_codex_managed_hook_trust_with_writer(
    config_path: &Path,
    expected_gwt_bin: Option<&str>,
    write_config: impl FnOnce(&Path, &str) -> io::Result<()>,
) -> io::Result<usize> {
    match fs::metadata(config_path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error),
        Ok(_) => {}
    }
    with_codex_config_lock(config_path, |resolved| {
        let mut root = read_codex_config(resolved)?;
        let removed = collect_missing_codex_managed_hook_state(
            root.as_table_mut().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Codex config root must be a TOML table",
                )
            })?,
            expected_gwt_bin,
        )?;
        if removed > 0 {
            let rendered = render_codex_config(resolved, &root)?;
            write_config(resolved, &rendered)?;
        }
        Ok(removed)
    })
}

fn collect_missing_codex_managed_hook_state(
    root: &mut toml::Table,
    expected_gwt_bin: Option<&str>,
) -> io::Result<usize> {
    let Some(hooks) = root.get_mut("hooks") else {
        return Ok(0);
    };
    let hooks = hooks.as_table_mut().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "Codex config key `hooks` must be a TOML table",
        )
    })?;
    let Some(state) = hooks.get_mut("state") else {
        return Ok(0);
    };
    let state = state.as_table_mut().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "Codex config key `hooks.state` must be a TOML table",
        )
    })?;
    let mut known = std::collections::BTreeSet::new();
    for (event, name) in MANAGED_EVENTS {
        let mut commands = expected_generated_gwt_event_commands(event, expected_gwt_bin);
        commands.extend(codex_event_hook_commands_with_bin(
            crate::CANONICAL_HOOK_BIN,
            event,
        ));
        if *name == "stop" {
            commands.extend(codex_self_improvement_stop_hook_commands());
        }
        for command in commands {
            let hook = json!({"command": command});
            known.insert((
                *name,
                command_hook_identity_hash(name, "*", hook.as_object().unwrap())?,
            ));
        }
    }
    let before = state.len();
    state.retain(|key, value| {
        let mut parts = key.rsplitn(4, ':');
        let (Some(handler), Some(group), Some(event), Some(path)) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return true;
        };
        let path = Path::new(path);
        let Some(hash) = value.get("trusted_hash").and_then(toml::Value::as_str) else {
            return true;
        };
        if handler.parse::<usize>().is_err()
            || group.parse::<usize>().is_err()
            || !path.is_absolute()
            || !path.ends_with(".codex/hooks.json")
            || !known.contains(&(event, hash.to_string()))
        {
            return true;
        }
        !matches!(fs::metadata(path), Err(error) if error.kind() == io::ErrorKind::NotFound)
    });
    Ok(before - state.len())
}

fn hook_trust_report(
    scan: CodexHookTrustScan,
    config_path: &Path,
    root: &toml::Value,
    wrote_trust_state: bool,
) -> CodexHookTrustReport {
    let mut report = CodexHookTrustReport {
        config_path: config_path.to_path_buf(),
        trusted_entries: Vec::new(),
        untrusted_gwt_hooks: Vec::new(),
        untrusted_gwt_hook_commands: Vec::new(),
        expectations: scan.expectations,
        wrote_trust_state,
        hash_diagnostics: Vec::new(),
        missing_managed_events: scan.missing_managed_events,
        modified_gwt_hooks: Vec::new(),
        disabled_gwt_hooks: Vec::new(),
    };
    for hook in scan.hooks {
        if hook_state(root, &hook.entry.key).and_then(|state| state.get("enabled")?.as_bool())
            == Some(false)
        {
            report.disabled_gwt_hooks.push(hook.entry.key.clone());
        }
        if !hook.generated {
            report.modified_gwt_hooks.push(hook.entry.key.clone());
        }
        let stored = stored_hook_hash(root, &hook.entry.key);
        if stored == Some(hook.entry.trusted_hash.as_str()) {
            report.trusted_entries.push(hook.entry);
            continue;
        }
        let state_problem = if stored.is_none() {
            "trust entry missing"
        } else {
            "trusted hash mismatch"
        };
        let cause = if hook.generated {
            state_problem.to_string()
        } else {
            format!("command mismatch; {state_problem}")
        };
        report.hash_diagnostics.push(format!(
            "{}: {cause}; expected_command=`{}` actual_command=`{}` expected_hash={} stored_hash={}",
            hook.entry.key, hook.expected_command, hook.actual_command, hook.entry.trusted_hash, stored.unwrap_or("<missing>")
        ));
        report.untrusted_gwt_hooks.push(hook.entry.key);
        report.untrusted_gwt_hook_commands.push(hook.actual_command);
    }
    report
}

fn hook_state<'a>(root: &'a toml::Value, key: &str) -> Option<&'a toml::Value> {
    root.get("hooks")?.get("state")?.get(key)
}

fn stored_hook_hash<'a>(root: &'a toml::Value, key: &str) -> Option<&'a str> {
    hook_state(root, key)?.get("trusted_hash")?.as_str()
}

fn hook_hash_diagnostics(root: &toml::Value, entries: &[CodexHookTrustEntry]) -> Vec<String> {
    entries
        .iter()
        .map(|entry| {
            let stored = stored_hook_hash(root, &entry.key).unwrap_or("<missing>");
            format!(
                "{} expected_hash={} stored_hash={stored}",
                entry.key, entry.trusted_hash
            )
        })
        .collect()
}

pub fn register_codex_managed_project_trust(
    worktree: &Path,
    config_path: &Path,
) -> io::Result<CodexProjectTrustReport> {
    register_codex_managed_project_trust_with_writer(worktree, config_path, write_text_atomically)
}

/// [`register_codex_managed_project_trust`], unless a person marked one of
/// `made_from`, or a folder above one, as `untrusted`: what gwt made from it is
/// then theirs to judge as well.
pub fn register_codex_project_trust_made_from(
    worktree: &Path,
    made_from: &[PathBuf],
    config_path: &Path,
) -> io::Result<CodexProjectTrustReport> {
    register_codex_project_trust_with_writer(
        worktree,
        made_from,
        config_path,
        write_text_atomically,
    )
}

/// Whether the config names `folder` itself as `trusted`.
pub fn codex_project_is_trusted(folder: &Path, config_path: &Path) -> io::Result<bool> {
    let root = read_codex_config(config_path)?;
    let folder = gwt_core::paths::normalize_windows_child_process_path(&fs::canonicalize(folder)?);
    let folder = folder.to_string_lossy();
    let answers: Vec<_> = root
        .get("projects")
        .and_then(toml::Value::as_table)
        .into_iter()
        .flatten()
        .filter(|(key, _)| codex_project_keys_equivalent(key, &folder))
        .map(|(_, project)| project.get("trust_level").and_then(toml::Value::as_str))
        .collect();
    Ok(!answers.is_empty() && answers.iter().all(|answer| *answer == Some("trusted")))
}

/// Remove only the `trusted` value gwt owns for one managed worktree.
///
/// This is deliberately narrower than registration: explicit `untrusted` and
/// future string values belong to the user and remain byte-for-byte untouched.
/// Existing worktrees are canonicalized. A missing absolute path is accepted
/// for prune recovery so stale trust can still be removed after an external
/// filesystem deletion.
pub fn revoke_codex_managed_project_trust(
    worktree: &Path,
    config_path: &Path,
) -> io::Result<CodexProjectTrustReport> {
    revoke_codex_managed_project_trust_with_writer(worktree, config_path, write_text_atomically)
}

/// Remove the `trusted` value of one folder that stays. Its hooks, which a
/// person may have reviewed, and every other value are left as they are.
pub fn forget_codex_project_trust(folder: &Path, config_path: &Path) -> io::Result<()> {
    with_codex_config_lock(config_path, |resolved| {
        let mut root = read_codex_config(resolved)?;
        let project_path = codex_project_path_for_revocation(folder)?;
        let Some(root_table) = root.as_table_mut() else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Codex config root must be a TOML table",
            ));
        };
        if revoke_codex_project_trust_level(root_table, &project_path)? == 0 {
            return Ok(());
        }
        let rendered = render_codex_config(resolved, &root)?;
        write_text_atomically(resolved, &rendered)
    })
}

/// Revoke project trust and complete the caller's filesystem cleanup while
/// holding the same config-scoped lock used by project and hook registration.
///
/// Keeping the lock through `cleanup` prevents a registrar that observed the
/// path before deletion from publishing `trusted` after the path disappears.
/// A cleanup error is returned after the trust write, leaving an existing
/// worktree untrusted so a later managed launch can safely register it again.
pub fn revoke_codex_managed_project_trust_with_cleanup<T>(
    worktree: &Path,
    config_path: &Path,
    cleanup: impl FnOnce() -> io::Result<T>,
) -> io::Result<T> {
    with_codex_config_lock(config_path, |resolved| {
        let project_path = codex_project_path_for_revocation(worktree)?;
        revoke_codex_managed_project_trust_under_lock(
            &project_path,
            worktree,
            resolved,
            write_text_atomically,
        )?;
        cleanup()
    })
}

fn revoke_codex_managed_project_trust_with_writer(
    worktree: &Path,
    config_path: &Path,
    write_config: impl FnOnce(&Path, &str) -> io::Result<()>,
) -> io::Result<CodexProjectTrustReport> {
    with_codex_config_lock(config_path, |resolved| {
        let project_path = codex_project_path_for_revocation(worktree)?;
        revoke_codex_managed_project_trust_under_lock(
            &project_path,
            worktree,
            resolved,
            write_config,
        )?;
        Ok(CodexProjectTrustReport {
            config_path: config_path.to_path_buf(),
            project_path,
            changed: true,
        })
    })
}

fn codex_project_path_for_revocation(worktree: &Path) -> io::Result<PathBuf> {
    match fs::canonicalize(worktree) {
        Ok(canonical) => Ok(gwt_core::paths::normalize_windows_child_process_path(
            &canonical,
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound && worktree.is_absolute() => {
            // Old registrations used realpaths. Resolve the surviving parent
            // even after the worktree disappears (e.g. /var -> /private/var),
            // then reattach only this worktree's missing suffix.
            let lexical = codex_hook_trust_key_path(worktree)?;
            for ancestor in lexical.ancestors().skip(1) {
                match fs::canonicalize(ancestor) {
                    Ok(parent) => {
                        let suffix = lexical.strip_prefix(ancestor).expect("path ancestor");
                        return Ok(gwt_core::paths::normalize_windows_child_process_path(
                            &parent.join(suffix),
                        ));
                    }
                    Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(error),
                }
            }
            Err(error)
        }
        Err(error) => Err(error),
    }
}

fn revoke_codex_managed_project_trust_under_lock(
    project_path: &Path,
    discovered_worktree: &Path,
    config_path: &Path,
    write_config: impl FnOnce(&Path, &str) -> io::Result<()>,
) -> io::Result<()> {
    let mut root = read_codex_config(config_path)?;
    let root_table = root.as_table_mut().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "Codex config root must be a TOML table",
        )
    })?;
    let revoked_projects = revoke_codex_project_trust_level(root_table, project_path)?;
    let revoked_hooks =
        revoke_codex_worktree_hook_state(root_table, project_path, discovered_worktree)?;
    if revoked_projects + revoked_hooks == 0 {
        return Ok(());
    }

    let rendered = render_codex_config(config_path, &root)?;
    write_config(config_path, &rendered)
}

/// The Codex hooks below `worktree` that a person reviewed: every recorded
/// hook state except the `.codex/hooks.json` entries gwt registers itself
/// (Issue #5767). Codex keys a review by path, so removing the worktree would
/// throw the review away. Sorted `<path>:<event>:<group>:<handler>` keys.
pub fn reviewed_codex_hooks_in_worktree(
    worktree: &Path,
    config_path: &Path,
) -> io::Result<Vec<String>> {
    let config = read_codex_config(config_path)?;
    let Some(state) = config.get("hooks").and_then(|hooks| hooks.get("state")) else {
        return Ok(Vec::new());
    };
    let state = state.as_table().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "Codex config key `hooks.state` must be a TOML table",
        )
    })?;
    let comparable = |path: &Path| {
        let text =
            gwt_core::paths::normalize_windows_child_process_path_text(&path.to_string_lossy());
        if cfg!(windows) {
            PathBuf::from(text.replace('/', "\\").to_lowercase())
        } else {
            PathBuf::from(text)
        }
    };
    let canonical = dunce::canonicalize(worktree)?;
    let roots = [
        comparable(&canonical),
        comparable(&codex_hook_trust_key_path(worktree)?),
    ];
    let mut reviewed: Vec<String> = state
        .keys()
        .filter(|key| {
            let path = comparable(Path::new(key.rsplitn(4, ':').last().unwrap_or(key)));
            roots.iter().any(|root| {
                path.starts_with(root) && path != root.join(".codex").join("hooks.json")
            })
        })
        .cloned()
        .collect();
    reviewed.sort();
    Ok(reviewed)
}

/// Only the explicitly retired worktree's local hooks are reclaimed. Root
/// checkout discovery keys and other worktrees remain intact.
fn revoke_codex_worktree_hook_state(
    root: &mut toml::Table,
    project_path: &Path,
    discovered_worktree: &Path,
) -> io::Result<usize> {
    let Some(hooks) = root.get_mut("hooks") else {
        return Ok(0);
    };
    let hooks = hooks.as_table_mut().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "Codex config key `hooks` must be a TOML table",
        )
    })?;
    let Some(state) = hooks.get_mut("state") else {
        return Ok(0);
    };
    let state = state.as_table_mut().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "Codex config key `hooks.state` must be a TOML table",
        )
    })?;
    let target = project_path
        .join(".codex/hooks.json")
        .to_string_lossy()
        .into_owned();
    let discovered_target =
        codex_hook_trust_key_path(&discovered_worktree.join(".codex/hooks.json"))?
            .to_string_lossy()
            .into_owned();
    let before = state.len();
    state.retain(|key, _| {
        let mut parts = key.rsplitn(4, ':');
        let (Some(handler), Some(group), Some(event), Some(path)) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return true;
        };
        !(handler.parse::<usize>().is_ok()
            && group.parse::<usize>().is_ok()
            && MANAGED_EVENTS.iter().any(|(_, name)| *name == event)
            && (codex_project_keys_equivalent(path, &target)
                || codex_project_keys_equivalent(path, &discovered_target)))
    });
    Ok(before - state.len())
}

fn register_codex_managed_project_trust_with_writer(
    worktree: &Path,
    config_path: &Path,
    write_config: impl FnOnce(&Path, &str) -> io::Result<()>,
) -> io::Result<CodexProjectTrustReport> {
    register_codex_project_trust_with_writer(worktree, &[], config_path, write_config)
}

/// Refuse when a person marked one of `folders`, or a folder above one, as
/// `untrusted`, whatever name they gave the path.
fn refuse_untrusted_origin(root_table: &toml::Table, folders: &[PathBuf]) -> io::Result<()> {
    let Some(projects) = root_table.get("projects").and_then(toml::Value::as_table) else {
        return Ok(());
    };
    let mut judged = folders.to_vec();
    judged.extend(
        folders
            .iter()
            .filter_map(|path| fs::canonicalize(path).ok()),
    );
    for (key, project) in projects {
        if project.get("trust_level").and_then(toml::Value::as_str) != Some("untrusted") {
            continue;
        }
        let real = fs::canonicalize(key).ok();
        let covers = |folder: &Path| {
            let folder = gwt_core::paths::normalize_windows_child_process_path(folder);
            real.as_deref().is_some_and(|real| {
                gwt_core::paths::normalize_windows_child_process_path(real) == folder
            }) || folder
                .to_str()
                .is_some_and(|folder| codex_project_keys_equivalent(key, folder))
        };
        if judged.iter().any(|folder| folder.ancestors().any(covers)) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("the folder this worktree was made from is explicitly untrusted: `{key}`"),
            ));
        }
    }
    Ok(())
}

fn register_codex_project_trust_with_writer(
    worktree: &Path,
    made_from: &[PathBuf],
    config_path: &Path,
    write_config: impl FnOnce(&Path, &str) -> io::Result<()>,
) -> io::Result<CodexProjectTrustReport> {
    let (project_path, changed) = update_codex_config_with_writer(
        config_path,
        |root_table| {
            refuse_untrusted_origin(root_table, made_from)?;
            let canonical_worktree = fs::canonicalize(worktree)?;
            let project_path =
                gwt_core::paths::normalize_windows_child_process_path(&canonical_worktree);
            let changed = ensure_codex_project_trust_level(root_table, &project_path)?;
            Ok((project_path, changed))
        },
        write_config,
    )?;

    Ok(CodexProjectTrustReport {
        config_path: config_path.to_path_buf(),
        project_path,
        changed,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExistingCodexProjectTrust {
    Missing,
    Trusted,
}

/// Returns whether it was not `trusted` before.
fn ensure_codex_project_trust_level(
    root_table: &mut toml::Table,
    project_path: &Path,
) -> io::Result<bool> {
    let project_key = project_path.to_str().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "gwt-managed Codex worktree path is not valid UTF-8: {}",
                project_path.display()
            ),
        )
    })?;

    let projects = match root_table.get("projects") {
        Some(toml::Value::Table(projects)) => Some(projects),
        Some(_) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Codex config key `projects` must be a TOML table",
            ));
        }
        None => None,
    };
    let mut equivalent_count = 0usize;
    let mut exact_key_exists = false;
    let mut observed_trust: Option<ExistingCodexProjectTrust> = None;

    if let Some(projects) = projects {
        for (key, value) in projects {
            if !codex_project_keys_equivalent(key, project_key) {
                continue;
            }
            equivalent_count += 1;
            exact_key_exists |= key == project_key;

            let project = value.as_table().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("Codex project alias `{key}` must be a TOML table"),
                )
            })?;
            let trust = match project.get("trust_level") {
                Some(toml::Value::String(level)) if level == "untrusted" => {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        format!(
                            "gwt-managed Codex worktree is explicitly untrusted through alias `{key}`"
                        ),
                    ));
                }
                Some(toml::Value::String(level)) if level == "trusted" => {
                    ExistingCodexProjectTrust::Trusted
                }
                Some(toml::Value::String(level)) => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!(
                            "Codex project trust level for alias `{key}` is unsupported: {level}"
                        ),
                    ));
                }
                Some(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("Codex project trust level for alias `{key}` must be a string"),
                    ));
                }
                None => ExistingCodexProjectTrust::Missing,
            };
            if observed_trust.is_some_and(|observed| observed != trust) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "Codex project trust has conflicting aliases for {}",
                        project_path.display()
                    ),
                ));
            }
            observed_trust = Some(trust);
        }
    }

    if observed_trust == Some(ExistingCodexProjectTrust::Missing)
        && (!exact_key_exists || equivalent_count > 1)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "Codex project trust has conflicting aliases for {}",
                project_path.display()
            ),
        ));
    }

    let projects = ensure_child_table(root_table, "projects")?;
    let project = ensure_child_table(projects, project_key)?;
    project.insert(
        "trust_level".to_string(),
        toml::Value::String("trusted".to_string()),
    );
    Ok(observed_trust != Some(ExistingCodexProjectTrust::Trusted))
}

fn revoke_codex_project_trust_level(
    root_table: &mut toml::Table,
    project_path: &Path,
) -> io::Result<usize> {
    let project_key = project_path.to_str().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "gwt-managed Codex worktree path is not valid UTF-8: {}",
                project_path.display()
            ),
        )
    })?;
    let Some(projects) = root_table.get_mut("projects") else {
        return Ok(0);
    };
    let projects = projects.as_table_mut().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "Codex config key `projects` must be a TOML table",
        )
    })?;

    // Validate every equivalent alias before mutating any of them. A malformed
    // alias therefore fails closed without producing a partly edited document.
    let mut trusted_keys = Vec::new();
    for (key, value) in projects.iter() {
        if !codex_project_keys_equivalent(key, project_key) {
            continue;
        }
        let project = value.as_table().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Codex project alias `{key}` must be a TOML table"),
            )
        })?;
        match project.get("trust_level") {
            Some(toml::Value::String(level)) if level == "trusted" => {
                trusted_keys.push(key.clone());
            }
            Some(toml::Value::String(_)) | None => {}
            Some(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("Codex project trust level for alias `{key}` must be a string"),
                ));
            }
        }
    }

    let removed = trusted_keys.len();
    for key in trusted_keys {
        let remove_project = {
            let project = projects
                .get_mut(&key)
                .and_then(toml::Value::as_table_mut)
                .expect("validated Codex project table remains present");
            project.remove("trust_level");
            project.is_empty()
        };
        if remove_project {
            projects.remove(&key);
        }
    }
    Ok(removed)
}

fn codex_project_keys_equivalent(candidate: &str, project_key: &str) -> bool {
    let normalized_candidate =
        gwt_core::paths::normalize_windows_child_process_path_text(candidate);
    if normalized_candidate == project_key {
        return true;
    }

    match (
        normalized_windows_project_identity(candidate),
        normalized_windows_project_identity(project_key),
    ) {
        (Some(candidate), Some(project)) => candidate == project,
        _ => false,
    }
}

fn normalized_windows_project_identity(value: &str) -> Option<String> {
    const POWERSHELL_FILE_SYSTEM_PROVIDER_PREFIX: &str = r"Microsoft.PowerShell.Core\FileSystem::";

    let value = strip_ascii_prefix_ignore_case(value, POWERSHELL_FILE_SYSTEM_PROVIDER_PREFIX)
        .unwrap_or(value);
    let mut normalized = value.replace('\\', "/");
    if let Some(rest) = strip_ascii_prefix_ignore_case(&normalized, "//?/UNC/") {
        normalized = format!("//{rest}");
    } else if let Some(rest) = strip_ascii_prefix_ignore_case(&normalized, "//?/") {
        normalized = rest.to_string();
    }

    let (prefix, remainder, protected_components) =
        if let Some(unc_path) = normalized.strip_prefix("//") {
            let components = unc_path
                .split('/')
                .filter(|component| !component.is_empty())
                .collect::<Vec<_>>();
            if components.len() < 2 {
                return None;
            }
            (
                format!(
                    "//{}/{}",
                    components[0].to_lowercase(),
                    components[1].to_lowercase()
                ),
                components[2..].to_vec(),
                0,
            )
        } else {
            let bytes = normalized.as_bytes();
            if bytes.len() < 3
                || !bytes[0].is_ascii_alphabetic()
                || bytes[1] != b':'
                || bytes[2] != b'/'
            {
                return None;
            }
            (
                normalized[..2].to_ascii_lowercase(),
                normalized[3..]
                    .split('/')
                    .filter(|component| !component.is_empty())
                    .collect::<Vec<_>>(),
                0,
            )
        };

    let mut components = Vec::new();
    for component in remainder {
        match component {
            "." => {}
            ".." if components.len() > protected_components => {
                components.pop();
            }
            ".." => return None,
            component => components.push(component.to_lowercase()),
        }
    }

    if components.is_empty() {
        Some(format!("{prefix}/"))
    } else {
        Some(format!("{prefix}/{}", components.join("/")))
    }
}

fn strip_ascii_prefix_ignore_case<'a>(value: &'a str, prefix: &str) -> Option<&'a str> {
    let candidate = value.get(..prefix.len())?;
    candidate
        .eq_ignore_ascii_case(prefix)
        .then(|| &value[prefix.len()..])
}

fn update_codex_config_with_writer<T>(
    config_path: &Path,
    update: impl FnOnce(&mut toml::Table) -> io::Result<T>,
    write_config: impl FnOnce(&Path, &str) -> io::Result<()>,
) -> io::Result<T> {
    with_codex_config_lock(config_path, |resolved| {
        let mut root = read_codex_config(resolved)?;
        let root_table = root.as_table_mut().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "Codex config root must be a TOML table",
            )
        })?;
        let result = update(root_table)?;

        let rendered = render_codex_config(resolved, &root)?;
        write_config(resolved, &rendered)?;
        Ok(result)
    })
}

#[cfg(test)]
fn command_hook_trusted_hash_for_test(
    event_name_snake: &str,
    matcher: &str,
    command: &str,
) -> String {
    command_hook_trusted_hash(event_name_snake, matcher, command)
}

/// Run one read-modify-write of the Codex config under a cross-process lock.
///
/// Issue #4071: `$CODEX_HOME/config.toml` is a single file shared by every
/// Codex agent on the machine — every gwt launch across every project, plus
/// manual `codex` sessions gwt does not manage. Registration reads the whole
/// file, mutates it, and writes it back, so two concurrent launches that both
/// read the pre-write bytes each serialize their own copy and the later writer
/// silently drops the earlier one's entries. That is how a burst of launches
/// left freshly registered worktrees untrusted (Codex then stops on `Hooks
/// need review`) and how 6,444 hand-added `enabled = true` rows disappeared on
/// the next launch.
///
/// The lock lives on a sibling `<config>.gwt-lock` file rather than on the
/// config itself, because the write publishes through `rename` and would
/// otherwise replace the very inode the lock is held on. It is advisory, so it
/// only serializes gwt against gwt; the atomic rename keeps every other reader
/// from ever seeing a half-written file.
pub(crate) fn with_codex_config_lock<T>(
    config_path: &Path,
    body: impl FnOnce(&Path) -> io::Result<T>,
) -> io::Result<T> {
    // Paths come from CODEX_HOME / OS home, not gwt_home, so tests need their own guard.
    gwt_config::home::assert_test_path(config_path);
    let shared_path = managed_shared_codex_config(config_path)?;
    let config_path = shared_path.as_deref().unwrap_or(config_path);
    gwt_config::home::assert_test_path(config_path);
    if let Some(parent) = config_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let lock_path = codex_config_lock_path(config_path);
    let lock = fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)?;

    let deadline = Instant::now() + CODEX_CONFIG_LOCK_TIMEOUT;
    loop {
        match lock.try_lock_exclusive() {
            Ok(()) => break,
            Err(error) if Instant::now() >= deadline => {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!(
                        "timed out after {}s waiting for the Codex config lock {}: {error}",
                        CODEX_CONFIG_LOCK_TIMEOUT.as_secs(),
                        lock_path.display()
                    ),
                ));
            }
            Err(_) => {
                #[cfg(test)]
                notify_config_lock_contention();
                std::thread::sleep(CODEX_CONFIG_LOCK_POLL_INTERVAL);
            }
        }
    }

    let result = body(config_path);
    let _ = FileExt::unlock(&lock);
    result
}

#[cfg(test)]
thread_local! {
    /// Called once when this thread first finds the config lock held, so a
    /// test can wait for the contention itself instead of for elapsed time.
    static TEST_CONFIG_LOCK_CONTENTION: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn notify_config_lock_contention() {
    let observer = TEST_CONFIG_LOCK_CONTENTION.with(|observer| observer.borrow_mut().take());
    if let Some(observer) = observer {
        observer();
    }
}

/// Resolve only the sharing link created for a gwt-managed Codex account.
/// Other symlinks remain subject to the normal managed-asset write guard.
fn managed_shared_codex_config(config_path: &Path) -> io::Result<Option<PathBuf>> {
    let Some(account) = config_path
        .parent()
        .filter(|_| config_path.ends_with("config.toml"))
    else {
        return Ok(None);
    };
    let Ok(link_target) = fs::read_link(config_path) else {
        return Ok(None);
    };
    let Some(home) = gwt_config::home::user_home().and_then(|path| dunce::canonicalize(path).ok())
    else {
        return Ok(None);
    };
    let default = home.join(".codex/config.toml");
    let accounts = home.join(".gwt/accounts/codex");
    if dunce::simplified(&link_target) != default
        || !dunce::canonicalize(account)
            .is_ok_and(|account| account.parent() == Some(accounts.as_path()))
    {
        return Ok(None);
    }
    ensure_safe_mutation(account, AssetRoute::Write)?;
    ensure_safe_mutation(&default, AssetRoute::Write)?;
    Ok(Some(default))
}

fn codex_config_lock_path(config_path: &Path) -> PathBuf {
    let mut name = config_path
        .file_name()
        .map_or_else(|| OsString::from("config.toml"), OsString::from);
    name.push(".gwt-lock");
    config_path.with_file_name(name)
}

pub(crate) fn read_codex_config(path: &Path) -> io::Result<toml::Value> {
    if !path.exists() {
        return Ok(toml::Value::Table(toml::Table::new()));
    }

    let content = fs::read_to_string(path)?;
    if content.trim().is_empty() {
        return Ok(toml::Value::Table(toml::Table::new()));
    }

    toml::from_str::<toml::Value>(&content).map_err(|err| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Codex config TOML parse failed: {err}"),
        )
    })
}

pub(crate) fn ensure_child_table<'a>(
    table: &'a mut toml::Table,
    key: &str,
) -> io::Result<&'a mut toml::Table> {
    if !table.contains_key(key) {
        table.insert(key.to_string(), toml::Value::Table(toml::Table::new()));
    }

    table
        .get_mut(key)
        .and_then(toml::Value::as_table_mut)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Codex config key `{key}` must be a TOML table"),
            )
        })
}

fn enable_hook_unless_explicitly_disabled(hook_state: &mut toml::Table) {
    if hook_state.get("enabled").and_then(toml::Value::as_bool) == Some(false) {
        return;
    }
    hook_state.insert("enabled".to_string(), toml::Value::Boolean(true));
}

fn hook_key(
    key_source: &Path,
    event_name: &str,
    group_index: usize,
    handler_index: usize,
) -> String {
    format!(
        "{}:{event_name}:{group_index}:{handler_index}",
        key_source.display()
    )
}

#[cfg(test)]
fn command_hook_trusted_hash(event_name_snake: &str, matcher: &str, command: &str) -> String {
    command_hook_identity_hash(
        event_name_snake,
        matcher,
        json!({"command":command}).as_object().unwrap(),
    )
    .unwrap()
}

fn command_hook_identity_hash(
    event_name_snake: &str,
    matcher: &str,
    hook: &serde_json::Map<String, Value>,
) -> io::Result<String> {
    // Codex 0.159.2 hooks/list normalizes the handler before hashing. Deserialize
    // the same typed options so invalid values cannot silently acquire trust.
    #[derive(serde::Deserialize)]
    struct CommandOptions {
        command: String,
        timeout: Option<u64>,
        #[serde(default, rename = "async")]
        asynchronous: bool,
        #[serde(rename = "statusMessage")]
        status_message: Option<String>,
        #[serde(rename = "additionalContextLimit")]
        additional_context_limit: Option<usize>,
    }
    let options: CommandOptions =
        serde_json::from_value(Value::Object(hook.clone())).map_err(|err| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Invalid Codex command hook: {err}"),
            )
        })?;
    let mut normalized = json!({
        "async": options.asynchronous,
        "command": options.command,
        "timeout": options.timeout.unwrap_or(CODEX_DEFAULT_COMMAND_TIMEOUT_SECONDS).max(1),
        "type": "command"
    });
    if let Some(status) = options.status_message {
        normalized["statusMessage"] = json!(status);
    }
    if event_name_snake != "stop" {
        if let Some(limit) = options
            .additional_context_limit
            .filter(|limit| *limit != 2500)
        {
            normalized["additionalContextLimit"] = json!(limit);
        }
    }
    let mut identity = json!({"event_name": event_name_snake, "hooks": [normalized]});
    if codex_trust_identity_uses_matcher(event_name_snake) {
        identity
            .as_object_mut()
            .expect("Codex hook trust identity must be an object")
            .insert("matcher".to_string(), Value::String(matcher.to_string()));
    }
    sort_json_objects(&mut identity);
    let bytes = serde_json::to_vec(&identity).expect("serialize Codex hook trust identity");
    let digest = Sha256::digest(bytes);
    Ok(format!("sha256:{digest:x}"))
}

fn codex_trust_identity_uses_matcher(event_name_snake: &str) -> bool {
    matches!(
        event_name_snake,
        "pre_tool_use"
            | "permission_request"
            | "post_tool_use"
            | "pre_compact"
            | "post_compact"
            | "session_start"
    )
}

fn sort_json_objects(value: &mut Value) {
    match value {
        Value::Array(items) => {
            for item in items {
                sort_json_objects(item);
            }
        }
        Value::Object(map) => {
            let mut sorted = std::mem::take(map).into_iter().collect::<Vec<_>>();
            sorted.sort_by(|(left, _), (right, _)| left.cmp(right));
            for (key, mut child) in sorted {
                sort_json_objects(&mut child);
                map.insert(key, child);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

/// A hook gwt may pre-trust on the user's behalf: either a generated managed
/// event command, or the repo-owned `gwt-self-improvement-stop` Stop hook that
/// this repository used to ship as tracked content and that older worktrees
/// still carry. Both are matched against the exact strings gwt itself emits —
/// never by shape — so a tampered command or a swapped binary path is still
/// left for Codex's `/hooks` review.
fn is_trusted_gwt_hook_command(
    command: &str,
    event_json_name: &str,
    event_snake_name: &str,
    expected_gwt_bin: Option<&str>,
) -> bool {
    is_generated_gwt_event_command(command, event_json_name, expected_gwt_bin)
        || (event_snake_name == "stop"
            && codex_self_improvement_stop_hook_commands()
                .iter()
                .any(|expected| expected == command))
}

/// Does this command *dispatch* one of gwt's own hook transports? Used only to
/// decide whether an untrusted hook is gwt's problem (Issue #3967 AC-4) or the
/// user's own hook, which gwt must not vouch for either way.
///
/// The transport marker has to sit where an argument list begins — directly
/// after a token that names the gwt binary. A bare substring test would let a
/// user hook that merely quotes the token (`echo ' hook event '`) abort every
/// Codex launch in the worktree, and this answer gates a launch failure.
/// Tampered invocations (`'/tmp/attacker/gwtd' hook event Stop`) still count:
/// they are gwt hooks that gwt refuses to vouch for, which is exactly what the
/// caller must surface.
fn is_gwt_hook_transport_command(command: &str) -> bool {
    // A suffix invalidates trust, but must not hide the gwt dispatch from
    // diagnostics. Exact trust still compares the entire command.
    let decoded = command
        .strip_prefix(POWERSHELL_ENCODED_COMMAND_PREFIX)
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|payload| {
            decode_powershell_encoded_command(&format!(
                "{POWERSHELL_ENCODED_COMMAND_PREFIX}{payload}"
            ))
        });
    let command = decoded.as_deref().unwrap_or(command);
    if crate::settings_local::prints_hook_example(command) {
        return false;
    }
    GWT_HOOK_TRANSPORT_MARKERS.iter().any(|marker| {
        command.match_indices(marker).any(|(index, _)| {
            command[..index]
                .split_whitespace()
                .next_back()
                .is_some_and(references_gwt_hook_binary)
        })
    })
}

fn references_gwt_hook_binary(token: &str) -> bool {
    let token = token.trim_matches(|character| matches!(character, '\'' | '"' | '&'));
    token.ends_with("gwtd")
        || token.ends_with("gwtd.exe")
        || token.ends_with("gwtctl")
        || token.ends_with("$gwt_bin")
        || token.ends_with("$gwtBin")
}

fn is_generated_gwt_event_command(
    command: &str,
    event_json_name: &str,
    expected_gwt_bin: Option<&str>,
) -> bool {
    expected_generated_gwt_event_commands(event_json_name, expected_gwt_bin)
        .iter()
        // Existing portable hooks use the canonical fallback even when this
        // install now generates an absolute fallback. Recognize only the exact
        // generated wrapper and hash its actual command, never a rewritten one.
        .chain(
            codex_event_hook_commands_with_bin(crate::CANONICAL_HOOK_BIN, event_json_name).iter(),
        )
        .any(|expected| expected == command)
}

fn expected_generated_gwt_event_commands(
    event_json_name: &str,
    expected_gwt_bin: Option<&str>,
) -> Vec<String> {
    expected_gwt_bin.map_or_else(
        || codex_event_hook_commands(event_json_name),
        |bin| codex_event_hook_commands_with_bin(bin, event_json_name),
    )
}

#[cfg(test)]
mod tests {
    use std::{
        fs::{self, OpenOptions},
        sync::mpsc,
        thread,
    };

    use fs2::FileExt;
    use gwt_core::test_support::recv_event;
    use serde_json::{json, Value};

    use super::*;
    use crate::{
        generate_codex_hooks, generate_codex_hooks_for_mode,
        settings_local::codex_event_hook_commands_with_bin, CodexHookDiscoveryMode,
    };

    /// Report on `contended` when the calling thread first finds the Codex
    /// config lock held by someone else.
    fn report_config_lock_contention(contended: mpsc::Sender<()>) {
        TEST_CONFIG_LOCK_CONTENTION.with(|observer| {
            observer.replace(Some(Box::new(move || contended.send(()).unwrap())));
        });
    }

    /// Wait until `waiters` threads have found the config lock held.
    #[track_caller]
    fn wait_for_config_lock_contention(contended: &mpsc::Receiver<()>, waiters: usize) {
        for _ in 0..waiters {
            recv_event(contended, "a writer to find the config lock held");
        }
    }

    /// A writer waiting on the held config lock has not produced a result.
    #[track_caller]
    fn assert_no_result_while_locked<T>(result: &mpsc::Receiver<T>) {
        assert!(
            matches!(result.try_recv(), Err(mpsc::TryRecvError::Empty)),
            "no writer may finish while the config lock is held"
        );
    }

    #[test]
    fn command_hook_hash_matches_codex_for_known_post_tool_use_fixture() {
        let command = "'/Applications/GWT.app/Contents/MacOS/gwtd' hook event PostToolUse";

        let trusted_hash = command_hook_trusted_hash_for_test("post_tool_use", "*", command);

        assert_eq!(
            trusted_hash,
            "sha256:9c3ce103f03f0b27a28bc4a30883f7e98a80b5df566b4572fcbb2955ebf5ba62"
        );
    }

    #[test]
    fn command_hook_hash_omits_codex_ignored_matchers_for_prompt_and_stop() {
        let user_prompt_command =
            "gwt_bin=\"${GWT_BIN_PATH:-/Applications/GWT.app/Contents/MacOS/gwtd}\"; \"$gwt_bin\" hook event UserPromptSubmit";
        let stop_command =
            "gwt_bin=\"${GWT_BIN_PATH:-/Applications/GWT.app/Contents/MacOS/gwtd}\"; \"$gwt_bin\" hook event Stop";

        assert_eq!(
            command_hook_trusted_hash_for_test("user_prompt_submit", "*", user_prompt_command),
            "sha256:1a86ba6796c5b5bf1601fd1af1d6094846287ec85e9f1ad4d39335c6b306e2fa"
        );
        assert_eq!(
            command_hook_trusted_hash_for_test("stop", "*", stop_command),
            "sha256:984e12cd30ef54cf4c63af8aabce1849705e5de09c70d039367ba68de9760389"
        );
    }

    #[test]
    fn handler_identity_matches_codex_0159_options_and_rejects_invalid_types() {
        // Captured from Codex 0.159.2 app-server hooks/list, without launching a model.
        let fixtures = [
            (
                json!({"command":"true","timeout":42}),
                "774a01f0c374cb16288af84a050358ed711c99a331643c830c55bb969e421d06",
            ),
            (
                json!({"command":"true","async":true}),
                "f3f744a6259cacc2278e16d595288abb3acef1cb96b3d55dca8e7332a599fbb8",
            ),
            (
                json!({"command":"true","statusMessage":"hi"}),
                "ffeccd16db2a0a5b4ad1cbfb7074099237d6930be45de8f3f5493f93473886b3",
            ),
            (
                json!({"command":"true","additionalContextLimit":42}),
                "a651d31bf50e53afa171ce9daa4efe954704eba5eb203557de7e0cb731feca3d",
            ),
            (
                json!({"command":"true","timeout":0}),
                "4af5d66026bcd05922f98fa83a9538165535f0f1ad37a02bd20eaef95a12e048",
            ),
            (
                json!({"command":"true","additionalContextLimit":2500}),
                "e1464e7f828398397ceee34c3fdc46771ad74a893028d6922c36e09603dbde79",
            ),
        ];
        for (hook, hash) in fixtures {
            assert_eq!(
                command_hook_identity_hash("post_tool_use", "*", hook.as_object().unwrap())
                    .unwrap(),
                format!("sha256:{hash}")
            );
        }
        // From 0.145.0 and 0.180.0; 0.144.0 does not count the limit in.
        let start = json!({"command":"true", "additionalContextLimit":10_000});
        assert_eq!(
            command_hook_identity_hash("session_start", "*", start.as_object().unwrap()).unwrap(),
            "sha256:15830e6a5cc97f5d4c15e6b70d16eb162eab26349e4e943b22373efdfa3e1a99"
        );
        for hook in [
            json!({"command":"true","async":null}),
            json!({"command":"true","timeout":-1}),
            json!({"command":"true","statusMessage":false}),
            json!({"command":"true","additionalContextLimit":-1}),
        ] {
            assert!(
                command_hook_identity_hash("post_tool_use", "*", hook.as_object().unwrap())
                    .is_err(),
                "{hook}"
            );
        }
        let stop = json!({"command":"true", "additionalContextLimit":42});
        assert_eq!(
            command_hook_identity_hash("stop", "*", stop.as_object().unwrap()).unwrap(),
            "sha256:2ba34c7a02841fada06b868a093d041fd3d9de81883c789a321916b0aa118851"
        );
    }

    #[test]
    fn registration_refreshes_hash_when_handler_options_change() {
        let dir = worktree_with_generated_hooks();
        let config = dir.path().join("config.toml");
        let before = register_codex_managed_hook_trust(dir.path(), &config).unwrap();
        let path = dir.path().join(".codex/hooks.json");
        let mut root: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        root["hooks"]["PostToolUse"][0]["hooks"][0]["timeout"] = json!(42);
        fs::write(&path, serde_json::to_string(&root).unwrap()).unwrap();
        let after = register_codex_managed_hook_trust(dir.path(), &config).unwrap();
        let old = before
            .trusted_entries
            .iter()
            .find(|entry| entry.key.contains(":post_tool_use:"))
            .unwrap();
        let new = after
            .trusted_entries
            .iter()
            .find(|entry| entry.key == old.key)
            .unwrap();
        assert_ne!(old.trusted_hash, new.trusted_hash);
        assert_eq!(
            trust_state(&config)[&new.key]["trusted_hash"].as_str(),
            Some(new.trusted_hash.as_str())
        );
    }

    #[cfg(unix)]
    #[test]
    fn registration_keeps_the_discovered_symlink_path_in_codex_keys() {
        let dir = tempfile::tempdir().unwrap();
        let actual = dir.path().join("actual");
        let alias = dir.path().join("alias");
        fs::create_dir_all(actual.join(".git")).unwrap();
        std::os::unix::fs::symlink(&actual, &alias).unwrap();
        generate_codex_hooks(&alias).unwrap();
        let config = dir.path().join("config.toml");
        let report = register_codex_managed_hook_trust(&alias, &config).unwrap();
        let prefix = format!("{}:", alias.join(".codex/hooks.json").display());
        assert!(
            report
                .trusted_entries
                .iter()
                .all(|entry| entry.key.starts_with(&prefix)),
            "{report:?}"
        );
        revoke_codex_managed_project_trust(&alias, &config).unwrap();
        assert!(trust_state(&config).is_empty());
    }

    #[test]
    fn review_error_reports_expected_and_stored_hash_for_the_key() {
        let dir = worktree_with_generated_hooks();
        let config = dir.path().join("config.toml");
        let before = register_codex_managed_hook_trust(dir.path(), &config).unwrap();
        let old = before
            .trusted_entries
            .iter()
            .find(|entry| entry.key.contains(":stop:"))
            .unwrap();
        tamper_managed_hook_commands(&dir.path().join(".codex/hooks.json"), &["Stop"]);
        let report = register_codex_managed_hook_trust(dir.path(), &config).unwrap();
        let reason = report.hooks_need_review_reason().unwrap();
        assert!(reason.contains(&old.key));
        assert!(reason.contains("expected_hash=sha256:"), "{reason}");
        assert!(
            reason.contains(&format!("stored_hash={}", old.trusted_hash)),
            "{reason}"
        );
    }

    #[test]
    fn missing_worktree_revocation_reclaims_only_its_hook_entries() {
        let dir = tempfile::tempdir().unwrap();
        let gone = worktree_with_generated_hooks();
        let live = worktree_with_generated_hooks();
        let config = dir.path().join("config.toml");
        let removed = register_codex_managed_hook_trust(gone.path(), &config).unwrap();
        let retained = register_codex_managed_hook_trust(live.path(), &config).unwrap();
        let path = gone.path().to_path_buf();
        gone.close().unwrap();
        revoke_codex_managed_project_trust(&path, &config).unwrap();
        let state = trust_state(&config);
        for entry in removed.trusted_entries {
            assert!(
                !state.contains_key(&entry.key),
                "stale entry: {}",
                entry.key
            );
        }
        for entry in retained.trusted_entries {
            assert_eq!(
                state[&entry.key]["trusted_hash"].as_str(),
                Some(entry.trusted_hash.as_str())
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn missing_worktree_revocation_reclaims_legacy_keys_through_a_parent_alias() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("actual");
        let alias = dir.path().join("alias");
        let worktree = alias.join("worktree");
        fs::create_dir_all(parent.join("worktree")).unwrap();
        std::os::unix::fs::symlink(&parent, &alias).unwrap();
        let config = dir.path().join("config.toml");
        generate_codex_hooks(&worktree).unwrap();
        let legacy = fs::canonicalize(&worktree).unwrap();
        register_codex_managed_hook_trust(&legacy, &config).unwrap();
        register_codex_managed_hook_trust(&worktree, &config).unwrap();
        assert_eq!(trust_state(&config).len(), 10);
        fs::remove_dir_all(parent.join("worktree")).unwrap();
        revoke_codex_managed_project_trust(&worktree, &config).unwrap();
        assert!(trust_state(&config).is_empty());
    }

    #[test]
    fn garbage_collection_keeps_live_state_and_does_not_rewrite_a_noop() {
        let dir = tempfile::tempdir().unwrap();
        let live = worktree_with_generated_hooks();
        let config = dir.path().join("config.toml");
        register_codex_managed_hook_trust(live.path(), &config).unwrap();
        let contents = format!("# user comment\n{}", fs::read_to_string(&config).unwrap());
        fs::write(&config, &contents).unwrap();

        assert_eq!(
            garbage_collect_codex_managed_hook_trust(&config, None).unwrap(),
            0
        );
        assert_eq!(fs::read_to_string(&config).unwrap(), contents);
        let absent = dir.path().join("absent/config.toml");
        assert_eq!(
            garbage_collect_codex_managed_hook_trust(&absent, None).unwrap(),
            0
        );
        assert!(!absent.parent().unwrap().exists());
    }

    #[test]
    fn shared_config_writes_panic_before_unisolated_test_io() {
        // SPEC #5082 AC-22: an inherited CODEX_HOME must not reach the real trust config.
        let config = Path::new("/__gwt_protected_test_home__/.codex/config.toml");
        let worktree = tempfile::tempdir().unwrap();
        assert!(std::panic::catch_unwind(|| {
            let _ = with_codex_config_lock(config, |_| -> io::Result<()> {
                panic!("body must not run for an unisolated config")
            });
        })
        .is_err());
        assert!(std::panic::catch_unwind(|| {
            let _ = register_codex_managed_project_trust(worktree.path(), config);
        })
        .is_err());
        assert!(!config.parent().unwrap().exists());
    }

    #[test]
    fn garbage_collection_and_registration_share_the_config_lock() {
        let dir = tempfile::tempdir().unwrap();
        let gone = worktree_with_generated_hooks();
        let live = worktree_with_generated_hooks();
        let launch = worktree_with_generated_hooks();
        let config = dir.path().join("config.toml");
        let gone_entries = register_codex_managed_hook_trust(gone.path(), &config)
            .unwrap()
            .trusted_entries;
        let live_entries = register_codex_managed_hook_trust(live.path(), &config)
            .unwrap()
            .trusted_entries;
        gone.close().unwrap();
        let (locked_tx, locked_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let gc_config = config.clone();
        let gc = thread::spawn(move || {
            garbage_collect_codex_managed_hook_trust_with_writer(&gc_config, None, |path, text| {
                locked_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                write_text_atomically(path, text)
            })
            .unwrap()
        });
        locked_rx.recv().unwrap();
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .open(codex_config_lock_path(&config))
            .unwrap();
        let lock_result = lock.try_lock_exclusive();
        if lock_result.is_ok() {
            FileExt::unlock(&lock).unwrap();
        }
        let (started_tx, started_rx) = mpsc::channel();
        let launch_config = config.clone();
        let registrar = thread::spawn(move || {
            started_tx.send(()).unwrap();
            register_codex_managed_hook_trust(launch.path(), &launch_config).unwrap()
        });
        started_rx.recv().unwrap();
        release_tx.send(()).unwrap();
        assert_eq!(gc.join().unwrap(), gone_entries.len());
        let launched = registrar.join().unwrap();
        assert!(
            lock_result.is_err(),
            "GC must hold config.toml.gwt-lock through publication"
        );
        let state = trust_state(&config);
        assert_eq!(
            state.len(),
            live_entries.len() + launched.trusted_entries.len()
        );
        for entry in live_entries.into_iter().chain(launched.trusted_entries) {
            assert_eq!(
                state[&entry.key]["trusted_hash"].as_str(),
                Some(entry.trusted_hash.as_str())
            );
        }
        for entry in gone_entries {
            assert!(!state.contains_key(&entry.key));
        }
    }

    #[test]
    fn registration_reclaims_missing_managed_hooks_and_preserves_live_and_unknown_state() {
        let dir = tempfile::tempdir().unwrap();
        let gone = worktree_with_generated_hooks();
        let live = worktree_with_generated_hooks();
        let config = dir.path().join("config.toml");
        let removed = register_codex_managed_hook_trust(gone.path(), &config).unwrap();
        let unknown_key = format!(
            "{}:stop:0:0",
            dir.path().join("unmanaged/.codex/hooks.json").display()
        );
        let mut root = read_codex_config(&config).unwrap();
        root["hooks"]["state"].as_table_mut().unwrap().insert(
            unknown_key.clone(),
            toml::Value::Table(toml::Table::from_iter([
                ("enabled".into(), toml::Value::Boolean(false)),
                (
                    "trusted_hash".into(),
                    toml::Value::String("sha256:user-owned".into()),
                ),
            ])),
        );
        fs::write(&config, toml::to_string(&root).unwrap()).unwrap();
        gone.close().unwrap();

        let retained = register_codex_managed_hook_trust(live.path(), &config).unwrap();

        let state = trust_state(&config);
        assert_eq!(state.len(), retained.trusted_entries.len() + 1);
        for entry in removed.trusted_entries {
            assert!(
                !state.contains_key(&entry.key),
                "stale entry: {}",
                entry.key
            );
        }
        for entry in retained.trusted_entries {
            assert_eq!(
                state[&entry.key]["trusted_hash"].as_str(),
                Some(entry.trusted_hash.as_str())
            );
        }
        assert_eq!(
            state[&unknown_key]["trusted_hash"].as_str(),
            Some("sha256:user-owned")
        );
        assert_eq!(state[&unknown_key]["enabled"].as_bool(), Some(false));
    }

    #[test]
    fn registration_matches_with_ten_thousand_existing_entries() {
        let dir = worktree_with_generated_hooks();
        let config = dir.path().join("config.toml");
        let state: toml::Table = (0..10_000)
            .map(|index| {
                (
                    format!("/other/{index}/.codex/hooks.json:stop:0:0"),
                    toml::Value::Table(toml::Table::from_iter([
                        ("enabled".into(), toml::Value::Boolean(false)),
                        (
                            "trusted_hash".into(),
                            toml::Value::String("sha256:unrelated".into()),
                        ),
                    ])),
                )
            })
            .collect();
        fs::write(
            &config,
            toml::to_string(&json!({"hooks": {"state": state.clone()}})).unwrap(),
        )
        .unwrap();
        let report = register_codex_managed_hook_trust(dir.path(), &config).unwrap();
        let actual = trust_state(&config);
        assert_eq!(actual.len(), 10_005);
        for (key, value) in state {
            assert_eq!(actual[&key], value);
        }
        for entry in report.trusted_entries {
            assert_eq!(
                actual[&entry.key]["trusted_hash"].as_str(),
                Some(entry.trusted_hash.as_str())
            );
        }
        assert!(report.untrusted_gwt_hooks.is_empty());
    }

    #[test]
    fn generated_codex_hooks_produce_five_trust_entries() {
        let dir = tempfile::tempdir().unwrap();
        generate_codex_hooks(dir.path()).unwrap();
        let hooks_path = codex_hook_trust_key_path(&dir.path().join(".codex/hooks.json")).unwrap();

        let entries = collect_codex_managed_hook_trust_entries(dir.path()).unwrap();

        assert_eq!(
            entries.len(),
            5,
            "expected one trust entry per managed event"
        );
        for event_name in [
            "session_start",
            "user_prompt_submit",
            "pre_tool_use",
            "post_tool_use",
            "stop",
        ] {
            let expected_key = format!("{}:{event_name}:0:0", hooks_path.display());
            let entry = entries
                .iter()
                .find(|entry| entry.key == expected_key)
                .unwrap_or_else(|| panic!("missing trust key {expected_key}; got {entries:?}"));
            assert!(
                entry.trusted_hash.starts_with("sha256:"),
                "trusted hash must use Codex sha256 prefix"
            );
        }
    }

    #[test]
    fn managed_project_trust_registers_only_the_exact_canonical_worktree() {
        let dir = tempfile::tempdir().unwrap();
        let worktree = dir.path().join("managed-worktree");
        let sibling = dir.path().join("sibling-worktree");
        fs::create_dir_all(&worktree).unwrap();
        fs::create_dir_all(&sibling).unwrap();
        let canonical_worktree = gwt_core::paths::normalize_windows_child_process_path(
            &fs::canonicalize(&worktree).unwrap(),
        );
        let canonical_sibling = gwt_core::paths::normalize_windows_child_process_path(
            &fs::canonicalize(&sibling).unwrap(),
        );
        let canonical_parent = gwt_core::paths::normalize_windows_child_process_path(
            &fs::canonicalize(dir.path()).unwrap(),
        );
        let config_path = dir.path().join("codex/config.toml");
        fs::create_dir_all(config_path.parent().unwrap()).unwrap();

        let mut root = toml::Table::new();
        root.insert(
            "model".to_string(),
            toml::Value::String("gpt-5.6-sol".to_string()),
        );
        let mut projects = toml::Table::new();
        let mut managed_config = toml::Table::new();
        managed_config.insert(
            "sandbox_mode".to_string(),
            toml::Value::String("workspace-write".to_string()),
        );
        projects.insert(
            canonical_worktree.to_string_lossy().into_owned(),
            toml::Value::Table(managed_config),
        );
        let mut sibling_config = toml::Table::new();
        sibling_config.insert(
            "trust_level".to_string(),
            toml::Value::String("untrusted".to_string()),
        );
        projects.insert(
            canonical_sibling.to_string_lossy().into_owned(),
            toml::Value::Table(sibling_config),
        );
        root.insert("projects".to_string(), toml::Value::Table(projects));
        fs::write(
            &config_path,
            toml::to_string_pretty(&toml::Value::Table(root)).unwrap(),
        )
        .unwrap();

        let report = register_codex_managed_project_trust(&worktree, &config_path).unwrap();

        assert_eq!(report.project_path, canonical_worktree);
        assert_eq!(report.config_path, config_path);
        let config: toml::Value =
            toml::from_str(&fs::read_to_string(&report.config_path).unwrap()).unwrap();
        assert_eq!(config["model"].as_str(), Some("gpt-5.6-sol"));
        assert_eq!(
            config["projects"][report.project_path.to_string_lossy().as_ref()]["trust_level"]
                .as_str(),
            Some("trusted")
        );
        assert_eq!(
            config["projects"][report.project_path.to_string_lossy().as_ref()]["sandbox_mode"]
                .as_str(),
            Some("workspace-write"),
            "unknown settings on the exact project must survive trust registration"
        );
        assert_eq!(
            config["projects"][canonical_sibling.to_string_lossy().as_ref()]["trust_level"]
                .as_str(),
            Some("untrusted"),
            "a sibling directory must never be trusted as a side effect"
        );
        assert!(
            config["projects"]
                .as_table()
                .is_some_and(|projects| projects
                    .get(canonical_parent.to_string_lossy().as_ref())
                    .is_none()),
            "a parent directory must never be trusted as a side effect"
        );
    }

    #[test]
    fn managed_project_trust_refuses_device_prefix_alias_explicit_untrusted() {
        let project_path = Path::new(r"C:\repo\work\issue-3729");
        let alias = r"\\?\C:\repo\work\issue-3729";
        let mut alias_config = toml::Table::new();
        alias_config.insert(
            "trust_level".to_string(),
            toml::Value::String("untrusted".to_string()),
        );
        let mut projects = toml::Table::new();
        projects.insert(alias.to_string(), toml::Value::Table(alias_config));
        let mut root = toml::Table::new();
        root.insert("projects".to_string(), toml::Value::Table(projects));
        let original = root.clone();

        let error = ensure_codex_project_trust_level(&mut root, project_path).unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(error.to_string().contains("explicitly untrusted"));
        assert_eq!(root, original);
    }

    #[test]
    fn managed_project_trust_refuses_case_and_separator_alias_explicit_untrusted() {
        let project_path = Path::new(r"C:\Repo\Work\issue-3729");
        let aliases = [
            r"c:/repo/work/ISSUE-3729",
            r"Microsoft.PowerShell.Core\FileSystem:://?/c:/repo/work/issue-3729",
        ];

        for alias in aliases {
            let mut alias_config = toml::Table::new();
            alias_config.insert(
                "trust_level".to_string(),
                toml::Value::String("untrusted".to_string()),
            );
            let mut projects = toml::Table::new();
            projects.insert(alias.to_string(), toml::Value::Table(alias_config));
            let mut root = toml::Table::new();
            root.insert("projects".to_string(), toml::Value::Table(projects));
            let original = root.clone();

            let error = ensure_codex_project_trust_level(&mut root, project_path).unwrap_err();

            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{alias}");
            assert!(error.to_string().contains("explicitly untrusted"));
            assert_eq!(root, original);
        }
    }

    #[test]
    fn managed_project_trust_refuses_conflicting_device_prefix_aliases() {
        let project_path = Path::new(r"C:\repo\work\issue-3729");
        let alias = r"\\?\C:\repo\work\issue-3729";
        let mut exact_config = toml::Table::new();
        exact_config.insert(
            "sandbox_mode".to_string(),
            toml::Value::String("workspace-write".to_string()),
        );
        let mut alias_config = toml::Table::new();
        alias_config.insert(
            "trust_level".to_string(),
            toml::Value::String("trusted".to_string()),
        );
        let mut projects = toml::Table::new();
        projects.insert(
            project_path.to_string_lossy().into_owned(),
            toml::Value::Table(exact_config),
        );
        projects.insert(alias.to_string(), toml::Value::Table(alias_config));
        let mut root = toml::Table::new();
        root.insert("projects".to_string(), toml::Value::Table(projects));
        let original = root.clone();

        let error = ensure_codex_project_trust_level(&mut root, project_path).unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("conflicting aliases"));
        assert_eq!(root, original);
    }

    #[test]
    fn managed_project_trust_refuses_invalid_device_prefix_alias_values() {
        let project_path = Path::new(r"C:\repo\work\issue-3729");
        let alias = r"\\?\C:\repo\work\issue-3729";

        for alias_value in [
            {
                let mut table = toml::Table::new();
                table.insert(
                    "trust_level".to_string(),
                    toml::Value::String("ask".to_string()),
                );
                toml::Value::Table(table)
            },
            {
                let mut table = toml::Table::new();
                table.insert("trust_level".to_string(), toml::Value::Boolean(true));
                toml::Value::Table(table)
            },
            toml::Value::String("scalar project entry".to_string()),
        ] {
            let mut projects = toml::Table::new();
            projects.insert(alias.to_string(), alias_value);
            let mut root = toml::Table::new();
            root.insert("projects".to_string(), toml::Value::Table(projects));
            let original = root.clone();

            let error = ensure_codex_project_trust_level(&mut root, project_path).unwrap_err();

            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert_eq!(root, original);
        }
    }

    #[test]
    fn managed_project_trust_preserves_trusted_aliases_and_mutates_only_exact_target() {
        let project_path = Path::new("E:/gwt/work/issue-3729");
        let aliases = [
            "//?/E:/gwt/work/issue-3729",
            "Microsoft.PowerShell.Core\\FileSystem:://?/E:/gwt/work/issue-3729",
        ];
        let mut projects = toml::Table::new();
        for alias in aliases {
            let mut alias_config = toml::Table::new();
            alias_config.insert(
                "trust_level".to_string(),
                toml::Value::String("trusted".to_string()),
            );
            alias_config.insert("owner".to_string(), toml::Value::String(alias.to_string()));
            projects.insert(alias.to_string(), toml::Value::Table(alias_config));
        }
        let original_aliases = projects.clone();
        let mut root = toml::Table::new();
        root.insert("projects".to_string(), toml::Value::Table(projects));

        ensure_codex_project_trust_level(&mut root, project_path).unwrap();

        let projects = root["projects"].as_table().unwrap();
        assert_eq!(projects.len(), aliases.len() + 1);
        assert_eq!(
            projects[project_path.to_string_lossy().as_ref()]["trust_level"].as_str(),
            Some("trusted")
        );
        for alias in aliases {
            assert_eq!(projects.get(alias), original_aliases.get(alias));
        }
    }

    #[test]
    fn managed_project_trust_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let worktree = dir.path().join("managed-worktree");
        fs::create_dir_all(&worktree).unwrap();
        let config_path = dir.path().join("codex/config.toml");

        let first = register_codex_managed_project_trust(&worktree, &config_path).unwrap();
        let first_config = fs::read_to_string(&config_path).unwrap();
        let second = register_codex_managed_project_trust(&worktree, &config_path).unwrap();
        let second_config = fs::read_to_string(&config_path).unwrap();

        assert!(first.changed && !second.changed);
        assert_eq!(second.project_path, first.project_path);
        assert_eq!(second_config, first_config);
    }

    #[test]
    fn managed_project_trust_write_failure_preserves_existing_config() {
        let dir = tempfile::tempdir().unwrap();
        let worktree = dir.path().join("managed-worktree");
        fs::create_dir_all(&worktree).unwrap();
        let config_path = dir.path().join("codex/config.toml");
        fs::create_dir_all(config_path.parent().unwrap()).unwrap();
        let original = "model = \"gpt-5.6-sol\"\n";
        fs::write(&config_path, original).unwrap();

        let error = register_codex_managed_project_trust_with_writer(
            &worktree,
            &config_path,
            |_path, _rendered| {
                Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "injected platform-stable config write failure",
                ))
            },
        )
        .unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(fs::read_to_string(&config_path).unwrap(), original);
    }

    #[test]
    fn managed_project_trust_lock_setup_failure_preserves_existing_path() {
        let dir = tempfile::tempdir().unwrap();
        let worktree = dir.path().join("managed-worktree");
        fs::create_dir_all(&worktree).unwrap();
        let blocked_parent = dir.path().join("codex-home-is-a-file");
        let original = "do not replace this file\n";
        fs::write(&blocked_parent, original).unwrap();
        let config_path = blocked_parent.join("config.toml");

        register_codex_managed_project_trust(&worktree, &config_path)
            .expect_err("lock parent creation must fail closed");

        assert_eq!(fs::read_to_string(&blocked_parent).unwrap(), original);
        assert!(!config_path.exists());
    }

    #[test]
    fn managed_project_trust_refuses_unknown_or_non_string_trust_levels() {
        let dir = tempfile::tempdir().unwrap();
        let worktree = dir.path().join("managed-worktree");
        fs::create_dir_all(&worktree).unwrap();
        let canonical_worktree = gwt_core::paths::normalize_windows_child_process_path(
            &fs::canonicalize(&worktree).unwrap(),
        );
        let config_path = dir.path().join("codex/config.toml");
        fs::create_dir_all(config_path.parent().unwrap()).unwrap();

        for unsupported in [
            toml::Value::String("ask".to_string()),
            toml::Value::Boolean(true),
        ] {
            let mut project = toml::Table::new();
            project.insert("trust_level".to_string(), unsupported);
            let mut projects = toml::Table::new();
            projects.insert(
                canonical_worktree.to_string_lossy().into_owned(),
                toml::Value::Table(project),
            );
            let mut root = toml::Table::new();
            root.insert("projects".to_string(), toml::Value::Table(projects));
            let original = toml::to_string_pretty(&toml::Value::Table(root)).unwrap();
            fs::write(&config_path, &original).unwrap();

            let error = register_codex_managed_project_trust(&worktree, &config_path).unwrap_err();

            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert_eq!(fs::read_to_string(&config_path).unwrap(), original);
        }
    }

    #[test]
    fn managed_project_trust_refuses_malformed_or_scalar_projects_without_rewriting() {
        let dir = tempfile::tempdir().unwrap();
        let worktree = dir.path().join("managed-worktree");
        fs::create_dir_all(&worktree).unwrap();
        let config_path = dir.path().join("codex/config.toml");
        fs::create_dir_all(config_path.parent().unwrap()).unwrap();

        for original in ["model = [\n", "projects = \"legacy scalar\"\n"] {
            fs::write(&config_path, original).unwrap();

            let error = register_codex_managed_project_trust(&worktree, &config_path).unwrap_err();

            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert_eq!(fs::read_to_string(&config_path).unwrap(), original);
        }
    }

    #[test]
    fn managed_project_trust_refuses_to_override_explicit_untrusted() {
        let dir = tempfile::tempdir().unwrap();
        let worktree = dir.path().join("managed-worktree");
        fs::create_dir_all(&worktree).unwrap();
        let canonical_worktree = gwt_core::paths::normalize_windows_child_process_path(
            &fs::canonicalize(&worktree).unwrap(),
        );
        let config_path = dir.path().join("codex/config.toml");
        fs::create_dir_all(config_path.parent().unwrap()).unwrap();

        let mut project = toml::Table::new();
        project.insert(
            "trust_level".to_string(),
            toml::Value::String("untrusted".to_string()),
        );
        let mut projects = toml::Table::new();
        projects.insert(
            canonical_worktree.to_string_lossy().into_owned(),
            toml::Value::Table(project),
        );
        let mut root = toml::Table::new();
        root.insert("projects".to_string(), toml::Value::Table(projects));
        let original = toml::to_string_pretty(&toml::Value::Table(root)).unwrap();
        fs::write(&config_path, &original).unwrap();

        let error = register_codex_managed_project_trust(&worktree, &config_path).unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(error.to_string().contains("explicitly untrusted"));
        assert_eq!(fs::read_to_string(config_path).unwrap(), original);
    }

    #[test]
    fn project_and_hook_trust_share_one_config_rmw_lock() {
        let dir = tempfile::tempdir().unwrap();
        let worktree = dir.path().join("managed-worktree");
        fs::create_dir_all(&worktree).unwrap();
        generate_codex_hooks(&worktree).unwrap();
        let config_path = dir.path().join("codex/config.toml");
        fs::create_dir_all(config_path.parent().unwrap()).unwrap();
        let lock_path = codex_config_lock_path(&config_path);
        let lock = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(lock_path)
            .unwrap();
        FileExt::lock_exclusive(&lock).unwrap();

        let (contended_tx, contended_rx) = mpsc::channel();
        let (project_tx, project_rx) = mpsc::channel();
        let project_worktree = worktree.clone();
        let project_config = config_path.clone();
        let project_contended = contended_tx.clone();
        let project_thread = thread::spawn(move || {
            report_config_lock_contention(project_contended);
            project_tx
                .send(register_codex_managed_project_trust(
                    &project_worktree,
                    &project_config,
                ))
                .unwrap();
        });
        let (hook_tx, hook_rx) = mpsc::channel();
        let hook_worktree = worktree.clone();
        let hook_config = config_path.clone();
        let hook_thread = thread::spawn(move || {
            report_config_lock_contention(contended_tx);
            hook_tx
                .send(register_codex_managed_hook_trust(
                    &hook_worktree,
                    &hook_config,
                ))
                .unwrap();
        });

        wait_for_config_lock_contention(&contended_rx, 2);
        assert_no_result_while_locked(&project_rx);
        assert_no_result_while_locked(&hook_rx);
        drop(lock);

        recv_event(&project_rx, "project registration after unlock").unwrap();
        recv_event(&hook_rx, "hook registration after unlock").unwrap();
        project_thread.join().unwrap();
        hook_thread.join().unwrap();

        let config: toml::Value =
            toml::from_str(&fs::read_to_string(config_path).unwrap()).unwrap();
        let canonical_worktree = gwt_core::paths::normalize_windows_child_process_path(
            &fs::canonicalize(worktree).unwrap(),
        );
        assert_eq!(
            config["projects"][canonical_worktree.to_string_lossy().as_ref()]["trust_level"]
                .as_str(),
            Some("trusted")
        );
        assert!(
            config["hooks"]["state"]
                .as_table()
                .is_some_and(|state| !state.is_empty()),
            "hook update must survive the concurrent project RMW"
        );
    }

    #[test]
    fn concurrent_project_trust_registrations_preserve_both_exact_entries() {
        let dir = tempfile::tempdir().unwrap();
        let first_worktree = dir.path().join("first-managed-worktree");
        let second_worktree = dir.path().join("second-managed-worktree");
        fs::create_dir_all(&first_worktree).unwrap();
        fs::create_dir_all(&second_worktree).unwrap();
        let config_path = dir.path().join("codex/config.toml");
        fs::create_dir_all(config_path.parent().unwrap()).unwrap();
        let lock_path = codex_config_lock_path(&config_path);
        let lock = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(lock_path)
            .unwrap();
        FileExt::lock_exclusive(&lock).unwrap();

        let (contended_tx, contended_rx) = mpsc::channel();
        let (tx, rx) = mpsc::channel();
        let mut threads = Vec::new();
        for worktree in [&first_worktree, &second_worktree] {
            let tx = tx.clone();
            let contended_tx = contended_tx.clone();
            let worktree = worktree.clone();
            let config_path = config_path.clone();
            threads.push(thread::spawn(move || {
                report_config_lock_contention(contended_tx);
                tx.send(register_codex_managed_project_trust(
                    &worktree,
                    &config_path,
                ))
                .unwrap();
            }));
        }
        drop(tx);

        wait_for_config_lock_contention(&contended_rx, 2);
        assert_no_result_while_locked(&rx);
        drop(lock);

        for _ in 0..2 {
            recv_event(&rx, "project registration after unlock").unwrap();
        }
        for thread in threads {
            thread.join().unwrap();
        }

        let config: toml::Value =
            toml::from_str(&fs::read_to_string(&config_path).unwrap()).unwrap();
        for worktree in [first_worktree, second_worktree] {
            let canonical = gwt_core::paths::normalize_windows_child_process_path(
                &fs::canonicalize(worktree).unwrap(),
            );
            assert_eq!(
                config["projects"][canonical.to_string_lossy().as_ref()]["trust_level"].as_str(),
                Some("trusted")
            );
        }
    }

    // SPEC #1921 T528 / FR-244..FR-246: pre-delete revocation owns only the
    // exact managed project's `trusted` value and shares the config RMW lock.
    #[test]
    fn managed_project_trust_revocation_removes_only_trusted_and_preserves_unrelated_config() {
        let dir = tempfile::tempdir().unwrap();
        let worktree = dir.path().join("managed-worktree");
        fs::create_dir_all(&worktree).unwrap();
        let project_path = gwt_core::paths::normalize_windows_child_process_path(
            &fs::canonicalize(&worktree).unwrap(),
        );
        let project_key = project_path.to_string_lossy().into_owned();
        let config_path = dir.path().join("config.toml");

        let mut target = toml::Table::new();
        target.insert(
            "trust_level".to_string(),
            toml::Value::String("trusted".to_string()),
        );
        target.insert(
            "sandbox_mode".to_string(),
            toml::Value::String("workspace-write".to_string()),
        );
        let mut metadata = toml::Table::new();
        metadata.insert(
            "owner".to_string(),
            toml::Value::String("user-value".to_string()),
        );
        target.insert("metadata".to_string(), toml::Value::Table(metadata));

        let other_project_key = "/repo/work/other";
        let mut other_project = toml::Table::new();
        other_project.insert(
            "trust_level".to_string(),
            toml::Value::String("trusted".to_string()),
        );
        let mut projects = toml::Table::new();
        projects.insert(project_key.clone(), toml::Value::Table(target));
        projects.insert(
            other_project_key.to_string(),
            toml::Value::Table(other_project.clone()),
        );

        let hook_key = "/repo/.codex/hooks.json:stop:0:0";
        let mut hook_entry = toml::Table::new();
        hook_entry.insert("enabled".to_string(), toml::Value::Boolean(true));
        hook_entry.insert(
            "trusted_hash".to_string(),
            toml::Value::String("sha256:user-hook-state".to_string()),
        );
        let mut hook_state = toml::Table::new();
        hook_state.insert(hook_key.to_string(), toml::Value::Table(hook_entry));
        let mut hooks = toml::Table::new();
        hooks.insert("state".to_string(), toml::Value::Table(hook_state));

        let mut root = toml::Table::new();
        root.insert(
            "model".to_string(),
            toml::Value::String("gpt-6-astra".to_string()),
        );
        root.insert("projects".to_string(), toml::Value::Table(projects));
        root.insert("hooks".to_string(), toml::Value::Table(hooks));
        fs::write(
            &config_path,
            toml::to_string_pretty(&toml::Value::Table(root)).unwrap(),
        )
        .unwrap();

        revoke_codex_managed_project_trust(&worktree, &config_path).unwrap();

        let config: toml::Value =
            toml::from_str(&fs::read_to_string(&config_path).unwrap()).unwrap();
        let target = config["projects"][&project_key].as_table().unwrap();
        assert!(!target.contains_key("trust_level"));
        assert_eq!(
            target.get("sandbox_mode").and_then(toml::Value::as_str),
            Some("workspace-write")
        );
        assert_eq!(target["metadata"]["owner"].as_str(), Some("user-value"));
        assert_eq!(
            config["projects"][other_project_key].as_table().unwrap(),
            &other_project
        );
        assert_eq!(config["model"].as_str(), Some("gpt-6-astra"));
        assert_eq!(
            config["hooks"]["state"][hook_key]["trusted_hash"].as_str(),
            Some("sha256:user-hook-state")
        );
    }

    #[test]
    fn managed_project_trust_revocation_removes_the_target_table_only_when_empty() {
        let dir = tempfile::tempdir().unwrap();
        let worktree = dir.path().join("managed-worktree");
        fs::create_dir_all(&worktree).unwrap();
        let project_path = gwt_core::paths::normalize_windows_child_process_path(
            &fs::canonicalize(&worktree).unwrap(),
        );
        let project_key = project_path.to_string_lossy().into_owned();
        let config_path = dir.path().join("config.toml");

        let mut target = toml::Table::new();
        target.insert(
            "trust_level".to_string(),
            toml::Value::String("trusted".to_string()),
        );
        let mut other = toml::Table::new();
        other.insert(
            "trust_level".to_string(),
            toml::Value::String("untrusted".to_string()),
        );
        let mut projects = toml::Table::new();
        projects.insert(project_key.clone(), toml::Value::Table(target));
        projects.insert("/repo/work/other".to_string(), toml::Value::Table(other));
        let mut root = toml::Table::new();
        root.insert("projects".to_string(), toml::Value::Table(projects));
        fs::write(
            &config_path,
            toml::to_string_pretty(&toml::Value::Table(root)).unwrap(),
        )
        .unwrap();

        revoke_codex_managed_project_trust(&worktree, &config_path).unwrap();

        let config: toml::Value =
            toml::from_str(&fs::read_to_string(&config_path).unwrap()).unwrap();
        let projects = config["projects"].as_table().unwrap();
        assert!(!projects.contains_key(&project_key));
        assert_eq!(
            projects["/repo/work/other"]["trust_level"].as_str(),
            Some("untrusted")
        );
    }

    #[test]
    fn managed_project_trust_revocation_preserves_user_owned_levels_without_writing() {
        let dir = tempfile::tempdir().unwrap();
        let worktree = dir.path().join("managed-worktree");
        fs::create_dir_all(&worktree).unwrap();
        let project_path = gwt_core::paths::normalize_windows_child_process_path(
            &fs::canonicalize(&worktree).unwrap(),
        );
        let project_key = project_path.to_string_lossy().into_owned();
        let config_path = dir.path().join("config.toml");

        for level in ["untrusted", "ask"] {
            let mut target = toml::Table::new();
            target.insert(
                "trust_level".to_string(),
                toml::Value::String(level.to_string()),
            );
            let mut projects = toml::Table::new();
            projects.insert(project_key.clone(), toml::Value::Table(target));
            let mut root = toml::Table::new();
            root.insert("projects".to_string(), toml::Value::Table(projects));
            let original = toml::to_string_pretty(&toml::Value::Table(root)).unwrap();
            fs::write(&config_path, &original).unwrap();

            revoke_codex_managed_project_trust_with_writer(
                &worktree,
                &config_path,
                |_path, _rendered| panic!("{level} is user-owned and must not trigger a write"),
            )
            .unwrap();

            assert_eq!(fs::read_to_string(&config_path).unwrap(), original);
        }
    }

    #[test]
    fn managed_project_trust_revocation_is_idempotent_for_missing_state() {
        let dir = tempfile::tempdir().unwrap();
        let worktree = dir.path().join("managed-worktree");
        fs::create_dir_all(&worktree).unwrap();
        let project_path = gwt_core::paths::normalize_windows_child_process_path(
            &fs::canonicalize(&worktree).unwrap(),
        );
        let project_key = project_path.to_string_lossy().into_owned();

        let missing_config = dir.path().join("missing/config.toml");
        for _ in 0..2 {
            revoke_codex_managed_project_trust_with_writer(
                &worktree,
                &missing_config,
                |_path, _rendered| panic!("an absent config is an idempotent no-op"),
            )
            .unwrap();
        }
        assert!(!missing_config.exists());

        let no_projects_config = dir.path().join("no-projects.toml");
        let no_projects_original = "model = \"gpt-6-astra\"\n";
        fs::write(&no_projects_config, no_projects_original).unwrap();
        for _ in 0..2 {
            revoke_codex_managed_project_trust_with_writer(
                &worktree,
                &no_projects_config,
                |_path, _rendered| panic!("a missing projects table must not trigger a write"),
            )
            .unwrap();
        }
        assert_eq!(
            fs::read_to_string(&no_projects_config).unwrap(),
            no_projects_original
        );

        let missing_entry_config = dir.path().join("missing-entry.toml");
        let mut other = toml::Table::new();
        other.insert(
            "trust_level".to_string(),
            toml::Value::String("trusted".to_string()),
        );
        let mut projects = toml::Table::new();
        projects.insert("/repo/work/other".to_string(), toml::Value::Table(other));
        assert!(!projects.contains_key(&project_key));
        let mut root = toml::Table::new();
        root.insert("projects".to_string(), toml::Value::Table(projects));
        let missing_entry_original = toml::to_string_pretty(&toml::Value::Table(root)).unwrap();
        fs::write(&missing_entry_config, &missing_entry_original).unwrap();
        for _ in 0..2 {
            revoke_codex_managed_project_trust_with_writer(
                &worktree,
                &missing_entry_config,
                |_path, _rendered| panic!("an absent project entry must not trigger a write"),
            )
            .unwrap();
        }
        assert_eq!(
            fs::read_to_string(&missing_entry_config).unwrap(),
            missing_entry_original
        );
    }

    #[test]
    fn managed_project_trust_revocation_rejects_malformed_and_wrongly_typed_config() {
        let dir = tempfile::tempdir().unwrap();
        let worktree = dir.path().join("managed-worktree");
        fs::create_dir_all(&worktree).unwrap();
        let project_path = gwt_core::paths::normalize_windows_child_process_path(
            &fs::canonicalize(&worktree).unwrap(),
        );
        let project_key = project_path.to_string_lossy().into_owned();
        let config_path = dir.path().join("config.toml");

        let mut scalar_project_entries = toml::Table::new();
        scalar_project_entries.insert(
            project_key.clone(),
            toml::Value::String("scalar project entry".to_string()),
        );
        let mut scalar_project_root = toml::Table::new();
        scalar_project_root.insert(
            "projects".to_string(),
            toml::Value::Table(scalar_project_entries),
        );

        let mut typed_trust = toml::Table::new();
        typed_trust.insert("trust_level".to_string(), toml::Value::Boolean(true));
        let mut typed_trust_projects = toml::Table::new();
        typed_trust_projects.insert(project_key, toml::Value::Table(typed_trust));
        let mut typed_trust_root = toml::Table::new();
        typed_trust_root.insert(
            "projects".to_string(),
            toml::Value::Table(typed_trust_projects),
        );

        let cases = [
            "model = [\n".to_string(),
            "projects = \"legacy scalar\"\n".to_string(),
            toml::to_string_pretty(&toml::Value::Table(scalar_project_root)).unwrap(),
            toml::to_string_pretty(&toml::Value::Table(typed_trust_root)).unwrap(),
        ];
        for original in cases {
            fs::write(&config_path, &original).unwrap();

            let error = revoke_codex_managed_project_trust(&worktree, &config_path).unwrap_err();

            assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{original:?}");
            assert_eq!(fs::read_to_string(&config_path).unwrap(), original);
        }
    }

    #[test]
    fn managed_project_trust_revocation_matches_windows_aliases_and_preserves_user_choices() {
        let project_path = Path::new(r"E:\GWT\Work\issue-3729");
        let empty_trusted_alias = r"e:/gwt/work/ISSUE-3729";
        let retained_trusted_alias = r"\\?\E:\GWT\Work\issue-3729";
        let untrusted_alias = r"Microsoft.PowerShell.Core\FileSystem::E:\gwt\work\ISSUE-3729";
        let unsupported_alias = r"Microsoft.PowerShell.Core\FileSystem:://?/e:/gwt/work/issue-3729";

        let mut empty_trusted = toml::Table::new();
        empty_trusted.insert(
            "trust_level".to_string(),
            toml::Value::String("trusted".to_string()),
        );
        let mut retained_trusted = empty_trusted.clone();
        retained_trusted.insert(
            "owner".to_string(),
            toml::Value::String("keep-me".to_string()),
        );
        let mut untrusted = toml::Table::new();
        untrusted.insert(
            "trust_level".to_string(),
            toml::Value::String("untrusted".to_string()),
        );
        let mut unsupported = toml::Table::new();
        unsupported.insert(
            "trust_level".to_string(),
            toml::Value::String("ask".to_string()),
        );

        let mut projects = toml::Table::new();
        projects.insert(
            empty_trusted_alias.to_string(),
            toml::Value::Table(empty_trusted),
        );
        projects.insert(
            retained_trusted_alias.to_string(),
            toml::Value::Table(retained_trusted),
        );
        projects.insert(
            untrusted_alias.to_string(),
            toml::Value::Table(untrusted.clone()),
        );
        projects.insert(
            unsupported_alias.to_string(),
            toml::Value::Table(unsupported.clone()),
        );
        let mut root = toml::Table::new();
        root.insert("projects".to_string(), toml::Value::Table(projects));

        revoke_codex_project_trust_level(&mut root, project_path).unwrap();

        let projects = root["projects"].as_table().unwrap();
        assert!(!projects.contains_key(empty_trusted_alias));
        assert_eq!(
            projects[retained_trusted_alias]["owner"].as_str(),
            Some("keep-me")
        );
        assert!(projects[retained_trusted_alias]
            .as_table()
            .is_some_and(|project| !project.contains_key("trust_level")));
        assert_eq!(
            projects.get(untrusted_alias),
            Some(&toml::Value::Table(untrusted))
        );
        assert_eq!(
            projects.get(unsupported_alias),
            Some(&toml::Value::Table(unsupported))
        );
    }

    #[test]
    fn managed_project_trust_revocation_write_failure_preserves_existing_config() {
        let dir = tempfile::tempdir().unwrap();
        let worktree = dir.path().join("managed-worktree");
        fs::create_dir_all(&worktree).unwrap();
        let project_path = gwt_core::paths::normalize_windows_child_process_path(
            &fs::canonicalize(&worktree).unwrap(),
        );
        let config_path = dir.path().join("config.toml");

        let mut target = toml::Table::new();
        target.insert(
            "trust_level".to_string(),
            toml::Value::String("trusted".to_string()),
        );
        let mut projects = toml::Table::new();
        projects.insert(
            project_path.to_string_lossy().into_owned(),
            toml::Value::Table(target),
        );
        let mut root = toml::Table::new();
        root.insert("projects".to_string(), toml::Value::Table(projects));
        let original = toml::to_string_pretty(&toml::Value::Table(root)).unwrap();
        fs::write(&config_path, &original).unwrap();

        let error = revoke_codex_managed_project_trust_with_writer(
            &worktree,
            &config_path,
            |_path, _rendered| {
                Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "injected config write failure",
                ))
            },
        )
        .unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(fs::read_to_string(&config_path).unwrap(), original);
    }

    #[test]
    fn managed_project_trust_revocation_lock_setup_failure_preserves_existing_path() {
        let dir = tempfile::tempdir().unwrap();
        let worktree = dir.path().join("managed-worktree");
        fs::create_dir_all(&worktree).unwrap();
        let blocked_parent = dir.path().join("codex-home-is-a-file");
        let original = "do not replace this file\n";
        fs::write(&blocked_parent, original).unwrap();
        let config_path = blocked_parent.join("config.toml");

        revoke_codex_managed_project_trust(&worktree, &config_path)
            .expect_err("lock parent creation must fail closed");

        assert_eq!(fs::read_to_string(&blocked_parent).unwrap(), original);
        assert!(!config_path.exists());
    }

    #[test]
    fn managed_project_trust_revocation_waits_for_the_shared_config_lock() {
        let dir = tempfile::tempdir().unwrap();
        let worktree = dir.path().join("managed-worktree");
        fs::create_dir_all(&worktree).unwrap();
        let project_path = gwt_core::paths::normalize_windows_child_process_path(
            &fs::canonicalize(&worktree).unwrap(),
        );
        let config_path = dir.path().join("config.toml");

        let mut target = toml::Table::new();
        target.insert(
            "trust_level".to_string(),
            toml::Value::String("trusted".to_string()),
        );
        let mut projects = toml::Table::new();
        projects.insert(
            project_path.to_string_lossy().into_owned(),
            toml::Value::Table(target),
        );
        let mut root = toml::Table::new();
        root.insert("projects".to_string(), toml::Value::Table(projects));
        fs::write(
            &config_path,
            toml::to_string_pretty(&toml::Value::Table(root)).unwrap(),
        )
        .unwrap();

        let lock = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(codex_config_lock_path(&config_path))
            .unwrap();
        FileExt::lock_exclusive(&lock).unwrap();

        let (contended_tx, contended_rx) = mpsc::channel();
        let (tx, rx) = mpsc::channel();
        let revoke_worktree = worktree.clone();
        let revoke_config = config_path.clone();
        let revoke_thread = thread::spawn(move || {
            report_config_lock_contention(contended_tx);
            tx.send(revoke_codex_managed_project_trust(
                &revoke_worktree,
                &revoke_config,
            ))
            .unwrap();
        });

        wait_for_config_lock_contention(&contended_rx, 1);
        assert_no_result_while_locked(&rx);
        drop(lock);
        recv_event(&rx, "revocation after shared lock release").unwrap();
        revoke_thread.join().unwrap();

        let config: toml::Value =
            toml::from_str(&fs::read_to_string(&config_path).unwrap()).unwrap();
        assert!(config
            .get("projects")
            .and_then(|projects| projects.get(project_path.to_string_lossy().as_ref()))
            .is_none());
    }

    #[test]
    fn concurrent_project_revocation_registration_and_hook_registration_preserve_all_updates() {
        let dir = tempfile::tempdir().unwrap();
        let revoked_worktree = dir.path().join("revoked-worktree");
        let registered_worktree = dir.path().join("registered-worktree");
        let hook_worktree = dir.path().join("hook-worktree");
        fs::create_dir_all(&revoked_worktree).unwrap();
        fs::create_dir_all(&registered_worktree).unwrap();
        fs::create_dir_all(&hook_worktree).unwrap();
        generate_codex_hooks_for_mode(&hook_worktree, CodexHookDiscoveryMode::WorktreeLocal)
            .unwrap();

        let revoked_project = gwt_core::paths::normalize_windows_child_process_path(
            &fs::canonicalize(&revoked_worktree).unwrap(),
        );
        let registered_project = gwt_core::paths::normalize_windows_child_process_path(
            &fs::canonicalize(&registered_worktree).unwrap(),
        );
        let config_path = dir.path().join("config.toml");
        let mut revoked = toml::Table::new();
        revoked.insert(
            "trust_level".to_string(),
            toml::Value::String("trusted".to_string()),
        );
        let mut projects = toml::Table::new();
        projects.insert(
            revoked_project.to_string_lossy().into_owned(),
            toml::Value::Table(revoked),
        );
        let mut root = toml::Table::new();
        root.insert(
            "model".to_string(),
            toml::Value::String("gpt-6-astra".to_string()),
        );
        root.insert("projects".to_string(), toml::Value::Table(projects));
        fs::write(
            &config_path,
            toml::to_string_pretty(&toml::Value::Table(root)).unwrap(),
        )
        .unwrap();

        let lock = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(codex_config_lock_path(&config_path))
            .unwrap();
        FileExt::lock_exclusive(&lock).unwrap();

        let (contended_tx, contended_rx) = mpsc::channel();
        let (tx, rx) = mpsc::channel();
        let revoke_tx = tx.clone();
        let revoke_path = revoked_worktree.clone();
        let revoke_config = config_path.clone();
        let revoke_contended = contended_tx.clone();
        let revoke_thread = thread::spawn(move || {
            report_config_lock_contention(revoke_contended);
            revoke_tx
                .send(
                    revoke_codex_managed_project_trust(&revoke_path, &revoke_config)
                        .map(|_report| ()),
                )
                .unwrap();
        });
        let register_tx = tx.clone();
        let register_path = registered_worktree.clone();
        let register_config = config_path.clone();
        let register_contended = contended_tx.clone();
        let register_thread = thread::spawn(move || {
            report_config_lock_contention(register_contended);
            register_tx
                .send(
                    register_codex_managed_project_trust(&register_path, &register_config)
                        .map(|_report| ()),
                )
                .unwrap();
        });
        let hook_tx = tx.clone();
        let hook_path = hook_worktree.clone();
        let hook_config = config_path.clone();
        let hook_thread = thread::spawn(move || {
            report_config_lock_contention(contended_tx);
            hook_tx
                .send(
                    register_codex_managed_hook_trust_for_mode(
                        &hook_path,
                        &hook_config,
                        CodexHookDiscoveryMode::WorktreeLocal,
                    )
                    .map(|_report| ()),
                )
                .unwrap();
        });
        drop(tx);

        wait_for_config_lock_contention(&contended_rx, 3);
        assert_no_result_while_locked(&rx);
        drop(lock);
        for _ in 0..3 {
            recv_event(&rx, "a config operation after shared lock release").unwrap();
        }
        revoke_thread.join().unwrap();
        register_thread.join().unwrap();
        hook_thread.join().unwrap();

        let config: toml::Value =
            toml::from_str(&fs::read_to_string(&config_path).unwrap()).unwrap();
        let projects = config["projects"].as_table().unwrap();
        assert!(!projects.contains_key(revoked_project.to_string_lossy().as_ref()));
        assert_eq!(
            projects[registered_project.to_string_lossy().as_ref()]["trust_level"].as_str(),
            Some("trusted")
        );
        assert!(config["hooks"]["state"]
            .as_table()
            .is_some_and(|state| !state.is_empty()));
        assert_eq!(config["model"].as_str(), Some("gpt-6-astra"));
    }

    #[test]
    fn managed_project_trust_same_path_registration_cannot_outlive_locked_cleanup() {
        let dir = tempfile::tempdir().unwrap();
        let worktree = dir.path().join("worktree");
        fs::create_dir_all(&worktree).unwrap();
        let config_path = dir.path().join("config.toml");
        let project_path = register_codex_managed_project_trust(&worktree, &config_path)
            .expect("seed project trust")
            .project_path;

        let (removed_tx, removed_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let cleanup_worktree = worktree.clone();
        let cleanup_config = config_path.clone();
        let cleanup = thread::spawn(move || {
            revoke_codex_managed_project_trust_with_cleanup(
                &cleanup_worktree,
                &cleanup_config,
                || {
                    fs::remove_dir_all(&cleanup_worktree)?;
                    removed_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                    Ok(())
                },
            )
        });
        recv_event(
            &removed_rx,
            "cleanup to remove the worktree while holding the config lock",
        );

        let (contended_tx, contended_rx) = mpsc::channel();
        let (registered_tx, registered_rx) = mpsc::channel();
        let register_worktree = worktree.clone();
        let register_config = config_path.clone();
        let registration = thread::spawn(move || {
            report_config_lock_contention(contended_tx);
            registered_tx
                .send(register_codex_managed_project_trust(
                    &register_worktree,
                    &register_config,
                ))
                .unwrap();
        });

        wait_for_config_lock_contention(&contended_rx, 1);
        assert_no_result_while_locked(&registered_rx);
        release_tx.send(()).unwrap();
        cleanup.join().unwrap().expect("cleanup transaction");
        let registration_error = recv_event(
            &registered_rx,
            "registration after cleanup releases the lock",
        )
        .expect_err("deleted worktree must not be trusted again");
        registration.join().unwrap();
        assert_eq!(registration_error.kind(), io::ErrorKind::NotFound);

        let config: toml::Value =
            toml::from_str(&fs::read_to_string(&config_path).unwrap()).unwrap();
        assert!(
            config
                .get("projects")
                .and_then(toml::Value::as_table)
                .is_none_or(|projects| {
                    !projects.contains_key(project_path.to_string_lossy().as_ref())
                }),
            "the deleted path must remain untrusted after the waiting registrar exits"
        );
    }

    #[test]
    fn linked_worktree_trust_entries_use_root_checkout_hook_path() {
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
        let root_hooks_path =
            codex_hook_trust_key_path(&root_checkout.join(".codex/hooks.json")).unwrap();
        let worktree_hooks_prefix = codex_hook_trust_key_path(&worktree.join(".codex/hooks.json"))
            .unwrap()
            .display()
            .to_string();

        let entries = collect_codex_managed_hook_trust_entries(&worktree).unwrap();

        assert_eq!(entries.len(), 5);
        assert!(
            entries
                .iter()
                .all(|entry| entry.key.starts_with(&root_hooks_path.display().to_string())),
            "Codex 0.133 linked-worktree trust keys must use root checkout hook path {root_hooks_path:?}; got {entries:?}"
        );
        assert!(
            entries.iter().all(|entry| {
                !entry
                    .key
                    .starts_with(&worktree_hooks_prefix)
            }),
            "worktree-local hook keys are ignored by Codex linked-worktree discovery; got {entries:?}"
        );
    }

    #[test]
    fn linked_worktree_trust_entries_can_use_worktree_hook_path_for_older_codex() {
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
        let worktree_hooks_path =
            codex_hook_trust_key_path(&worktree.join(".codex/hooks.json")).unwrap();

        let entries = collect_codex_managed_hook_trust_entries_for_mode(
            &worktree,
            CodexHookDiscoveryMode::WorktreeLocal,
        )
        .unwrap();

        assert_eq!(entries.len(), 5);
        assert!(
            entries
                .iter()
                .all(|entry| entry.key.starts_with(&worktree_hooks_path.display().to_string())),
            "Codex < 0.131.0-alpha.21 trust keys must use worktree hook path {worktree_hooks_path:?}; got {entries:?}"
        );
    }

    #[test]
    fn linked_worktree_trust_entries_can_register_both_paths_for_unknown_codex() {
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
        let root_hooks_path =
            codex_hook_trust_key_path(&root_checkout.join(".codex/hooks.json")).unwrap();
        let worktree_hooks_path =
            codex_hook_trust_key_path(&worktree.join(".codex/hooks.json")).unwrap();

        let entries = collect_codex_managed_hook_trust_entries_for_mode(
            &worktree,
            CodexHookDiscoveryMode::Both,
        )
        .unwrap();

        assert_eq!(entries.len(), 10);
        assert!(entries.iter().any(|entry| entry
            .key
            .starts_with(&root_hooks_path.display().to_string())));
        assert!(entries.iter().any(|entry| entry
            .key
            .starts_with(&worktree_hooks_path.display().to_string())));
    }

    /// #3567: a git-tracked `.codex/hooks.json` carries the canonical portable
    /// fallback, not the running binary's absolute path. Trust registration must
    /// expect the same thing, or every launch into a repo that commits its hook
    /// config stops on `Hooks need review`.
    #[test]
    fn tracked_hooks_are_trusted_against_the_canonical_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        let codex_dir = repo.join(".codex");
        fs::create_dir_all(&codex_dir).unwrap();
        let mut hooks = serde_json::Map::new();
        for event in [
            "SessionStart",
            "UserPromptSubmit",
            "PreToolUse",
            "PostToolUse",
            "Stop",
        ] {
            hooks.insert(
                event.to_string(),
                json!([
                    {
                        "matcher": "*",
                        "hooks": [
                            {
                                "command": codex_event_hook_commands_with_bin(
                                    crate::CANONICAL_HOOK_BIN,
                                    event,
                                )
                                .into_iter()
                                .next()
                                .unwrap(),
                                "type": "command"
                            }
                        ]
                    }
                ]),
            );
        }
        fs::write(
            codex_dir.join("hooks.json"),
            serde_json::to_string_pretty(&json!({ "hooks": hooks })).unwrap(),
        )
        .unwrap();
        for args in [
            vec!["init", "-q"],
            vec!["config", "user.email", "test@example.com"],
            vec!["config", "user.name", "Test"],
            vec!["add", "-A"],
            vec!["commit", "-qm", "hooks"],
        ] {
            assert!(gwt_core::process::hidden_command("git")
                .arg("-C")
                .arg(repo)
                .args(&args)
                .status()
                .unwrap()
                .success());
        }

        let entries = collect_codex_managed_hook_trust_entries_with_expected_bin(
            repo,
            Some("/Applications/GWT.app/Contents/MacOS/gwtd"),
        )
        .unwrap();

        assert_eq!(
            entries.len(),
            5,
            "a tracked hook config must be trusted against the canonical fallback it carries"
        );
    }

    /// #3567: when the resolved binary is a foreign checkout's build output, the
    /// generator writes the canonical fallback instead of pinning it. Trust must
    /// apply the same reduction to the caller's expected binary — this is the
    /// shape a developer running `target/debug/gwtd` against any other worktree
    /// hits on every launch.
    #[test]
    fn foreign_build_output_hooks_are_trusted_against_the_canonical_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let codex_dir = dir.path().join(".codex");
        fs::create_dir_all(&codex_dir).unwrap();
        let foreign_build_output = "/repo/work/issue-1/target/debug/gwtd";
        let mut hooks = serde_json::Map::new();
        for event in [
            "SessionStart",
            "UserPromptSubmit",
            "PreToolUse",
            "PostToolUse",
            "Stop",
        ] {
            hooks.insert(
                event.to_string(),
                json!([
                    {
                        "matcher": "*",
                        "hooks": [
                            {
                                "command": codex_event_hook_commands_with_bin(
                                    crate::CANONICAL_HOOK_BIN,
                                    event,
                                )
                                .into_iter()
                                .next()
                                .unwrap(),
                                "type": "command"
                            }
                        ]
                    }
                ]),
            );
        }
        fs::write(
            codex_dir.join("hooks.json"),
            serde_json::to_string_pretty(&json!({ "hooks": hooks })).unwrap(),
        )
        .unwrap();

        let entries = collect_codex_managed_hook_trust_entries_with_expected_bin(
            dir.path(),
            Some(foreign_build_output),
        )
        .unwrap();

        assert_eq!(
            entries.len(),
            5,
            "trust must reduce a foreign build output the same way generation did"
        );
    }

    #[test]
    fn portable_generated_hooks_are_trusted_for_explicit_expected_fallback_path() {
        let dir = tempfile::tempdir().unwrap();
        let codex_dir = dir.path().join(".codex");
        fs::create_dir_all(&codex_dir).unwrap();
        let expected_fallback = "/host/gwt/bin/gwtd";
        let mut hooks = serde_json::Map::new();
        for event in [
            "SessionStart",
            "UserPromptSubmit",
            "PreToolUse",
            "PostToolUse",
            "Stop",
        ] {
            hooks.insert(
                event.to_string(),
                json!([
                    {
                        "matcher": "*",
                        "hooks": [
                            {
                                "command": codex_event_hook_commands_with_bin(expected_fallback, event)
                                    .into_iter()
                                    .next()
                                    .unwrap(),
                                "type": "command"
                            }
                        ]
                    }
                ]),
            );
        }
        fs::write(
            codex_dir.join("hooks.json"),
            serde_json::to_string_pretty(&json!({ "hooks": hooks })).unwrap(),
        )
        .unwrap();

        let entries = collect_codex_managed_hook_trust_entries_with_expected_bin(
            dir.path(),
            Some(expected_fallback),
        )
        .unwrap();

        assert_eq!(
            entries.len(),
            5,
            "container-local registration must accept the exact host-generated fallback path"
        );
    }

    #[test]
    fn portable_generated_hooks_register_with_an_absolute_expected_fallback() {
        let dir = tempfile::tempdir().unwrap();
        {
            let _pin = crate::settings_local::ScopedHookBin::set(crate::CANONICAL_HOOK_BIN);
            generate_codex_hooks(dir.path()).unwrap();
        }
        let expected = collect_codex_managed_hook_trust_entries_with_expected_bin(
            dir.path(),
            Some(crate::CANONICAL_HOOK_BIN),
        )
        .unwrap();
        let report = register_codex_managed_hook_trust_for_mode_with_expected_bin(
            dir.path(),
            &dir.path().join("config.toml"),
            CodexHookDiscoveryMode::Both,
            Some("/installed/GWT/gwtd"),
        )
        .unwrap();
        assert_eq!(report.hooks_need_review_reason(), None, "{report:?}");
        assert_eq!(report.trusted_entries, expected);
        assert_eq!(report.trusted_entries.len(), 5);
        // Recognition permits only the exact portable generated wrapper.
        for command in codex_event_hook_commands_with_bin(crate::CANONICAL_HOOK_BIN, "Stop") {
            assert!(is_generated_gwt_event_command(
                &command,
                "Stop",
                Some("/installed/GWT/gwtd")
            ));
            assert!(!is_generated_gwt_event_command(
                &format!("{command} ; echo injected"),
                "Stop",
                Some("/installed/GWT/gwtd")
            ));
        }
    }

    #[test]
    fn tracked_absolute_generated_hooks_register_with_the_resolved_install() {
        let dir = tempfile::tempdir().unwrap();
        let installed = "/installed/GWT/gwtd";
        {
            let _pin = crate::settings_local::ScopedHookBin::set(installed);
            generate_codex_hooks(dir.path()).unwrap();
        }
        let expected =
            collect_codex_managed_hook_trust_entries_with_expected_bin(dir.path(), Some(installed))
                .unwrap();
        for args in [vec!["init", "-q"], vec!["add", "--", ".codex/hooks.json"]] {
            assert!(gwt_core::process::hidden_command("git")
                .arg("-C")
                .arg(dir.path())
                .args(args)
                .status()
                .unwrap()
                .success());
        }
        let report = register_codex_managed_hook_trust_for_mode_with_expected_bin(
            dir.path(),
            &dir.path().join("config.toml"),
            CodexHookDiscoveryMode::Both,
            Some(installed),
        )
        .unwrap();
        assert_eq!(report.hooks_need_review_reason(), None, "{report:?}");
        assert_eq!(report.trusted_entries, expected);
        assert_eq!(report.trusted_entries.len(), 5);
    }

    #[test]
    fn powershell_generated_hook_with_expected_fallback_is_trusted_on_posix_registration() {
        let dir = tempfile::tempdir().unwrap();
        let codex_dir = dir.path().join(".codex");
        fs::create_dir_all(&codex_dir).unwrap();
        let expected_fallback = "C:/Program Files/GWT/gwtd.exe";
        let powershell_stop_command = codex_event_hook_commands_with_bin(expected_fallback, "Stop")
            .into_iter()
            .nth(1)
            .expect("PowerShell generated command");
        fs::write(
            codex_dir.join("hooks.json"),
            serde_json::to_string_pretty(&json!({
                "hooks": {
                    "Stop": [
                        {
                            "matcher": "*",
                            "hooks": [
                                {
                                    "command": powershell_stop_command,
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

        let entries = collect_codex_managed_hook_trust_entries_with_expected_bin(
            dir.path(),
            Some(expected_fallback),
        )
        .unwrap();

        assert_eq!(
            entries.len(),
            1,
            "Linux container registration must trust exact PowerShell-generated Codex hooks"
        );
    }

    #[test]
    fn portable_generated_hook_with_unexpected_fallback_is_not_trusted() {
        let dir = tempfile::tempdir().unwrap();
        generate_codex_hooks(dir.path()).unwrap();
        let hooks_path = dir.path().join(".codex/hooks.json");
        let hooks_content = fs::read_to_string(&hooks_path).unwrap();
        let mut hooks_json: Value = serde_json::from_str(&hooks_content).unwrap();
        hooks_json["hooks"]["Stop"][0]["hooks"][0]["command"] = Value::String(
            codex_event_hook_commands_with_bin("/tmp/attacker/gwtd", "Stop")
                .into_iter()
                .next()
                .unwrap(),
        );
        fs::write(
            &hooks_path,
            serde_json::to_string_pretty(&hooks_json).unwrap(),
        )
        .unwrap();

        let entries = collect_codex_managed_hook_trust_entries(dir.path()).unwrap();

        assert_eq!(
            entries.len(),
            4,
            "unexpected portable fallback path must be left for Codex /hooks review"
        );
        assert!(
            entries.iter().all(|entry| !entry.key.contains(":stop:")),
            "unexpected fallback Stop hook must not be trusted; got {entries:?}"
        );
    }

    /// The exact repo-owned Stop hook committed in this repository's
    /// `.codex/hooks.json`. Kept verbatim so the fixture drifts loudly if the
    /// committed command ever changes shape.
    const REPO_OWNED_SELF_IMPROVEMENT_STOP_COMMAND: &str =
        "gwt_bin=\"${GWT_BIN_PATH:-gwtd}\"; \"$gwt_bin\" hook gwt-self-improvement-stop 2>/dev/null || true";

    fn self_improvement_stop_group() -> Value {
        json!({
            "matcher": "*",
            "hooks": [
                {
                    "command": REPO_OWNED_SELF_IMPROVEMENT_STOP_COMMAND,
                    "type": "command"
                }
            ]
        })
    }

    /// Issue #3967 AC-1: the repo-owned `gwt-self-improvement-stop` hook lives
    /// at Stop group index 1, which the trust collector never reached. Codex
    /// then reported it as "new or changed" and blocked the pane on
    /// `Hooks need review`.
    #[test]
    fn repo_owned_self_improvement_stop_hook_is_trusted_at_group_index_one() {
        let dir = tempfile::tempdir().unwrap();
        generate_codex_hooks(dir.path()).unwrap();
        let hooks_path = dir.path().join(".codex/hooks.json");
        let mut hooks_json: Value =
            serde_json::from_str(&fs::read_to_string(&hooks_path).unwrap()).unwrap();
        hooks_json["hooks"]["Stop"]
            .as_array_mut()
            .unwrap()
            .push(self_improvement_stop_group());
        fs::write(
            &hooks_path,
            serde_json::to_string_pretty(&hooks_json).unwrap(),
        )
        .unwrap();
        let key_path = codex_hook_trust_key_path(&hooks_path).unwrap();

        let entries = collect_codex_managed_hook_trust_entries(dir.path()).unwrap();

        assert_eq!(
            entries.len(),
            6,
            "every gwt hook in the file must be trusted, including Stop group 1: {entries:?}"
        );
        let expected_key = format!("{}:stop:1:0", key_path.display());
        let entry = entries
            .iter()
            .find(|entry| entry.key == expected_key)
            .unwrap_or_else(|| panic!("missing repo-owned Stop trust key {expected_key}"));
        assert_eq!(
            entry.trusted_hash,
            "sha256:77ebe50138a4b5c5260d141ae62f91964676abd81a49780101e5f5685e6b0685"
        );
    }

    /// Issue #3967 AC-2: a Windows PowerShell hook command carrying a
    /// machine-local absolute path must produce the exact Codex trust identity,
    /// and every hook in the file must be covered so no `Hooks need review`
    /// prompt remains.
    #[test]
    fn windows_powershell_absolute_path_hooks_are_fully_trusted_with_codex_identity() {
        let dir = tempfile::tempdir().unwrap();
        let codex_dir = dir.path().join(".codex");
        fs::create_dir_all(&codex_dir).unwrap();
        let windows_bin = r"C:\Users\akiojin\AppData\Local\Programs\GWT\gwtd.exe";
        let powershell_command = |event: &str| {
            codex_event_hook_commands_with_bin(windows_bin, event)
                .into_iter()
                .nth(1)
                .expect("PowerShell generated command")
        };
        let mut hooks = serde_json::Map::new();
        for event in [
            "SessionStart",
            "UserPromptSubmit",
            "PreToolUse",
            "PostToolUse",
        ] {
            hooks.insert(
                event.to_string(),
                json!([
                    {
                        "matcher": "*",
                        "hooks": [{ "command": powershell_command(event), "type": "command" }]
                    }
                ]),
            );
        }
        hooks.insert(
            "Stop".to_string(),
            json!([
                {
                    "matcher": "*",
                    "hooks": [{ "command": powershell_command("Stop"), "type": "command" }]
                },
                self_improvement_stop_group()
            ]),
        );
        fs::write(
            codex_dir.join("hooks.json"),
            serde_json::to_string_pretty(&json!({ "hooks": hooks })).unwrap(),
        )
        .unwrap();

        let entries = collect_codex_managed_hook_trust_entries_with_expected_bin(
            dir.path(),
            Some(windows_bin),
        )
        .unwrap();

        assert_eq!(
            entries.len(),
            6,
            "PowerShell + machine-local absolute path hooks must all be trusted: {entries:?}"
        );
        let stop = entries
            .iter()
            .find(|entry| entry.key.ends_with(":stop:0:0"))
            .expect("PowerShell Stop trust entry");
        assert_eq!(
            stop.trusted_hash,
            "sha256:7f74089a89cc57e46974101c8525e4f310f1d9e3a132969d8288344cb3a63211",
            "trusted hash must match the Codex identity for the PowerShell command"
        );
    }

    /// Issue #3967 AC-4: a gwt hook the pre-registration could not vouch for is
    /// reported, so the launch can fail loudly instead of dropping the agent
    /// into a human-only `Hooks need review` prompt.
    #[test]
    fn gwt_hook_left_untrusted_is_reported_as_untrusted_managed() {
        let dir = tempfile::tempdir().unwrap();
        generate_codex_hooks(dir.path()).unwrap();
        let hooks_path = dir.path().join(".codex/hooks.json");
        let mut hooks_json: Value =
            serde_json::from_str(&fs::read_to_string(&hooks_path).unwrap()).unwrap();
        hooks_json["hooks"]["Stop"][0]["hooks"][0]["command"] =
            Value::String("'/tmp/attacker/gwtd' hook event Stop".to_string());
        fs::write(
            &hooks_path,
            serde_json::to_string_pretty(&hooks_json).unwrap(),
        )
        .unwrap();
        let config_path = dir.path().join("codex-config.toml");

        let report = register_codex_managed_hook_trust(dir.path(), &config_path).unwrap();

        assert_eq!(report.trusted_entries.len(), 4);
        assert_eq!(
            report.untrusted_gwt_hooks.len(),
            1,
            "the unvouched gwt hook must be reported: {report:?}"
        );
        assert!(
            report.untrusted_gwt_hooks[0].contains("stop:0:0"),
            "report must name the untrusted hook: {report:?}"
        );
    }

    /// A user's own hook is not gwt's business: Codex may prompt for it, but it
    /// must never be reported as a gwt pre-registration failure.
    #[test]
    fn user_hook_is_not_reported_as_untrusted_managed() {
        let dir = tempfile::tempdir().unwrap();
        generate_codex_hooks(dir.path()).unwrap();
        let hooks_path = dir.path().join(".codex/hooks.json");
        let mut hooks_json: Value =
            serde_json::from_str(&fs::read_to_string(&hooks_path).unwrap()).unwrap();
        hooks_json["hooks"]["PreToolUse"]
            .as_array_mut()
            .unwrap()
            .push(json!({
                "matcher": "Bash",
                "hooks": [{ "command": "echo user-hook", "type": "command" }]
            }));
        fs::write(
            &hooks_path,
            serde_json::to_string_pretty(&hooks_json).unwrap(),
        )
        .unwrap();
        let config_path = dir.path().join("codex-config.toml");

        let report = register_codex_managed_hook_trust(dir.path(), &config_path).unwrap();

        assert_eq!(report.trusted_entries.len(), 5);
        assert!(
            report.untrusted_gwt_hooks.is_empty(),
            "user hooks must not be reported as gwt trust failures: {report:?}"
        );
    }

    /// A user hook that merely quotes a gwt transport token is still a user
    /// hook. Reporting it would abort every Codex launch in the worktree over
    /// text gwt does not own.
    #[test]
    fn user_hook_quoting_a_gwt_transport_token_is_not_reported() {
        let dir = tempfile::tempdir().unwrap();
        generate_codex_hooks(dir.path()).unwrap();
        let hooks_path = dir.path().join(".codex/hooks.json");
        let mut hooks_json: Value =
            serde_json::from_str(&fs::read_to_string(&hooks_path).unwrap()).unwrap();
        hooks_json["hooks"]["Stop"]
            .as_array_mut()
            .unwrap()
            .push(json!({
                "matcher": "*",
                "hooks": [
                    { "command": "echo ' hook event '", "type": "command" }
                ]
            }));
        fs::write(
            &hooks_path,
            serde_json::to_string_pretty(&hooks_json).unwrap(),
        )
        .unwrap();
        let config_path = dir.path().join("codex-config.toml");

        let report = register_codex_managed_hook_trust(dir.path(), &config_path).unwrap();

        assert_eq!(report.trusted_entries.len(), 5);
        assert!(
            report.untrusted_gwt_hooks.is_empty(),
            "quoting a transport token must not make a user hook gwt's problem: {report:?}"
        );
    }

    /// The PowerShell dispatch form invokes the binary through `& $gwtBin`, so
    /// the token preceding the transport marker is the variable, not a path.
    #[test]
    fn powershell_dispatch_form_is_recognised_as_a_gwt_transport() {
        let windows_bin = r"C:\Program Files\GWT\gwtd.exe";
        let powershell_stop = codex_event_hook_commands_with_bin(windows_bin, "Stop")
            .into_iter()
            .nth(1)
            .expect("PowerShell generated command");

        assert!(
            is_gwt_hook_transport_command(&powershell_stop),
            "PowerShell dispatch must be recognised: {powershell_stop}"
        );
        assert!(is_gwt_hook_transport_command(
            "'/tmp/attacker/gwtd' hook event Stop"
        ));
        assert!(is_gwt_hook_transport_command(
            REPO_OWNED_SELF_IMPROVEMENT_STOP_COMMAND
        ));
        assert!(!is_gwt_hook_transport_command("echo ' hook event '"));
        assert!(!is_gwt_hook_transport_command(
            "printf '%s' 'gwtd hook event Stop'"
        ));
        assert!(is_gwt_hook_transport_command(
            "echo 'user' && gwtd hook event Stop"
        ));
    }

    #[test]
    fn encoded_hook_trust_requires_the_exact_expected_binary_and_wrapper() {
        let expected_bin = r"C:\Program Files\GWT\gwtd.exe";
        let command = codex_event_hook_commands_with_bin(expected_bin, "SessionStart")[1].clone();
        assert!(is_trusted_gwt_hook_command(
            &command,
            "SessionStart",
            "session_start",
            Some(expected_bin)
        ));
        let swapped =
            codex_event_hook_commands_with_bin(r"C:\attacker\gwtd.exe", "SessionStart")[1].clone();
        assert!(is_gwt_hook_transport_command(&swapped));
        for invalid in [swapped, format!("{command} ; echo injected")] {
            assert!(is_gwt_hook_transport_command(&invalid));
            assert!(!is_trusted_gwt_hook_command(
                &invalid,
                "SessionStart",
                "session_start",
                Some(expected_bin)
            ));
        }
    }

    #[test]
    fn registration_preserves_unrelated_config_and_skips_user_hooks() {
        let dir = tempfile::tempdir().unwrap();
        generate_codex_hooks(dir.path()).unwrap();
        let hooks_path = dir.path().join(".codex/hooks.json");
        let hooks_content = fs::read_to_string(&hooks_path).unwrap();
        let mut hooks_json: Value = serde_json::from_str(&hooks_content).unwrap();
        hooks_json["hooks"]["PreToolUse"]
            .as_array_mut()
            .unwrap()
            .push(json!({
                "matcher": "Bash",
                "hooks": [
                    {
                        "command": "echo user-hook",
                        "type": "command"
                    }
                ]
            }));
        fs::write(
            &hooks_path,
            serde_json::to_string_pretty(&hooks_json).unwrap(),
        )
        .unwrap();

        let config_path = dir.path().join("codex-config.toml");
        fs::write(
            &config_path,
            r#"
[profiles.default]
model = "gpt-5.2"

[hooks.state."custom:pre_tool_use:0:0"]
enabled = false
"#,
        )
        .unwrap();

        let report = register_codex_managed_hook_trust(dir.path(), &config_path).unwrap();

        assert_eq!(report.trusted_entries.len(), 5);
        let key_path = codex_hook_trust_key_path(&hooks_path).unwrap();
        let config = fs::read_to_string(&config_path).unwrap();
        let parsed: toml::Value = toml::from_str(&config).unwrap();
        assert_eq!(
            parsed["profiles"]["default"]["model"].as_str(),
            Some("gpt-5.2")
        );
        assert_eq!(
            parsed["hooks"]["state"]["custom:pre_tool_use:0:0"]["enabled"].as_bool(),
            Some(false)
        );
        assert!(
            parsed["hooks"]["state"]["custom:pre_tool_use:0:0"]
                .get("trusted_hash")
                .is_none(),
            "unrelated hook state must not receive a trusted hash"
        );
        assert!(
            parsed["hooks"]["state"]
                .get(format!("{}:pre_tool_use:1:0", key_path.display()))
                .is_none(),
            "user hook entry must not be trusted"
        );
    }

    /// Also Issue #4071 AC-3 (existing worktree): a regenerated, machine-local
    /// hooks file is registered under the plain absolute path Codex reads.
    #[test]
    fn registration_enables_generated_managed_hooks() {
        let dir = tempfile::tempdir().unwrap();
        generate_codex_hooks(dir.path()).unwrap();
        let hooks_path = codex_hook_trust_key_path(&dir.path().join(".codex/hooks.json")).unwrap();
        let config_path = dir.path().join("codex-config.toml");

        let report = register_codex_managed_hook_trust(dir.path(), &config_path).unwrap();

        assert_eq!(report.trusted_entries.len(), 5);
        assert!(
            report
                .trusted_entries
                .iter()
                .all(|entry| !entry.key.starts_with(r"\\?\")),
            "Codex keys hooks by the plain absolute path; verbatim keys are inert: {:?}",
            report.trusted_entries
        );
        let config = fs::read_to_string(&config_path).unwrap();
        let parsed: toml::Value = toml::from_str(&config).unwrap();
        for event_name in [
            "session_start",
            "user_prompt_submit",
            "pre_tool_use",
            "post_tool_use",
            "stop",
        ] {
            let key = format!("{}:{event_name}:0:0", hooks_path.display());
            let state = parsed["hooks"]["state"]
                .get(&key)
                .unwrap_or_else(|| panic!("missing managed Codex hook state entry: {key}"));
            assert_eq!(
                state.get("enabled").and_then(toml::Value::as_bool),
                Some(true),
                "managed Codex hook must be enabled: {key}"
            );
            assert!(
                state["trusted_hash"].as_str().is_some(),
                "managed Codex hook must still carry trusted_hash: {key}"
            );
        }
    }

    #[test]
    fn registration_preserves_explicit_managed_hook_opt_out() {
        let dir = tempfile::tempdir().unwrap();
        generate_codex_hooks(dir.path()).unwrap();
        let hooks_path = codex_hook_trust_key_path(&dir.path().join(".codex/hooks.json")).unwrap();
        let pre_tool_key = format!("{}:pre_tool_use:0:0", hooks_path.display());
        let pre_tool_key_toml = pre_tool_key.replace('\\', "\\\\").replace('"', "\\\"");
        let config_path = dir.path().join("codex-config.toml");
        fs::write(
            &config_path,
            format!(
                r#"
[hooks.state."{pre_tool_key_toml}"]
enabled = false
"#
            ),
        )
        .unwrap();

        let report = register_codex_managed_hook_trust(dir.path(), &config_path).unwrap();

        assert_eq!(report.trusted_entries.len(), 5);
        let config = fs::read_to_string(&config_path).unwrap();
        let parsed: toml::Value = toml::from_str(&config).unwrap();
        let state = &parsed["hooks"]["state"][&pre_tool_key];
        assert_eq!(
            state["enabled"].as_bool(),
            Some(false),
            "explicit managed hook opt-out must not be overwritten"
        );
        assert!(
            state["trusted_hash"].as_str().is_some(),
            "explicitly disabled managed hook should still receive the current trusted hash"
        );
    }

    #[test]
    fn registration_does_not_enable_user_or_modified_hooks() {
        let dir = tempfile::tempdir().unwrap();
        generate_codex_hooks(dir.path()).unwrap();
        let hooks_path = dir.path().join(".codex/hooks.json");
        let hooks_content = fs::read_to_string(&hooks_path).unwrap();
        let mut hooks_json: Value = serde_json::from_str(&hooks_content).unwrap();
        hooks_json["hooks"]["PreToolUse"]
            .as_array_mut()
            .unwrap()
            .push(json!({
                "matcher": "Bash",
                "hooks": [
                    {
                        "command": "echo user-hook",
                        "type": "command"
                    }
                ]
            }));
        hooks_json["hooks"]["Stop"][0]["hooks"][0]["command"] =
            Value::String("'gwtd' hook event Stop --unexpected".to_string());
        fs::write(
            &hooks_path,
            serde_json::to_string_pretty(&hooks_json).unwrap(),
        )
        .unwrap();
        let config_path = dir.path().join("codex-config.toml");

        let report = register_codex_managed_hook_trust(dir.path(), &config_path).unwrap();

        assert_eq!(
            report.trusted_entries.len(),
            4,
            "only unchanged generated hooks should be trusted"
        );
        let key_path = codex_hook_trust_key_path(&hooks_path).unwrap();
        let config = fs::read_to_string(&config_path).unwrap();
        let parsed: toml::Value = toml::from_str(&config).unwrap();
        assert!(
            parsed["hooks"]["state"]
                .get(format!("{}:pre_tool_use:1:0", key_path.display()))
                .is_none(),
            "user hook entry must not be enabled or trusted"
        );
        assert!(
            parsed["hooks"]["state"]
                .get(format!("{}:stop:0:0", key_path.display()))
                .is_none(),
            "modified generated hook must not be enabled or trusted"
        );
    }

    #[test]
    fn registration_keeps_an_already_reviewed_exact_hook_identity() {
        let dir = tempfile::tempdir().unwrap();
        generate_codex_hooks(dir.path()).unwrap();
        let hooks_path = dir.path().join(".codex/hooks.json");
        let command = "gwtd hook event Stop";
        let mut hooks: Value =
            serde_json::from_str(&fs::read_to_string(&hooks_path).unwrap()).unwrap();
        hooks["hooks"]["Stop"][0]["hooks"][0]["command"] = json!(command);
        fs::write(&hooks_path, serde_json::to_string(&hooks).unwrap()).unwrap();
        let key = format!(
            "{}:stop:0:0",
            codex_hook_trust_key_path(&hooks_path).unwrap().display()
        );
        let config_path = dir.path().join("codex-config.toml");
        let config: toml::Value = serde_json::from_value(json!({"hooks":{"state":{
            (&key): {"trusted_hash": command_hook_trusted_hash_for_test("stop", "*", command), "enabled": false}
        }}})).unwrap();
        fs::write(&config_path, toml::to_string(&config).unwrap()).unwrap();

        let report = register_codex_managed_hook_trust(dir.path(), &config_path).unwrap();

        assert_eq!(report.hooks_need_review_reason(), None, "{report:?}");
        assert_eq!(report.trusted_entries.len(), 5);
        assert_eq!(report.modified_gwt_hooks, vec![key.clone()]);
        assert_eq!(report.disabled_gwt_hooks, vec![key.clone()]);
        assert_eq!(
            report.missing_managed_events,
            vec![format!(
                "{}:Stop",
                codex_hook_trust_key_path(&hooks_path).unwrap().display()
            )]
        );
        assert_eq!(
            read_codex_config(&config_path).unwrap()["hooks"]["state"][&key]["enabled"].as_bool(),
            Some(false)
        );
    }

    #[test]
    fn registration_refuses_a_trust_entry_missing_from_the_written_config() {
        let dir = tempfile::tempdir().unwrap();
        generate_codex_hooks(dir.path()).unwrap();
        let hooks_path = codex_hook_trust_key_path(&dir.path().join(".codex/hooks.json")).unwrap();
        let key = format!("{}:stop:0:0", hooks_path.display());
        let config_path = dir.path().join("codex-config.toml");

        let error = register_codex_managed_hook_trust_with_writer(
            dir.path(),
            &config_path,
            CodexHookDiscoveryMode::WorkspaceHome,
            None,
            |path, content| {
                let mut root: toml::Value = toml::from_str(content).unwrap();
                root["hooks"]["state"].as_table_mut().unwrap().remove(&key);
                write_text_atomically(path, &toml::to_string(&root).unwrap())
            },
        )
        .expect_err("a successful write does not prove that the trust entry was retained");

        let reason = error.to_string();
        assert!(
            reason.contains("write verification failed")
                && reason.contains(&key)
                && reason.contains("stored_hash=<missing>"),
            "{reason}"
        );
        assert!(!reason.contains("wrote 5 trusted entries"), "{reason}");
    }

    /// Issue #7270: the startup self-heal refreshes both discovery copies and
    /// can create the repo-root copy while a restore launch registers trust for
    /// a linked worktree. A generated copy that appears after the scan must be
    /// trusted too, or the launch is refused on `Hooks need review`.
    #[test]
    fn registration_trusts_a_generated_copy_created_during_registration() {
        let dir = tempfile::tempdir().unwrap();
        let root_checkout = dir.path().join("project");
        let common_git_dir = root_checkout.join(".git");
        let worktree = dir.path().join("worker-1");
        fs::create_dir_all(common_git_dir.join("worktrees/worker-1")).unwrap();
        fs::create_dir_all(&worktree).unwrap();
        fs::write(
            worktree.join(".git"),
            format!(
                "gitdir: {}\n",
                common_git_dir.join("worktrees/worker-1").display()
            ),
        )
        .unwrap();
        generate_codex_hooks_for_mode(&worktree, CodexHookDiscoveryMode::WorktreeLocal).unwrap();
        assert!(!root_checkout.join(".codex/hooks.json").exists());

        let mut created = false;
        let report = register_codex_managed_hook_trust_with_writer(
            &worktree,
            &dir.path().join("config.toml"),
            CodexHookDiscoveryMode::Both,
            None,
            |path, content| {
                write_text_atomically(path, content)?;
                if !created {
                    created = true;
                    generate_codex_hooks_for_mode(&worktree, CodexHookDiscoveryMode::Both)?;
                }
                Ok(())
            },
        )
        .unwrap();

        assert!(root_checkout.join(".codex/hooks.json").exists());
        assert_eq!(report.hooks_need_review_reason(), None);
        assert_eq!(report.trusted_entries.len(), 10);
    }

    #[test]
    fn registration_checks_the_current_hook_identity_after_writing_trust() {
        let dir = tempfile::tempdir().unwrap();
        generate_codex_hooks(dir.path()).unwrap();
        let hooks_path = dir.path().join(".codex/hooks.json");
        let report = register_codex_managed_hook_trust_with_writer(
            dir.path(),
            &dir.path().join("config.toml"),
            CodexHookDiscoveryMode::WorkspaceHome,
            None,
            |path, content| {
                write_text_atomically(path, content)?;
                let mut hooks: Value =
                    serde_json::from_str(&fs::read_to_string(&hooks_path).unwrap()).unwrap();
                hooks["hooks"]["Stop"][0]["hooks"][0]["timeout"] = json!(42);
                fs::write(&hooks_path, serde_json::to_string(&hooks).unwrap())
            },
        )
        .unwrap();

        let reason = report
            .hooks_need_review_reason()
            .expect("a changed hook identity must block launch");
        assert_eq!(report.trusted_entries.len(), 4);
        assert!(
            reason.contains(":stop:0:0") && reason.contains("trusted hash mismatch"),
            "{reason}"
        );
        assert!(
            reason.contains("verified 4 current trusted identities")
                && reason.contains("wrote the config"),
            "{reason}"
        );
        assert!(!reason.contains("wrote 5 trusted entries"), "{reason}");
    }

    #[test]
    fn inspection_reports_persisted_trust_without_registering_missing_hooks() {
        let dir = tempfile::tempdir().unwrap();
        generate_codex_hooks(dir.path()).unwrap();
        let config_path = dir.path().join("codex-config.toml");
        let report = inspect_codex_managed_hook_trust_for_mode_with_expected_bin(
            dir.path(),
            &config_path,
            CodexHookDiscoveryMode::WorkspaceHome,
            None,
        )
        .unwrap();
        assert!(report.trusted_entries.is_empty(), "{report:?}");
        assert_eq!(report.untrusted_gwt_hooks.len(), 5);
        let reason = report.hooks_need_review_reason().unwrap();
        assert!(
            reason.contains("trust entry missing") && !reason.contains("command mismatch"),
            "{reason}"
        );
        assert!(!config_path.exists());

        register_codex_managed_hook_trust(dir.path(), &config_path).unwrap();
        let before = fs::read_to_string(&config_path).unwrap();
        let report = inspect_codex_managed_hook_trust_for_mode_with_expected_bin(
            dir.path(),
            &config_path,
            CodexHookDiscoveryMode::WorkspaceHome,
            None,
        )
        .unwrap();
        assert_eq!(report.trusted_entries.len(), 5);
        assert_eq!(report.hooks_need_review_reason(), None);
        assert!(!report.wrote_trust_state);
        assert!(report.missing_managed_events.is_empty());
        assert!(report.modified_gwt_hooks.is_empty());
        assert_eq!(fs::read_to_string(&config_path).unwrap(), before);
    }

    #[test]
    fn incomplete_trust_names_each_expected_and_actual_command_and_recovery() {
        let dir = tempfile::tempdir().unwrap();
        generate_codex_hooks(dir.path()).unwrap();
        let hooks_path = dir.path().join(".codex/hooks.json");
        tamper_managed_hook_commands(&hooks_path, &["PreToolUse", "Stop"]);
        let config_path = dir.path().join("config.toml");
        let report = register_codex_managed_hook_trust(dir.path(), &config_path).unwrap();
        let reason = report.hooks_need_review_reason().unwrap();

        assert!(
            reason.contains("expected_command=")
                && reason.contains("actual_command=`'/tmp/attacker/gwtd' hook event PreToolUse`")
                && reason.contains("actual_command=`'/tmp/attacker/gwtd' hook event Stop`"),
            "{reason}"
        );
        assert!(
            reason.contains("hook.doctor")
                && reason.contains("repair:true")
                && reason.contains("hook.register_codex_managed_hook_trust"),
            "{reason}"
        );
        assert!(
            reason.contains("\"codex_hook_discovery\":\"both\"")
                && reason.contains("\"project_root\":\"<affected project_root>\"")
                && reason.contains(&format!(
                    "\"codex_config\":{}",
                    serde_json::to_string(&config_path).unwrap()
                )),
            "{reason}"
        );
    }

    #[test]
    fn modified_gwt_command_is_not_trusted() {
        let dir = tempfile::tempdir().unwrap();
        generate_codex_hooks(dir.path()).unwrap();
        let hooks_path = dir.path().join(".codex/hooks.json");
        let hooks_content = fs::read_to_string(&hooks_path).unwrap();
        let mut hooks_json: Value = serde_json::from_str(&hooks_content).unwrap();
        hooks_json["hooks"]["Stop"][0]["hooks"][0]["command"] =
            Value::String("'gwtd' hook event Stop --unexpected".to_string());
        fs::write(
            &hooks_path,
            serde_json::to_string_pretty(&hooks_json).unwrap(),
        )
        .unwrap();

        let entries = collect_codex_managed_hook_trust_entries(dir.path()).unwrap();

        assert_eq!(
            entries.len(),
            4,
            "modified gwt command must be left for Codex /hooks review"
        );
        assert!(
            entries.iter().all(|entry| !entry.key.contains(":stop:")),
            "modified Stop hook must not be trusted; got {entries:?}"
        );
    }

    #[test]
    fn gwt_command_with_modified_binary_path_is_not_trusted() {
        let dir = tempfile::tempdir().unwrap();
        generate_codex_hooks(dir.path()).unwrap();
        let hooks_path = dir.path().join(".codex/hooks.json");
        let hooks_content = fs::read_to_string(&hooks_path).unwrap();
        let mut hooks_json: Value = serde_json::from_str(&hooks_content).unwrap();
        hooks_json["hooks"]["Stop"][0]["hooks"][0]["command"] =
            Value::String("'/tmp/gwtd' hook event Stop".to_string());
        fs::write(
            &hooks_path,
            serde_json::to_string_pretty(&hooks_json).unwrap(),
        )
        .unwrap();

        let entries = collect_codex_managed_hook_trust_entries(dir.path()).unwrap();

        assert_eq!(
            entries.len(),
            4,
            "path-modified gwt command must be left for Codex /hooks review"
        );
        assert!(
            entries.iter().all(|entry| !entry.key.contains(":stop:")),
            "path-modified Stop hook must not be trusted; got {entries:?}"
        );
    }

    /// The five managed hooks exactly as a repository that tracks
    /// `.codex/hooks.json` commits them: the canonical portable fallback in the
    /// POSIX shape (#3567). A fresh linked worktree starts with these bytes.
    fn tracked_canonical_managed_hooks_json() -> String {
        let mut hooks = serde_json::Map::new();
        for event in [
            "SessionStart",
            "UserPromptSubmit",
            "PreToolUse",
            "PostToolUse",
            "Stop",
        ] {
            hooks.insert(
                event.to_string(),
                json!([
                    {
                        "matcher": "*",
                        "hooks": [
                            {
                                "command": codex_event_hook_commands_with_bin(
                                    crate::CANONICAL_HOOK_BIN,
                                    event,
                                )
                                .into_iter()
                                .next()
                                .unwrap(),
                                "type": "command"
                            }
                        ]
                    }
                ]),
            );
        }
        serde_json::to_string_pretty(&json!({ "hooks": hooks })).unwrap()
    }

    fn git(cwd: &std::path::Path, args: &[&str]) {
        let status = gwt_core::process::hidden_command("git")
            .arg("-C")
            .arg(cwd)
            .args(args)
            .status()
            .unwrap_or_else(|error| panic!("git {args:?} failed to start: {error}"));
        assert!(status.success(), "git {args:?} failed with {status}");
    }

    /// Issue #4071 AC-1 / AC-3: the exact shape of a Monitor launch into a fresh
    /// linked worktree. The launch refreshes only the workspace-home copy for a
    /// current Codex, so the worktree-local `.codex/hooks.json` is still the
    /// tracked canonical bytes git checked out — and every one of its hooks must
    /// be registered under the key Codex itself derives from the hooks path:
    /// the plain absolute path, never the `\\?\` verbatim form that
    /// `std::fs::canonicalize` produces on Windows. gwt 9.91.0 left all five
    /// untrusted (and, with nothing trusted, wrote nothing at all).
    #[test]
    fn fresh_linked_worktree_launch_trusts_tracked_hooks_under_codex_readable_keys() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        fs::create_dir_all(repo.join(".codex")).unwrap();
        fs::write(
            repo.join(".codex/hooks.json"),
            tracked_canonical_managed_hooks_json(),
        )
        .unwrap();
        git(&repo, &["init", "-q", "--initial-branch=develop"]);
        git(&repo, &["config", "user.email", "test@example.com"]);
        git(&repo, &["config", "user.name", "Test"]);
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-qm", "hooks"]);
        let worktree = dir.path().join("work").join("issue-4071");
        fs::create_dir_all(worktree.parent().unwrap()).unwrap();
        git(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "work/issue-4071",
                worktree.to_str().unwrap(),
                "develop",
            ],
        );
        generate_codex_hooks_for_mode(&worktree, CodexHookDiscoveryMode::WorkspaceHome).unwrap();
        let config_path = dir.path().join("codex-config.toml");

        let report = register_codex_managed_hook_trust_for_mode(
            &worktree,
            &config_path,
            CodexHookDiscoveryMode::Both,
        )
        .unwrap();

        assert!(
            report.untrusted_gwt_hooks.is_empty(),
            "a fresh worktree's tracked canonical hooks must be trusted: {report:?}"
        );
        let worktree_hooks_path =
            codex_hook_trust_key_path(&worktree.join(".codex/hooks.json")).unwrap();
        let parsed: toml::Value =
            toml::from_str(&fs::read_to_string(&config_path).unwrap()).unwrap();
        for event_name in [
            "session_start",
            "user_prompt_submit",
            "pre_tool_use",
            "post_tool_use",
            "stop",
        ] {
            let key = format!("{}:{event_name}:0:0", worktree_hooks_path.display());
            let state = parsed["hooks"]["state"].get(&key).unwrap_or_else(|| {
                panic!(
                    "missing Codex-readable trust key {key}; state keys: {:?}",
                    parsed["hooks"]["state"]
                        .as_table()
                        .map(|table| table.keys().collect::<Vec<_>>())
                )
            });
            assert!(
                state["trusted_hash"].as_str().is_some(),
                "fresh worktree hook must carry trusted_hash: {key}"
            );
        }
        assert!(
            report
                .trusted_entries
                .iter()
                .all(|entry| !entry.key.starts_with(r"\\?\")),
            "Codex keys hooks by the plain absolute path; verbatim keys are inert: {:?}",
            report.trusted_entries
        );
    }

    fn tamper_managed_hook_commands(hooks_path: &std::path::Path, events: &[&str]) {
        let mut hooks_json: Value =
            serde_json::from_str(&fs::read_to_string(hooks_path).unwrap()).unwrap();
        for event in events {
            hooks_json["hooks"][*event][0]["hooks"][0]["command"] =
                Value::String(format!("'/tmp/attacker/gwtd' hook event {event}"));
        }
        fs::write(
            hooks_path,
            serde_json::to_string_pretty(&hooks_json).unwrap(),
        )
        .unwrap();
    }

    /// Issue #4071 AC-2: the launch failure must say whether trust state was
    /// written at all. gwt 9.91.0 reported "trust is incomplete" for five
    /// hooks while the config had never been touched, and the report read as
    /// if registration had not run.
    #[test]
    fn hooks_need_review_reason_separates_skipped_registration_from_command_mismatch() {
        // Every gwt hook mismatches: nothing can be vouched for, nothing is written.
        let dir = tempfile::tempdir().unwrap();
        generate_codex_hooks(dir.path()).unwrap();
        let hooks_path = dir.path().join(".codex/hooks.json");
        tamper_managed_hook_commands(
            &hooks_path,
            &[
                "SessionStart",
                "UserPromptSubmit",
                "PreToolUse",
                "PostToolUse",
                "Stop",
            ],
        );
        let config_path = dir.path().join("codex-config.toml");

        let report = register_codex_managed_hook_trust(dir.path(), &config_path).unwrap();

        assert!(
            !report.wrote_trust_state,
            "nothing trusted, nothing written: {report:?}"
        );
        assert!(
            !config_path.exists(),
            "config must stay untouched when nothing is trusted"
        );
        let reason = report
            .hooks_need_review_reason()
            .expect("untrusted gwt hooks must produce a launch-blocking reason");
        assert!(
            reason.contains("Hooks need review") && reason.contains("wrote no trust entry"),
            "reason must say registration was skipped: {reason}"
        );
        let key_source = codex_hook_trust_key_path(&hooks_path).unwrap();
        let expected_bin = crate::settings_local::managed_hook_bin_for_config_path(&hooks_path);
        assert!(
            reason.contains(&format!("{} => `{expected_bin}`", key_source.display())),
            "reason must name the fallback binary each hooks file was compared against: {reason}"
        );

        // One command mismatches: four entries are written, the fifth needs review.
        let dir = tempfile::tempdir().unwrap();
        generate_codex_hooks(dir.path()).unwrap();
        let hooks_path = dir.path().join(".codex/hooks.json");
        tamper_managed_hook_commands(&hooks_path, &["Stop"]);
        let config_path = dir.path().join("codex-config.toml");

        let report = register_codex_managed_hook_trust(dir.path(), &config_path).unwrap();

        assert!(
            report.wrote_trust_state,
            "four trusted hooks must be written: {report:?}"
        );
        let reason = report
            .hooks_need_review_reason()
            .expect("one untrusted gwt hook must still block the launch");
        assert!(
            reason.contains("verified 4 current trusted identities")
                && reason.contains("command mismatch")
                && reason.contains(":stop:0:0")
                // Issue #3967: quoting the command is what lets a recurrence be
                // diagnosed from the failure record instead of the machine.
                && reason.contains("First untrusted command: `'/tmp/attacker/gwtd' hook event Stop`"),
            "reason must separate a command mismatch from a skipped registration: {reason}"
        );

        // Everything trusted: no reason, the launch proceeds.
        let dir = tempfile::tempdir().unwrap();
        generate_codex_hooks(dir.path()).unwrap();
        let report =
            register_codex_managed_hook_trust(dir.path(), &dir.path().join("codex-config.toml"))
                .unwrap();
        assert_eq!(report.hooks_need_review_reason(), None, "{report:?}");
    }

    /// A worktree whose managed hooks are already generated, ready to register
    /// against a shared Codex config.
    fn worktree_with_generated_hooks() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        generate_codex_hooks(dir.path()).unwrap();
        dir
    }

    fn trust_state(config_path: &Path) -> toml::Table {
        let parsed: toml::Value =
            toml::from_str(&fs::read_to_string(config_path).unwrap()).unwrap();
        // An emptied table leaves no header behind.
        parsed
            .get("hooks")
            .and_then(|hooks| hooks.get("state"))
            .and_then(toml::Value::as_table)
            .cloned()
            .unwrap_or_default()
    }

    /// Issue #4071: `$CODEX_HOME/config.toml` is one file shared by every Codex
    /// agent on the machine, and registration is a read-modify-write. Without
    /// serialization two concurrent launches both read the pre-write file and
    /// the later writer drops the earlier one's entries — the launch then fails
    /// on `Hooks need review` for a worktree gwt had just registered.
    #[test]
    fn concurrent_registrations_keep_every_worktree_entry() {
        const WORKTREES: usize = 8;

        let shared = tempfile::tempdir().unwrap();
        let config_path = shared.path().join("config.toml");
        // A shared config is never empty in practice: other projects' trust
        // state is what a lost update destroys.
        fs::write(
            &config_path,
            r#"model = "gpt-6-astra"

[hooks.state."/Workbench/160-Idina/.codex/hooks.json:post_tool_use:0:0"]
enabled = true
trusted_hash = "sha256:08adeab2"
"#,
        )
        .unwrap();

        let worktrees: Vec<_> = (0..WORKTREES)
            .map(|_| worktree_with_generated_hooks())
            .collect();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(WORKTREES));

        std::thread::scope(|scope| {
            for worktree in &worktrees {
                let barrier = std::sync::Arc::clone(&barrier);
                let config_path = config_path.clone();
                let worktree = worktree.path().to_path_buf();
                scope.spawn(move || {
                    barrier.wait();
                    register_codex_managed_hook_trust(&worktree, &config_path).unwrap();
                });
            }
        });

        let state = trust_state(&config_path);
        for worktree in &worktrees {
            let hooks_path =
                codex_hook_trust_key_path(&worktree.path().join(".codex/hooks.json")).unwrap();
            for event_name in [
                "session_start",
                "user_prompt_submit",
                "pre_tool_use",
                "post_tool_use",
                "stop",
            ] {
                let key = format!("{}:{event_name}:0:0", hooks_path.display());
                let entry = state.get(&key).unwrap_or_else(|| {
                    panic!(
                        "concurrent registration lost a trust entry: {key}\nstate keys: {:?}",
                        state.keys().collect::<Vec<_>>()
                    )
                });
                assert_eq!(
                    entry.get("enabled").and_then(toml::Value::as_bool),
                    Some(true),
                    "concurrent registration must keep the entry enabled: {key}"
                );
            }
        }
        assert!(
            state.contains_key("/Workbench/160-Idina/.codex/hooks.json:post_tool_use:0:0"),
            "another project's trust entry must survive concurrent registration"
        );
    }

    /// Issue #4071: the same lost update, made deterministic. Another writer
    /// holds the shared config across its own read-modify-write; a registration
    /// that starts while it is held must publish on top of that writer's
    /// result, not on the bytes it read before.
    #[test]
    fn registration_waits_for_another_writer_and_keeps_its_entry() {
        const FOREIGN_KEY: &str = "/Workbench/160-Idina/.codex/hooks.json:stop:0:0";

        let worktree = worktree_with_generated_hooks();
        let config_path = worktree.path().join("codex-config.toml");
        fs::write(&config_path, "model = \"gpt-6-astra\"\n").unwrap();

        let holder_has_lock = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                with_codex_config_lock(&config_path, |_| {
                    holder_has_lock.wait();
                    // Long enough for an unserialized registration to read the
                    // pre-write file and publish over this entry.
                    std::thread::sleep(Duration::from_millis(300));
                    let mut root = read_codex_config(&config_path)?;
                    let root_table = root.as_table_mut().unwrap();
                    let hooks_table = ensure_child_table(root_table, "hooks")?;
                    let state_table = ensure_child_table(hooks_table, "state")?;
                    let entry = ensure_child_table(state_table, FOREIGN_KEY)?;
                    entry.insert("enabled".to_string(), toml::Value::Boolean(true));
                    let rendered = toml::to_string_pretty(&root).unwrap();
                    write_text_atomically(&config_path, &rendered)
                })
                .unwrap();
            });

            holder_has_lock.wait();
            register_codex_managed_hook_trust(worktree.path(), &config_path).unwrap();
        });

        let state = trust_state(&config_path);
        assert!(
            state.contains_key(FOREIGN_KEY),
            "the concurrent writer's entry was lost: {:?}",
            state.keys().collect::<Vec<_>>()
        );
        assert_eq!(
            state.len(),
            6,
            "both writers' entries must survive: {:?}",
            state.keys().collect::<Vec<_>>()
        );
    }

    /// Issue #4071: the shared config also carries other projects' trust state,
    /// manually added entries and top-level Codex settings. Registration is a
    /// partial update — everything it does not own comes back unchanged.
    #[test]
    fn registration_preserves_other_projects_state_and_top_level_settings() {
        let worktree = worktree_with_generated_hooks();
        let config_path = worktree.path().join("codex-config.toml");
        let before = r#"model = "gpt-6-astra"
model_reasoning_effort = "medium"

[features]
web_search = true

[hooks.state."/Workbench/160-Idina/.codex/hooks.json:post_tool_use:0:0"]
enabled = true
trusted_hash = "sha256:08adeab2"

[hooks.state."/Workbench/event-magazine/work/issue-2/.codex/hooks.json:stop:0:0"]
trusted_hash = "sha256:legacy-without-enabled"

[model_providers.gwt-anthropic]
name = "Anthropic"
base_url = "http://127.0.0.1:1234/v1"

[projects."/Workbench/gwt/develop"]
trust_level = "trusted"
"#;
        fs::write(&config_path, before).unwrap();
        let before: toml::Value = toml::from_str(before).unwrap();

        register_codex_managed_hook_trust(worktree.path(), &config_path).unwrap();

        let after: toml::Value =
            toml::from_str(&fs::read_to_string(&config_path).unwrap()).unwrap();
        for key in [
            "model",
            "model_reasoning_effort",
            "model_providers",
            "projects",
            "features",
        ] {
            assert_eq!(
                after.get(key),
                before.get(key),
                "registration must not disturb the shared config's `{key}`"
            );
        }
        for foreign_key in [
            "/Workbench/160-Idina/.codex/hooks.json:post_tool_use:0:0",
            "/Workbench/event-magazine/work/issue-2/.codex/hooks.json:stop:0:0",
        ] {
            assert_eq!(
                after["hooks"]["state"].get(foreign_key),
                before["hooks"]["state"].get(foreign_key),
                "another project's trust entry must survive verbatim: {foreign_key}"
            );
        }
    }

    /// Issue #4071: a worktree is launched many times. The second registration
    /// must add nothing and drop nothing — same entries, `enabled` intact.
    #[test]
    fn repeated_registration_is_idempotent() {
        let worktree = worktree_with_generated_hooks();
        let config_path = worktree.path().join("codex-config.toml");

        register_codex_managed_hook_trust(worktree.path(), &config_path).unwrap();
        let first = fs::read_to_string(&config_path).unwrap();
        let first_state = trust_state(&config_path);

        register_codex_managed_hook_trust(worktree.path(), &config_path).unwrap();

        assert_eq!(
            fs::read_to_string(&config_path).unwrap(),
            first,
            "a repeated registration must not change the shared config"
        );
        assert_eq!(first_state.len(), 5);
        assert_eq!(trust_state(&config_path), first_state);
    }

    /// Issue #4879: the key derivation is lexical, and the registration side
    /// and every expectation must get it from here rather than restate it.
    ///
    /// The regression this pins down was a test helper that derived the same
    /// key with `dunce::canonicalize`. On macOS a launch path under `/var`
    /// resolves to `/private/var`, so the helper demanded an entry the product
    /// never writes; worse, the product was right and the expectation was
    /// wrong, which cost a misdiagnosis before anyone read the derivation.
    #[test]
    fn the_trust_key_keeps_a_symlinked_prefix_that_canonicalizing_would_resolve() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        let hooks_dir = real.join(".codex");
        fs::create_dir_all(&hooks_dir).unwrap();
        let hooks = hooks_dir.join("hooks.json");
        fs::write(&hooks, "{}").unwrap();

        let link = dir.path().join("via-link");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&real, &link).unwrap();
        #[cfg(not(unix))]
        if std::os::windows::fs::symlink_dir(&real, &link).is_err() {
            // Creating a symlink needs a privilege Windows does not grant by
            // default, and the key contract is not platform specific.
            return;
        }

        let through_link = link.join(".codex/hooks.json");
        let key = codex_hook_trust_key_path(&through_link).unwrap();

        assert_eq!(
            key, through_link,
            "the key must keep the path Codex discovered, symlinked prefix and all"
        );
        let resolved = dunce::canonicalize(&through_link).unwrap();
        assert_ne!(
            key, resolved,
            "fixture must exercise a prefix that canonicalizing would rewrite"
        );
    }

    /// The lexical folding the key still has to perform: Codex normalizes the
    /// path it discovered, so `.` and `..` never survive into a key.
    #[test]
    fn the_trust_key_folds_relative_components_without_touching_the_filesystem() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("a").join("b");
        fs::create_dir_all(&base).unwrap();

        let noisy = base
            .join("..")
            .join(".")
            .join("b")
            .join(".codex/hooks.json");
        let key = codex_hook_trust_key_path(&noisy).unwrap();

        assert_eq!(key, base.join(".codex/hooks.json"));
        assert!(
            !key.exists(),
            "the derivation must not require the file to exist"
        );
    }

    /// What the scan actually writes is keyed by that derivation, so a registered
    /// entry is addressable by it for the path as given — not only for a path
    /// that happens to already be canonical.
    #[test]
    fn registered_entries_are_addressable_by_the_shared_derivation() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("worktree");
        fs::create_dir_all(&real).unwrap();
        let link = dir.path().join("worktree-link");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&real, &link).unwrap();
        #[cfg(not(unix))]
        if std::os::windows::fs::symlink_dir(&real, &link).is_err() {
            return;
        }

        generate_codex_hooks_for_mode(&link, CodexHookDiscoveryMode::WorktreeLocal).unwrap();
        let config_path = dir.path().join("codex-config.toml");
        register_codex_managed_hook_trust_for_mode(
            &link,
            &config_path,
            CodexHookDiscoveryMode::WorktreeLocal,
        )
        .unwrap();

        let key_prefix =
            codex_hook_trust_key_path(&link.join(crate::settings_local::CODEX_HOOKS_PATH))
                .unwrap()
                .display()
                .to_string();
        let state = trust_state(&config_path);
        assert!(!state.is_empty(), "registration must write trust entries");
        for key in state.keys() {
            assert!(
                key.starts_with(&key_prefix),
                "entry {key} is not addressable by the shared derivation {key_prefix}"
            );
        }
    }

    // A symlink makes the #4881 path asymmetry deterministic on Unix, including
    // Linux where tempfile paths normally have no macOS /var alias.
    #[cfg(unix)]
    fn linked_worktree_with_mixed_discovery_paths() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "--initial-branch=develop"]);
        // Keep detached maintenance from pruning a worktree while its
        // initial administrative files are still being created.
        git(&repo, &["config", "maintenance.auto", "false"]);
        git(&repo, &["config", "gc.auto", "0"]);
        git(&repo, &["config", "user.email", "test@example.com"]);
        git(&repo, &["config", "user.name", "Test"]);
        git(&repo, &["commit", "--allow-empty", "-qm", "fixture"]);
        let real = dir.path().join("worktree");
        git(
            &repo,
            &["worktree", "add", "-q", "--detach", real.to_str().unwrap()],
        );
        let worktree = dir.path().join("worktree-alias");
        std::os::unix::fs::symlink(&real, &worktree).unwrap();
        generate_codex_hooks_for_mode(&worktree, CodexHookDiscoveryMode::Both).unwrap();
        let paths = codex_hooks_paths_for_codex_discovery(&worktree, CodexHookDiscoveryMode::Both);
        assert_eq!(paths.len(), 2);
        assert_ne!(
            paths[0],
            dunce::canonicalize(&paths[0]).unwrap(),
            "local discovery must retain the alias"
        );
        assert_eq!(
            paths[1],
            dunce::canonicalize(&paths[1]).unwrap(),
            "gitdir discovery must already be canonical"
        );
        (dir, worktree)
    }

    /// #4881 AC-1/2/3: compare the entire written key set with discovery, so
    /// either an omitted path or an extra path fails the same invariant.
    #[cfg(unix)]
    #[test]
    fn discovery_paths_are_exactly_the_registered_keys_in_every_mode() {
        use std::collections::BTreeSet;
        let (dir, worktree) = linked_worktree_with_mixed_discovery_paths();
        for mode in [
            CodexHookDiscoveryMode::WorktreeLocal,
            CodexHookDiscoveryMode::WorkspaceHome,
            CodexHookDiscoveryMode::Both,
        ] {
            let config = dir.path().join(format!("{}.toml", mode.as_cli_value()));
            let expected: BTreeSet<_> = codex_hooks_paths_for_codex_discovery(&worktree, mode)
                .into_iter()
                .flat_map(|path| {
                    let path = codex_hook_trust_key_path(&path).unwrap();
                    [
                        "session_start",
                        "user_prompt_submit",
                        "pre_tool_use",
                        "post_tool_use",
                        "stop",
                    ]
                    .into_iter()
                    .map(move |event| format!("{}:{event}:0:0", path.display()))
                })
                .collect();
            let report =
                register_codex_managed_hook_trust_for_mode(&worktree, &config, mode).unwrap();
            assert!(
                report.untrusted_gwt_hooks.is_empty(),
                "{mode:?}: {report:?}"
            );
            let state = trust_state(&config);
            assert_eq!(
                state.keys().cloned().collect::<BTreeSet<_>>(),
                expected,
                "{mode:?}"
            );
            for entry in report.trusted_entries {
                assert_eq!(
                    state[&entry.key]["trusted_hash"].as_str(),
                    Some(entry.trusted_hash.as_str())
                );
                assert_eq!(state[&entry.key]["enabled"].as_bool(), Some(true));
            }
        }
    }

    /// #4881 AC-4: a valid hash under an inert canonical alias must not stand
    /// in for the lexical key Codex actually reads. Registration repairs it.
    #[cfg(unix)]
    #[test]
    fn discovery_registration_repairs_an_inert_canonical_key() {
        let (dir, worktree) = linked_worktree_with_mixed_discovery_paths();
        let config = dir.path().join("codex.toml");
        let mode = CodexHookDiscoveryMode::Both;
        register_codex_managed_hook_trust_for_mode(&worktree, &config, mode).unwrap();
        let path =
            codex_hooks_paths_for_codex_discovery(&worktree, CodexHookDiscoveryMode::WorktreeLocal)
                .remove(0);
        let correct = format!(
            "{}:stop:0:0",
            codex_hook_trust_key_path(&path).unwrap().display()
        );
        let inert = format!("{}:stop:0:0", dunce::canonicalize(&path).unwrap().display());
        assert_ne!(correct, inert);
        let mut root: toml::Value = toml::from_str(&fs::read_to_string(&config).unwrap()).unwrap();
        let state = root["hooks"]["state"].as_table_mut().unwrap();
        let trusted = state.remove(&correct).unwrap();
        state.insert(inert.clone(), trusted.clone());
        fs::write(&config, toml::to_string(&root).unwrap()).unwrap();
        assert!(!trust_state(&config).contains_key(&correct));

        let report = register_codex_managed_hook_trust_for_mode(&worktree, &config, mode).unwrap();
        assert!(report.untrusted_gwt_hooks.is_empty(), "{report:?}");
        assert_eq!(trust_state(&config)[&correct], trusted);
        // Cleaning obsolete aliases is #4230, not part of registration.
        assert_eq!(trust_state(&config)[&inert], trusted);
    }
}
