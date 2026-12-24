//! `gwtd hook block-cd-command` — PreToolUse hook that forbids `cd` into
//! paths outside the current worktree root.
//!
//! Ported from the retired external `cd` policy hook.

use std::path::{Path, PathBuf};

use super::{
    executed_commands::{command_name, executed_commands, Word},
    HookError, HookEvent, HookOutput,
};

/// Pure evaluation: given a raw Bash command and the worktree root,
/// return `Some(HookOutput)` if any executed `cd` leaves the root.
pub fn evaluate_bash_command(command: &str, worktree_root: &Path) -> Option<HookOutput> {
    let mut directory = ShellDirectory::default();
    for words in executed_commands(command) {
        let Some(target) = extract_cd_target(&words) else {
            continue;
        };
        if !directory.enter(&target, worktree_root) {
            return Some(HookOutput::pre_tool_use_permission(
                "\u{1F6AB} cd command outside worktree is not allowed",
                format!(
                    "Worktree is designed to complete work within the launched directory. \
                     Directory navigation outside the worktree using cd command cannot be \
                     executed.\n\nWorktree root: {root}\nTarget path: {target}\nBlocked \
                     command: {command}\n\nInstead, use absolute paths to execute commands, \
                     e.g., 'git -C /path/to/repo status' or '/path/to/script.sh'",
                    root = worktree_root.display(),
                    target = target,
                ),
            ));
        }
    }
    None
}

pub fn evaluate(event: &HookEvent, worktree_root: &Path) -> Result<HookOutput, HookError> {
    if event.tool_name.as_deref() != Some("Bash") {
        return Ok(HookOutput::Silent);
    }
    let Some(command) = event.command() else {
        return Ok(HookOutput::Silent);
    };
    Ok(evaluate_bash_command(command, worktree_root).unwrap_or(HookOutput::Silent))
}

pub fn handle() -> Result<HookOutput, HookError> {
    let Some(event) = HookEvent::read_from_stdin()? else {
        return Ok(HookOutput::Silent);
    };
    let root = crate::cli::hook::worktree::detect_cd_boundary();
    evaluate(&event, &root)
}

/// The target of a directory change, unquoted and with a leading home
/// reference resolved. `None` for any other command. An empty target is the
/// bare `cd`, which goes home.
pub(super) fn extract_cd_target(words: &[Word]) -> Option<String> {
    let name = command_name(&words.first()?.text);
    if !matches!(name.as_str(), "cd" | "chdir" | "pushd") {
        return None;
    }
    let mut operands = words[1..].iter();
    let target = loop {
        let Some(word) = operands.next() else {
            // A bare `pushd` swaps two directories that were already checked.
            return (name != "pushd").then(String::new);
        };
        match word.text.as_str() {
            "--" => break operands.next()?,
            "-" => return None,
            option if option.starts_with('-') || (name == "pushd" && option.starts_with('+')) => {}
            _ => break word,
        }
    };
    Some(expand_home(target))
}

/// `~`, `~/x`, `$HOME/x` and `${HOME}/x` name a directory the hook can
/// resolve. Any other expansion stays as written.
fn expand_home(word: &Word) -> String {
    let text = word.text.as_str();
    let tail = if word.raw.starts_with('~') {
        text.strip_prefix('~')
    } else if word.raw.starts_with('\'') {
        None
    } else {
        text.strip_prefix("$HOME")
            .or_else(|| text.strip_prefix("${HOME}"))
    };
    match (tail, gwt_config::home::home_dir()) {
        (Some(tail), Some(home)) if tail.is_empty() || tail.starts_with(['/', '\\']) => home
            .join(tail.trim_start_matches(['/', '\\']))
            .to_string_lossy()
            .into_owned(),
        _ => text.to_string(),
    }
}

/// Where relative paths of a command line resolve. A command may change
/// directory before it uses a relative path, so a path counts as inside only
/// when it is inside from both the starting and the current directory.
#[derive(Debug, Default)]
pub(super) struct ShellDirectory {
    start: Option<PathBuf>,
    current: Option<PathBuf>,
}

impl ShellDirectory {
    pub(super) fn starting_at(start: Option<&Path>) -> Self {
        Self {
            start: start.map(process_cwd_join),
            current: None,
        }
    }

    pub(super) fn bases(&self) -> Vec<PathBuf> {
        let start = self.start.clone().unwrap_or_else(process_cwd);
        let mut bases = vec![start];
        bases.extend(self.current.clone());
        bases
    }

    /// Record a directory change. Returns whether it stays in the worktree.
    pub(super) fn enter(&mut self, target: &str, worktree_root: &Path) -> bool {
        // An empty target or an unresolved home is never inside.
        if target.is_empty() || target.starts_with('~') {
            return false;
        }
        let resolved: Vec<_> = self
            .bases()
            .iter()
            .map(|base| normalize(&base.join(target)))
            .collect();
        self.current = resolved.last().cloned();
        let root = normalize(worktree_root);
        // `Path::starts_with` is component-aware: `/foobar` is not inside
        // `/foo`.
        resolved.iter().all(|path| path.starts_with(&root))
    }
}

fn process_cwd() -> PathBuf {
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn process_cwd_join(path: &Path) -> PathBuf {
    process_cwd().join(path)
}

/// Lexical path normalization (`.` and `..` removed without touching the
/// filesystem). We intentionally do NOT canonicalize via `fs::canonicalize`
/// because the target may not exist at hook-evaluation time.
fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in p.components() {
        use std::path::Component::*;
        match comp {
            ParentDir => {
                out.pop();
            }
            CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}
