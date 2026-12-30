//! `gwtd hook block-git-branch-ops` — PreToolUse hook that forbids
//! branch-altering git commands inside a worktree.
//!
//! Ported 1:1 from the retired external branch-policy hook.
//! The pure evaluation logic ([`evaluate_bash_command`]) takes a raw
//! Bash command string and returns `Some(HookOutput)` when the hook
//! must veto the tool call, or `None` when it should allow. The CLI
//! wrapper ([`handle`]) reads the stdin event, extracts the command,
//! and delegates.

use super::{
    executed_commands::{command_name, executed_argvs},
    HookError, HookEvent, HookOutput,
};

/// Evaluate a single raw command string. Returns `Some` if any command it
/// would execute triggers a block rule, `None` if every one is allowed.
pub fn evaluate_bash_command(command: &str) -> Option<HookOutput> {
    executed_argvs(command)
        .iter()
        .find_map(|words| evaluate_words(words, command))
}

/// Wire-up from a parsed [`HookEvent`] stdin payload. Non-Bash tool calls
/// are unconditionally allowed.
pub fn evaluate(event: &HookEvent) -> Result<HookOutput, HookError> {
    if event.tool_name.as_deref() != Some("Bash") {
        return Ok(HookOutput::Silent);
    }
    let Some(command) = event.command() else {
        return Ok(HookOutput::Silent);
    };
    Ok(evaluate_bash_command(command).unwrap_or(HookOutput::Silent))
}

/// Production entry point. Reads the event from stdin and evaluates it.
pub fn handle() -> Result<HookOutput, HookError> {
    let Some(event) = HookEvent::read_from_stdin()? else {
        return Ok(HookOutput::Silent);
    };
    evaluate(&event)
}

// ---------------------------------------------------------------------------
// Command-level rules
// ---------------------------------------------------------------------------

fn evaluate_words(words: &[String], original: &str) -> Option<HookOutput> {
    let (subcommand, args) = git_subcommand(words)?;
    match subcommand {
        // Rule 1: interactive rebase against origin/main.
        "rebase"
            if args.iter().any(|arg| arg == "-i" || arg == "--interactive")
                && args.iter().any(|arg| arg == "origin/main") =>
        {
            Some(HookOutput::pre_tool_use_permission(
                "\u{1F6AB} Interactive rebase against origin/main is not allowed",
                format!(
                    "Interactive rebase against origin/main initiated by LLMs is blocked because it \
                     frequently fails and disrupts sessions.\n\nBlocked command: {original}"
                ),
            ))
        }
        // Rule 2: checkout / switch — block branch switching, allow
        // explicit file-level operations with `-- <file>`.
        "checkout" | "switch" if !(subcommand == "checkout" && is_file_level_checkout(args)) => {
            Some(HookOutput::pre_tool_use_permission(
                "\u{1F6AB} Branch switching commands (checkout/switch) are not allowed",
                format!(
                    "Worktree is designed to complete work on the launched branch. Branch operations \
                     such as git checkout and git switch cannot be executed.\n\nBlocked command: \
                     {original}"
                ),
            ))
        }
        // Rule 3: git branch — read-only forms OK, anything else blocked.
        "branch" if !is_read_only_git_branch(args) => Some(HookOutput::pre_tool_use_permission(
            "\u{1F6AB} Branch modification commands are not allowed",
            format!(
                "Worktree is designed to complete work on the launched branch. Destructive \
                 branch operations such as git branch -d, git branch -m cannot be \
                 executed.\n\nBlocked command: {original}"
            ),
        )),
        // Rule 4: git worktree — always blocked.
        "worktree" => Some(HookOutput::pre_tool_use_permission(
            "\u{1F6AB} Worktree commands are not allowed",
            format!(
                "Worktree management operations such as git worktree add/remove cannot be \
                 executed from within a worktree.\n\nBlocked command: {original}"
            ),
        )),
        _ => None,
    }
}

/// The git subcommand and its arguments, skipping the global options that may
/// sit between `git` and it.
///
/// `None` when this is not a `git` invocation or carries no subcommand (a bare
/// `git`, or `git --version`). Issue #4888: rules match this position, never a
/// word elsewhere, so a path naming `switch` is not a branch operation.
pub(super) fn git_subcommand(words: &[String]) -> Option<(&str, &[String])> {
    if command_name(words.first()?) != "git" {
        return None;
    }
    let mut index = 1;
    while let Some(word) = words.get(index) {
        if !word.starts_with('-') {
            return Some((word, &words[index + 1..]));
        }
        // A global option that takes a separate value swallows the next token,
        // which would otherwise be read as the subcommand: `git -C /tmp/switch
        // diff` must not resolve to `/tmp/switch`.
        index += 1 + usize::from(GIT_GLOBAL_OPTIONS_TAKING_A_VALUE.contains(&word.as_str()));
    }
    None
}

/// Global options whose value is a separate token. The `--opt=value` spellings
/// need no entry here because they carry their value in the same token.
const GIT_GLOBAL_OPTIONS_TAKING_A_VALUE: &[&str] = &[
    "-C",
    "-c",
    "--git-dir",
    "--work-tree",
    "--namespace",
    "--super-prefix",
    "--config-env",
    "--attr-source",
];

fn is_file_level_checkout(args: &[String]) -> bool {
    let separator = args.iter().position(|arg| arg == "--");
    let options = &args[..separator.unwrap_or(args.len())];
    if options.iter().any(|arg| {
        matches!(arg.as_str(), "--orphan" | "--detach")
            || (arg.starts_with('-') && !arg.starts_with("--") && arg.contains(['b', 'B', 'd']))
    }) {
        return false;
    }
    let paths = separator.map_or(&[][..], |index| &args[index + 1..]);
    // `-- .` and `-- *` nuke the working tree.
    if paths
        .first()
        .is_some_and(|path| path.starts_with(['.', '*']))
        || paths
            .iter()
            .any(|path| matches!(path.as_str(), "." | "./" | "*" | ":/"))
    {
        return false;
    }
    !paths.is_empty()
        || options
            .iter()
            .any(|arg| arg == "--theirs" || arg == "--ours")
}

/// Long `git branch` options that only read. An option missing here is
/// treated as a modification.
const READ_ONLY_BRANCH_OPTIONS: &[&str] = &[
    "--list",
    "--show-current",
    "--all",
    "--remotes",
    "--contains",
    "--no-contains",
    "--merged",
    "--no-merged",
    "--points-at",
    "--format",
    "--sort",
    "--abbrev",
    "--no-abbrev",
    "--verbose",
    "--color",
    "--no-color",
    "--column",
    "--no-column",
    "--ignore-case",
    "--omit-empty",
];

fn is_read_only_git_branch(args: &[String]) -> bool {
    // With any of these, a bare operand is a pattern or a commit. Without,
    // `git branch -v name` creates a branch.
    let mut lists = false;
    let mut operand = false;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if let Some(cluster) = arg.strip_prefix('-').filter(|rest| !rest.starts_with('-')) {
            if cluster.is_empty() || !cluster.chars().all(|flag| "arvi".contains(flag)) {
                return false;
            }
            lists |= cluster.contains(['a', 'r']);
        } else if arg.starts_with("--") {
            let (name, value) = match arg.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (arg.as_str(), None),
            };
            if !READ_ONLY_BRANCH_OPTIONS.contains(&name) {
                return false;
            }
            lists |= matches!(
                name,
                "--list"
                    | "--all"
                    | "--remotes"
                    | "--contains"
                    | "--no-contains"
                    | "--merged"
                    | "--no-merged"
                    | "--points-at"
            );
            if value.is_none() && matches!(name, "--format" | "--sort" | "--points-at") {
                args.next();
            }
        } else {
            operand = true;
        }
    }
    lists || !operand
}
