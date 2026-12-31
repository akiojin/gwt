//! Which hooks in the AI tools' settings gwt wrote itself
//! (hook-registration-ownership FR-011, FR-015 to FR-017).
//!
//! A hook in gwt's own form may still be the user's, so the form proves
//! nothing. What gwt wrote is recorded here at the moment it is written, one
//! ledger for each settings file. The ledger is kept with gwt's own data: an
//! agent works in the worktree and could claim the user's hooks for gwt there.
//!
//! So far this only records and reports. Which hooks gwt rewrites is still
//! decided by their form, until the ledgers in real use are known to cover
//! every hook that gwt has to keep up to date.

use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use gwt_core::timestamp::UtcTimestamp;
use gwt_skills::settings_local::{GeneratedHook, HookConfigWrite};
use serde::{Deserialize, Serialize};

const SCHEMA_VERSION: u32 = 1;

/// Why gwt takes a hook for its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OwnershipEvidence {
    /// gwt added it where there was none.
    Written,
    /// It was there before this ledger, it was the only one for its event, and
    /// gwt has a record of its own agent at work in that worktree.
    AgentRecord,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OwnedHook {
    #[serde(flatten)]
    pub hook: GeneratedHook,
    pub evidence: OwnershipEvidence,
    /// When gwt wrote this definition, or found it.
    pub recorded_at: UtcTimestamp,
    pub gwt_version: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct HookLedger {
    schema_version: u32,
    settings: PathBuf,
    /// Tells a worktree from an earlier one at the same place.
    checkout: Option<CheckoutMark>,
    owned: Vec<OwnedHook>,
    /// In gwt's form without evidence. Only the user can give them to gwt.
    unproven: Vec<GeneratedHook>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct CheckoutMark {
    git_dir: String,
    created: u64,
}

/// Record what a regeneration wrote. The hooks work without the ledger, so a
/// failure here is logged and never stops a launch.
pub(crate) fn settle(writes: &[HookConfigWrite]) {
    for write in writes {
        if let Err(error) = settle_in(&ledger_dir(), write, || agent_worked_for(&write.path)) {
            tracing::warn!(settings = %write.path.display(), %error, "hook ledger was not updated");
        }
    }
}

fn settle_in(
    ledgers: &Path,
    write: &HookConfigWrite,
    worked_here: impl FnOnce() -> bool,
) -> io::Result<()> {
    let path = ledger_path(ledgers, &write.path);
    let current = read(&path)?;
    let checkout = checkout_mark(&write.path);
    let previous = current.filter(|ledger| ledger.checkout == checkout);
    let settled = match &previous {
        Some(ledger) => write.before == write.after && ledger.holds_exactly(&write.after),
        None => write.after.is_empty(),
    };
    // One computer's ledger cannot say who wrote a file that Git carries to
    // the others.
    if settled || gwt_skills::settings_local::managed_hook_config_is_git_tracked(&write.path) {
        return Ok(());
    }
    let next = HookLedger {
        schema_version: SCHEMA_VERSION,
        settings: write.path.clone(),
        checkout,
        ..next_entries(previous.as_ref(), write, worked_here)
    };
    let mut bytes = serde_json::to_vec_pretty(&next).map_err(io::Error::other)?;
    bytes.push(b'\n');
    fs::create_dir_all(ledgers)?;
    gwt_core::atomic_file::write_atomic_private(&path, &bytes)
}

impl HookLedger {
    fn holds_exactly(&self, hooks: &[GeneratedHook]) -> bool {
        self.owned.len() + self.unproven.len() == hooks.len()
            && hooks.iter().all(|hook| {
                self.owned.iter().any(|known| known.hook == *hook) || self.unproven.contains(hook)
            })
    }
}

/// A hook that turns up beside a ledger is not from before it, and gwt did not
/// write it either. So the agent record only counts for the first ledger.
fn next_entries(
    previous: Option<&HookLedger>,
    write: &HookConfigWrite,
    worked_here: impl FnOnce() -> bool,
) -> HookLedger {
    let record = |hook: &GeneratedHook, evidence| OwnedHook {
        hook: hook.clone(),
        evidence,
        recorded_at: UtcTimestamp::now(),
        gwt_version: env!("CARGO_PKG_VERSION").to_string(),
    };
    let mut worked_here = previous.is_none().then_some(worked_here);
    let mut worked = None;
    let mut next = HookLedger::default();
    for hook in &write.after {
        let for_event: Vec<_> = write
            .before
            .iter()
            .filter(|found| found.event == hook.event)
            .collect();
        // What became of a hook that is no longer there as it was is told by
        // the event: gwt also moves its old ones to its present matcher.
        let same = for_event.iter().find(|found| found.same_registration(hook));
        let origins = same.map_or(for_event.as_slice(), std::slice::from_ref);
        if origins.is_empty() {
            next.owned.push(record(hook, OwnershipEvidence::Written));
            continue;
        }
        let known = previous.and_then(|ledger| {
            ledger.owned.iter().find(|known| {
                origins
                    .iter()
                    .any(|found| found.same_registration(&known.hook))
            })
        });
        if let Some(known) = known {
            next.owned.push(if known.hook.same_registration(hook) {
                OwnedHook {
                    hook: hook.clone(),
                    ..known.clone()
                }
            } else {
                record(hook, known.evidence)
            });
            continue;
        }
        if for_event.len() == 1
            && *worked.get_or_insert_with(|| worked_here.take().is_some_and(|ask| ask()))
        {
            next.owned
                .push(record(hook, OwnershipEvidence::AgentRecord));
        } else {
            next.unproven.push(hook.clone());
        }
    }
    next
}

/// What the ledger knows about the hooks in gwt's form that stand in a file.
#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct HookOwnership {
    pub ledger: LedgerState,
    pub owned: usize,
    /// gwt has no proof that it wrote them.
    pub unproven: Vec<HookPlace>,
    /// Not looked at yet. gwt does that the next time it writes the file.
    pub unrecorded: Vec<HookPlace>,
    /// Whether gwt has a record of its agent at work with this file, the proof
    /// that the unrecorded ones need. Only looked up when there are any.
    pub agent_record: Option<bool>,
    /// What these call is not found on this computer, so they let everything
    /// pass when the tool is started without gwt.
    pub not_running: Vec<HookPlace>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LedgerState {
    #[default]
    Missing,
    Present,
    Unreadable,
    /// Git tracks the settings file, so no ledger is kept for it.
    SharedByGit,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HookPlace {
    pub event: String,
    pub group: usize,
    pub handler: usize,
}

impl From<&GeneratedHook> for HookPlace {
    fn from(hook: &GeneratedHook) -> Self {
        Self {
            event: hook.event.clone(),
            group: hook.group,
            handler: hook.handler,
        }
    }
}

/// Read only: nothing is adopted, written or started for it.
pub(crate) fn observe(
    settings: &Path,
    hooks: &[GeneratedHook],
    is_missing: impl Fn(&GeneratedHook) -> bool,
) -> HookOwnership {
    let mut seen = observe_in(&ledger_dir(), settings, hooks);
    seen.not_running = hooks
        .iter()
        .filter(|hook| is_missing(hook))
        .map(Into::into)
        .collect();
    if !seen.unrecorded.is_empty() {
        if gwt_skills::settings_local::managed_hook_config_is_git_tracked(settings) {
            seen.ledger = LedgerState::SharedByGit;
        } else {
            seen.agent_record = Some(agent_worked_for(settings));
        }
    }
    seen
}

fn observe_in(ledgers: &Path, settings: &Path, hooks: &[GeneratedHook]) -> HookOwnership {
    let mut seen = HookOwnership::default();
    let ledger = match read(&ledger_path(ledgers, settings)) {
        Ok(Some(ledger)) if ledger.checkout == checkout_mark(settings) => {
            seen.ledger = LedgerState::Present;
            ledger
        }
        Ok(_) => HookLedger::default(),
        Err(_) => {
            seen.ledger = LedgerState::Unreadable;
            HookLedger::default()
        }
    };
    for hook in hooks {
        if ledger
            .owned
            .iter()
            .any(|known| known.hook.same_registration(hook))
        {
            seen.owned += 1;
        } else if ledger
            .unproven
            .iter()
            .any(|known| known.same_registration(hook))
        {
            seen.unproven.push(hook.into());
        } else {
            seen.unrecorded.push(hook.into());
        }
    }
    seen
}

fn ledger_dir() -> PathBuf {
    gwt_core::paths::gwt_home().join("hook-ledgers")
}

/// Named after the file itself: linked worktrees share the main checkout's
/// Codex hooks.
fn ledger_path(ledgers: &Path, settings: &Path) -> PathBuf {
    let settings = dunce::canonicalize(settings).unwrap_or_else(|_| settings.to_path_buf());
    ledgers.join(format!(
        "{}.json",
        gwt_core::repo_hash::compute_path_hash(&settings)
    ))
}

/// A ledger that does not read, or that a newer gwt wrote, is left as it is.
fn read(path: &Path) -> io::Result<Option<HookLedger>> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let ledger: HookLedger = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    if ledger.schema_version != SCHEMA_VERSION {
        return Err(io::Error::other(format!(
            "hook ledger version {} is not {SCHEMA_VERSION}",
            ledger.schema_version
        )));
    }
    Ok(Some(ledger))
}

/// A linked worktree has a `.git` file that is written once, when it is made.
/// A main checkout has a directory that changes all the time, and no mark.
fn checkout_mark(settings: &Path) -> Option<CheckoutMark> {
    let dot_git = settings
        .ancestors()
        .skip(1)
        .map(|dir| dir.join(".git"))
        .find(|dot_git| dot_git.exists())?;
    let metadata = fs::metadata(&dot_git).ok().filter(fs::Metadata::is_file)?;
    Some(CheckoutMark {
        git_dir: fs::read_to_string(&dot_git).ok()?.trim().to_string(),
        created: metadata
            .modified()
            .ok()?
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_secs(),
    })
}

/// Whether gwt has a record of an agent it started in a worktree that uses
/// this settings file. All linked worktrees use the main checkout's Codex
/// hooks.
fn agent_worked_for(settings: &Path) -> bool {
    let canonical = |path: &Path| dunce::canonicalize(path).ok();
    let Some(settings) = canonical(settings) else {
        return false;
    };
    let sessions_dir = gwt_core::paths::gwt_sessions_dir();
    let Ok(sessions) = gwt_agent::session_ledger::load_sessions_shared(&sessions_dir) else {
        return false;
    };
    let mut worktrees: HashMap<&Path, UtcTimestamp> = HashMap::new();
    for session in &sessions {
        let last = worktrees
            .entry(&session.worktree_path)
            .or_insert(session.created_at);
        *last = session.created_at.max(*last);
    }
    worktrees.into_iter().any(|(worktree, last)| {
        // The record may be of an earlier worktree at the same place.
        let made = checkout_mark(&worktree.join(".claude/settings.local.json"))
            .map_or(0, |checkout| checkout.created);
        if last.timestamp().cast_unsigned() < made {
            return false;
        }
        let mode = gwt_skills::CodexHookDiscoveryMode::Both;
        gwt_skills::codex_hooks_paths_for_codex_discovery(worktree, mode)
            .into_iter()
            .chain([worktree.join(".claude/settings.local.json")])
            .any(|used| canonical(&used).as_ref() == Some(&settings))
    })
}

#[cfg(test)]
#[path = "hook_ledger_tests.rs"]
mod tests;
