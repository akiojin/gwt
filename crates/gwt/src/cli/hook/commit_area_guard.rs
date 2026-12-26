//! A commit that mixes in files another member leads (agent-seat-and-conversation
//! FR-019 / FR-020).
//!
//! Members implementing in one worktree share its staging area, so what one
//! stages can slip into the commit of another. The PM's assignment record says
//! who leads which path ([`crate::assignment_scope`]); this refuses the commit
//! that takes a path led by someone else and names it.
//!
//! Only a recorded path stops anything. A file nobody leads, a member without
//! an area, a merge, a private index and anything git cannot tell all pass:
//! this prevents an accident and is not a permission to write.

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

use super::{
    executed_commands::{command_name, executed_commands, Word},
    HookEvent, HookOutput,
};
use crate::assignment_scope::{path_covers, relative_path, PathLead, WorktreeLeads};

/// Denial headline. Stable so the contract is greppable.
pub const COMMIT_AREA_SUMMARY: &str =
    "This commit takes files that another agent leads in this worktree";

/// `git -c` key that names a path the commit takes on purpose.
const INCLUDE_KEY: &str = "gwt.includePath";

const LISTED_PATHS: usize = 20;

pub(super) fn handle(event: &HookEvent, worktree_root: &Path) -> HookOutput {
    let Some(session) = super::GwtSessionId::from_env() else {
        return HookOutput::Silent;
    };
    evaluate(
        event,
        worktree_root,
        &gwt_core::paths::gwt_sessions_dir(),
        session.as_str(),
    )
}

fn evaluate(
    event: &HookEvent,
    worktree_root: &Path,
    sessions_dir: &Path,
    session_id: &str,
) -> HookOutput {
    if !matches!(
        event.tool_name.as_deref(),
        Some("Bash" | "exec_command" | "functions.exec_command")
    ) {
        return HookOutput::Silent;
    }
    let steps = match event.command() {
        // An index of its own is not the shared one.
        Some(command) if !command.contains("GIT_INDEX_FILE") => commit_steps(command),
        _ => return HookOutput::Silent,
    };
    if !steps.iter().any(|step| matches!(step, Step::Commit { .. })) {
        return HookOutput::Silent;
    }
    let leads = WorktreeLeads::saved(worktree_root, sessions_dir, session_id);
    if !leads.any_other() {
        return HookOutput::Silent;
    }
    let commits = committed_paths(&steps, &event.command_cwd(worktree_root), worktree_root);
    if mixed_in(&commits, &leads).is_empty() {
        return HookOutput::Silent;
    }
    // Refuse only on what holds now: a member whose Session ended leads nothing.
    let leads = match WorktreeLeads::settled(worktree_root, sessions_dir, session_id) {
        Ok(leads) => leads,
        Err(error) => {
            tracing::warn!(%error, "commit areas are unreadable; the commit goes ahead");
            return HookOutput::Silent;
        }
    };
    let mixed = mixed_in(&commits, &leads);
    if mixed.is_empty() {
        return HookOutput::Silent;
    }
    denial(&mixed)
}

/// The files that the commits in this command take. A merge and anything git
/// cannot tell give none.
pub(super) fn files_to_commit(event: &HookEvent, worktree_root: &Path) -> BTreeSet<String> {
    let steps = event.command().map(commit_steps).unwrap_or_default();
    if !steps.iter().any(|step| matches!(step, Step::Commit { .. })) {
        return BTreeSet::new();
    }
    committed_paths(&steps, &event.command_cwd(worktree_root), worktree_root)
        .into_iter()
        .flat_map(|commit| commit.files)
        .collect()
}

fn commit_steps(command: &str) -> Vec<Step> {
    if command.contains("commit") {
        steps(command)
    } else {
        Vec::new()
    }
}

struct Commit {
    files: BTreeSet<String>,
    /// Paths the command says it takes on purpose.
    included: Vec<String>,
}

fn mixed_in<'a>(commits: &'a [Commit], leads: &'a WorktreeLeads) -> Vec<(&'a str, &'a PathLead)> {
    commits
        .iter()
        .flat_map(|commit| {
            commit
                .files
                .iter()
                .filter(|file| !commit.included.iter().any(|path| path_covers(path, file)))
        })
        .filter_map(|file| Some((file.as_str(), leads.other_leader(file)?)))
        .collect()
}

fn denial(mixed: &[(&str, &PathLead)]) -> HookOutput {
    let mut listed = mixed
        .iter()
        .take(LISTED_PATHS)
        .map(|(file, lead)| format!("- `{file}` (`{}` is led by {})", lead.path, lead.member))
        .collect::<Vec<_>>();
    if mixed.len() > LISTED_PATHS {
        listed.push(format!("- and {} more", mixed.len() - LISTED_PATHS));
    }
    HookOutput::pre_tool_use_permission(
        COMMIT_AREA_SUMMARY,
        format!(
            "{}\n\n\
Agents in one worktree share the staging area, so files another agent staged can be beside yours. Nothing was committed or unstaged.\n\n\
1. Commit only your own files by naming them: `git commit -m \"<message>\" -- <your files>`. What others staged stays as it is.\n\
2. Leave the files above to the agent who leads them. If one needs your change, ask that agent on the Board.\n\
3. If that agent or the PM agreed that this commit takes them, name each path in the command: `git -c {INCLUDE_KEY}=<path> commit ...`.\n\n\
`scheduler.assignment.read` shows who leads which path. The PM changes it with `scheduler.assignment.set_scope`.",
            listed.join("\n")
        ),
    )
}

/// What a shell text does to the staging area, in order.
#[derive(Debug, PartialEq, Eq)]
enum Step {
    ChangeDir(String),
    Add {
        dir: Option<String>,
        specs: Vec<String>,
        /// `-A` and `-u` without a path reach the whole worktree.
        whole: bool,
        tracked_only: bool,
        ignored_too: bool,
    },
    Remove {
        dir: Option<String>,
        specs: Vec<String>,
    },
    Unstage {
        dir: Option<String>,
        specs: Vec<String>,
    },
    /// A merge and the like: its commit holds the work of others by nature.
    Combine,
    Commit {
        dir: Option<String>,
        specs: Vec<String>,
        all: bool,
        include: bool,
        included: Vec<String>,
    },
}

fn steps(command: &str) -> Vec<Step> {
    executed_commands(command)
        .iter()
        .filter_map(|words| {
            let (first, rest) = words.split_first()?;
            match command_name(&first.text).as_str() {
                "cd" => Some(Step::ChangeDir(literal(rest.first()?)?)),
                "git" => git_step(rest),
                _ => None,
            }
        })
        .collect()
}

/// A word the shell passes on as written. One it expands cannot be known here.
fn literal(word: &Word) -> Option<String> {
    let expands = word.text.contains(['$', '`']) && !word.raw.starts_with('\'');
    (!expands && !word.text.is_empty()).then(|| word.text.clone())
}

fn git_step(words: &[Word]) -> Option<Step> {
    let mut dir: Option<String> = None;
    let mut included = Vec::new();
    let mut index = 0;
    let name = loop {
        let word = words.get(index)?;
        index += 1;
        match word.text.as_str() {
            "-C" => {
                let next = literal(words.get(index)?)?;
                dir = Some(match dir {
                    Some(base) => Path::new(&base).join(next).to_string_lossy().into_owned(),
                    None => next,
                });
                index += 1;
            }
            "-c" => {
                let setting = words.get(index)?;
                if let Some((key, path)) = setting.text.split_once('=') {
                    if key.eq_ignore_ascii_case(INCLUDE_KEY) {
                        included.extend(relative_path(path));
                    }
                }
                index += 1;
            }
            "--git-dir" | "--work-tree" | "--namespace" | "--config-env" => index += 1,
            option if option.starts_with('-') => {}
            name => break name.to_string(),
        }
    };
    let words = &words[index..];
    match name.as_str() {
        "add" | "stage" => {
            let args = Args::parse(words, "", &["--chmod", "--pathspec-from-file"]);
            if args.has(&["--dry-run", "--intent-to-add"], "nN") {
                return None;
            }
            let tracked_only = args.has(&["--update"], "u");
            Some(Step::Add {
                dir,
                whole: args.specs.is_empty()
                    && (tracked_only || args.has(&["--all", "--no-ignore-removal"], "A")),
                tracked_only,
                ignored_too: args.has(&["--force"], "f"),
                specs: args.specs,
            })
        }
        "rm" | "mv" => {
            let args = Args::parse(words, "", &["--pathspec-from-file"]);
            (!args.has(&["--dry-run"], "n")).then_some(Step::Remove {
                dir,
                specs: args.specs,
            })
        }
        "reset" => {
            let args = Args::parse(words, "", &["--pathspec-from-file"]);
            (!args.has(&["--soft"], "")).then_some(Step::Unstage {
                dir,
                specs: args.specs,
            })
        }
        "restore" => {
            let args = Args::parse(words, "s", &["--source", "--pathspec-from-file"]);
            args.has(&["--staged"], "S").then_some(Step::Unstage {
                dir,
                specs: args.specs,
            })
        }
        "merge" | "cherry-pick" | "revert" | "rebase" | "pull" | "am" => Some(Step::Combine),
        "commit" => {
            // `-S<key>` and `-u<mode>` never take the next word.
            let words = &words
                .iter()
                .filter(|word| !word.text.starts_with("-S") && !word.text.starts_with("-u"))
                .cloned()
                .collect::<Vec<_>>();
            let args = Args::parse(
                words,
                "mFCct",
                &[
                    "--message",
                    "--file",
                    "--reuse-message",
                    "--reedit-message",
                    "--template",
                    "--author",
                    "--date",
                    "--fixup",
                    "--squash",
                    "--trailer",
                    "--cleanup",
                    "--pathspec-from-file",
                ],
            );
            if args.has(&["--dry-run", "--help"], "h") || args.unknown {
                return None;
            }
            Some(Step::Commit {
                dir,
                all: args.has(&["--all"], "a"),
                include: args.has(&["--include"], "i"),
                specs: args.specs,
                included,
            })
        }
        _ => None,
    }
}

/// The arguments of one git subcommand.
#[derive(Default)]
struct Args {
    long: Vec<String>,
    short: String,
    specs: Vec<String>,
    /// A path the shell or a file supplies, so the list is not complete.
    unknown: bool,
}

impl Args {
    /// `short_values` and `long_values` are the options that take a value.
    fn parse(words: &[Word], short_values: &str, long_values: &[&str]) -> Self {
        let mut args = Self::default();
        let mut only_specs = false;
        let mut words = words.iter();
        while let Some(word) = words.next() {
            let text = word.text.as_str();
            if only_specs || !text.starts_with('-') || text == "-" {
                match literal(word) {
                    Some(spec) => args.specs.push(spec),
                    None => args.unknown = true,
                }
            } else if text == "--" {
                only_specs = true;
            } else if text.starts_with("--") {
                let name = text.split_once('=').map_or(text, |(name, _)| name);
                args.unknown |= name == "--pathspec-from-file";
                args.long.push(name.to_string());
                if name == text && long_values.contains(&name) {
                    words.next();
                }
            } else {
                for (at, flag) in text.char_indices().skip(1) {
                    args.short.push(flag);
                    if short_values.contains(flag) {
                        // `-m text` takes the next word, `-mtext` its own rest.
                        if at + flag.len_utf8() == text.len() {
                            words.next();
                        }
                        break;
                    }
                }
            }
        }
        args
    }

    fn has(&self, long: &[&str], short: &str) -> bool {
        self.long.iter().any(|name| long.contains(&name.as_str()))
            || self.short.chars().any(|flag| short.contains(flag))
    }
}

/// What each commit of `steps` would hold, as far as git can tell beforehand.
fn committed_paths(steps: &[Step], cwd: &Path, worktree_root: &Path) -> Vec<Commit> {
    let mut commits = Vec::new();
    let mut cwd = cwd.to_path_buf();
    let mut staged: Option<BTreeSet<String>> = None;
    let root = real_path(worktree_root);
    for step in steps {
        let dir = match step {
            Step::ChangeDir(dir) => {
                cwd = cwd.join(dir);
                continue;
            }
            Step::Combine => return commits,
            Step::Add { dir, .. }
            | Step::Remove { dir, .. }
            | Step::Unstage { dir, .. }
            | Step::Commit { dir, .. } => dir,
        };
        let here = dir
            .as_ref()
            .map_or_else(|| cwd.clone(), |dir| cwd.join(dir));
        // Another repository or worktree has a staging area of its own.
        if !is_in_worktree(&here, &root) {
            continue;
        }
        if staged.is_none() && is_combining(&root) {
            return commits;
        }
        let staged = staged.get_or_insert_with(|| git_paths(&root, STAGED, &[]));
        match step {
            Step::Add {
                specs,
                whole,
                tracked_only,
                ignored_too,
                ..
            } => {
                let mut args = vec!["ls-files", "--full-name", "-z", "-m", "-d"];
                if !tracked_only {
                    args.push("-o");
                    if !ignored_too {
                        args.push("--exclude-standard");
                    }
                }
                if *whole {
                    staged.extend(git_paths(&root, &args, &[]));
                } else if !specs.is_empty() {
                    staged.extend(git_paths(&here, &args, specs));
                }
            }
            Step::Remove { specs, .. } if !specs.is_empty() => {
                staged.extend(git_paths(&here, TRACKED, specs));
            }
            Step::Unstage { specs, .. } => {
                let mut named = BTreeSet::new();
                for spec in specs {
                    let spec = std::slice::from_ref(spec);
                    named.extend(git_paths(&here, STAGED, spec));
                    named.extend(git_paths(&here, TRACKED, spec));
                    named.extend(git_paths(&here, UNTRACKED, spec));
                }
                if named.is_empty() {
                    // No path, or only the name of a commit.
                    staged.clear();
                } else {
                    staged.retain(|path| !named.contains(path));
                }
            }
            Step::Commit {
                specs,
                all,
                include,
                included,
                ..
            } => {
                let mut files = if specs.is_empty() {
                    std::mem::take(staged)
                } else {
                    let mut named = git_paths(&here, CHANGED, specs);
                    // Added earlier in this same command.
                    named.extend(
                        git_paths(&here, UNTRACKED, specs)
                            .into_iter()
                            .filter(|path| staged.contains(path)),
                    );
                    if *include {
                        named.append(staged);
                    } else {
                        staged.retain(|path| !named.contains(path));
                    }
                    named
                };
                if *all {
                    files.extend(git_paths(&root, CHANGED, &[]));
                }
                commits.push(Commit {
                    files,
                    included: included.clone(),
                });
            }
            Step::Remove { .. } | Step::ChangeDir(_) | Step::Combine => {}
        }
    }
    commits
}

const STAGED: &[&str] = &["diff", "--cached", "--name-only", "--no-renames", "-z"];
const CHANGED: &[&str] = &["diff", "--name-only", "--no-renames", "-z", "HEAD"];
const TRACKED: &[&str] = &["ls-files", "--full-name", "-z"];
const UNTRACKED: &[&str] = &["ls-files", "--full-name", "-z", "-o", "--exclude-standard"];

/// The paths git lists, relative to the worktree root. None when git refuses.
fn git_paths(dir: &Path, args: &[&str], specs: &[String]) -> BTreeSet<String> {
    let output = gwt_core::process::hidden_command("git")
        .args(args)
        .arg("--")
        .args(specs)
        .current_dir(dir)
        .output();
    match output {
        Ok(output) if output.status.success() => String::from_utf8_lossy(&output.stdout)
            .split('\0')
            .filter(|path| !path.is_empty())
            .map(str::to_string)
            .collect(),
        _ => BTreeSet::new(),
    }
}

/// Whether `dir` belongs to the worktree at `root`, by the nearest `.git`.
fn is_in_worktree(dir: &Path, root: &Path) -> bool {
    real_path(dir)
        .ancestors()
        .find(|dir| dir.join(".git").exists())
        .is_some_and(|found| found == root)
}

/// A merge, cherry-pick, revert or rebase waits to be concluded.
fn is_combining(root: &Path) -> bool {
    let output = gwt_core::process::hidden_command("git")
        .args(["rev-parse", "--absolute-git-dir"])
        .current_dir(root)
        .output();
    let Ok(output) = output else {
        return false;
    };
    let git_dir = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
    [
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "rebase-merge",
        "rebase-apply",
    ]
    .iter()
    .any(|name| git_dir.join(name).exists())
}

fn real_path(path: &Path) -> PathBuf {
    dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

#[cfg(test)]
#[path = "commit_area_guard_tests.rs"]
mod tests;
