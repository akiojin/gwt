//! What a `git push` from an agent's shell may change on the remote.
//!
//! Handing a work branch to its pull request stays free. Everything that skips
//! the pull request or cannot be taken back is refused: another branch's
//! commits on a shared branch, a forced update, a deleted branch, and tags
//! (SPEC managed-hooks-v2 FR-121, FR-122).

use std::path::Path;

use super::{block_git_branch_ops::git_subcommand, executed_commands::executed_argvs, HookOutput};

/// Options of `git push` whose value is a separate word.
const OPTIONS_TAKING_A_VALUE: [&str; 5] =
    ["-o", "--push-option", "--receive-pack", "--exec", "--repo"];

pub(super) fn evaluate_bash_command(command: &str, command_cwd: &Path) -> Option<HookOutput> {
    executed_argvs(command).iter().find_map(|words| {
        let (subcommand, args) = git_subcommand(words)?;
        let push = (subcommand == "push").then(|| Push::parse(args))?;
        let reason = push.refusal(
            // `git -C elsewhere push` speaks for another checkout, never this one.
            || {
                (!words.iter().any(|word| word == "-C" || word.starts_with("--git-dir")))
                    .then(|| symbolic_ref(command_cwd, "HEAD"))
                    .flatten()
            },
            || symbolic_ref(command_cwd, "refs/remotes/origin/HEAD"),
            || gwt_git::chosen_base_branch(command_cwd),
        )?;
        Some(HookOutput::pre_tool_use_permission(
            format!("\u{1F6AB} {reason}"),
            format!(
                "Push this session's own work branch (`git push -u origin <branch>`) and hand it over with the JSON operation `pr.create`. To take in a newer base, merge it instead of rewriting what was pushed. When the person wants this exact push, ask them to run it in their own terminal.\n\nBlocked command: {command}"
            ),
        ))
    })
}

#[derive(Default)]
struct Push<'a> {
    force: bool,
    lease: bool,
    delete: bool,
    tags: bool,
    every_branch: bool,
    refspecs: Vec<&'a str>,
}

impl<'a> Push<'a> {
    fn parse(args: &'a [String]) -> Self {
        let mut push = Self::default();
        let mut positional = Vec::new();
        let mut repo_option = false;
        let mut words = args.iter().map(String::as_str);
        let mut options = true;
        while let Some(word) = words.next() {
            if !options || !word.starts_with('-') || word == "-" {
                positional.push(word);
                continue;
            }
            repo_option |= word == "--repo" || word.starts_with("--repo=");
            if OPTIONS_TAKING_A_VALUE.contains(&word) {
                words.next();
                continue;
            }
            match word {
                "--" => options = false,
                "--force" => push.force = true,
                "--delete" => push.delete = true,
                "--tags" | "--follow-tags" => push.tags = true,
                "--all" | "--branches" => push.every_branch = true,
                "--mirror" | "--prune" => push.delete = true,
                _ if word.starts_with("--force-with-lease") => push.lease = true,
                _ if word.starts_with("--") => {}
                // `-fu` is `-f -u`. `-o` takes the rest of its word as a value.
                _ => {
                    for flag in word[1..].chars().take_while(|flag| *flag != 'o') {
                        push.force |= flag == 'f';
                        push.delete |= flag == 'd';
                    }
                }
            }
        }
        // The first word names the remote, unless an option already did.
        push.refspecs = positional
            .into_iter()
            .skip(usize::from(!repo_option))
            .collect();
        push
    }

    fn refusal(
        &self,
        current: impl FnOnce() -> Option<String>,
        default: impl FnOnce() -> Option<String>,
        chosen: impl FnOnce() -> Option<String>,
    ) -> Option<&'static str> {
        let destinations: Vec<_> = self
            .refspecs
            .iter()
            .map(|refspec| {
                let (from, to) = refspec
                    .trim_start_matches('+')
                    .split_once(':')
                    .unwrap_or_else(|| {
                        let whole = refspec.trim_start_matches('+');
                        (whole, whole)
                    });
                (from, to.strip_prefix("refs/heads/").unwrap_or(to))
            })
            .collect();
        if self.force || self.refspecs.iter().any(|refspec| refspec.starts_with('+')) {
            return Some("Forced pushes are not allowed");
        }
        if self.delete
            || destinations
                .iter()
                .any(|(from, to)| from.is_empty() && !to.is_empty())
        {
            return Some("Deleting branches on the remote is not allowed");
        }
        if self.tags
            || destinations.iter().any(|(_, to)| {
                *to == "tag" || to.starts_with("refs/tags/") || to.starts_with("tags/")
            })
        {
            return Some("Pushing tags is not allowed");
        }
        let default = default();
        let chosen = chosen();
        let shared = |branch: &str| {
            gwt_git::branch::is_protected_branch(branch)
                || chosen.as_deref() == Some(branch)
                || default
                    .as_deref()
                    .is_some_and(|name| name.strip_prefix("origin/") == Some(branch))
        };
        // Which branches go is not written in the command.
        if self.every_branch {
            return Some("Pushing every branch at once is not allowed");
        }
        let current = current();
        let own = current.as_deref();
        let names_shared = |to: &str| match to {
            "HEAD" | "@" => own.is_some_and(shared),
            to => shared(to),
        };
        let sent: Vec<_> = if destinations.is_empty() {
            vec!["HEAD"]
        } else {
            destinations.iter().map(|(_, to)| *to).collect()
        };
        if self.lease && sent.iter().any(|to| names_shared(to)) {
            return Some("Forced pushes are not allowed");
        }
        // The checkout of the shared branch itself, as in a release, sends only
        // what was committed there.
        destinations
            .iter()
            .any(|(from, to)| {
                shared(to) && !(own == Some(*to) && (*from == *to || matches!(*from, "HEAD" | "@")))
            })
            .then_some("Pushing to a shared branch without a pull request is not allowed")
    }
}

fn symbolic_ref(cwd: &Path, name: &str) -> Option<String> {
    let output = gwt_core::process::hidden_command("git")
        .args(["symbolic-ref", "--quiet", "--short", name])
        .current_dir(cwd)
        .output()
        .ok()?;
    let name = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (output.status.success() && !name.is_empty()).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(command: &str, current: &str) -> bool {
        executed_argvs(command).iter().any(|words| {
            let Some(("push", args)) = git_subcommand(words) else {
                return false;
            };
            Push::parse(args)
                .refusal(
                    || Some(current.into()),
                    || Some("origin/trunk".into()),
                    || Some("release/next".into()),
                )
                .is_some()
        })
    }

    #[test]
    fn a_work_branch_goes_to_its_pull_request() {
        for command in [
            "git push",
            "git push -u origin work/issue-1",
            "git push origin HEAD",
            "git push origin HEAD:work/issue-1",
            "git push -u origin work/issue-1:refs/heads/work/issue-1",
            "git push --force-with-lease origin work/issue-1",
            "git push -o ci.skip origin work/issue-1",
            "git push origin feature/main",
            "git push --dry-run origin work/issue-1",
            "git merge origin/develop && git push",
            "git push -u origin \"$head\"",
            "git commit -m 'git push --force origin main'",
        ] {
            assert!(!refused(command, "work/issue-1"), "must pass: {command}");
        }
    }

    #[test]
    fn what_skips_the_pull_request_or_cannot_be_undone_is_refused() {
        for command in [
            "git push origin main",
            "git push origin HEAD:develop",
            "git push origin HEAD:refs/heads/main",
            "git push origin work/issue-1:master",
            "git push origin trunk",
            "git push origin HEAD:release/next",
            "git push --repo=origin main",
            "git push --force",
            "git push -f origin work/issue-1",
            "git push -fu origin work/issue-1",
            "git push origin +work/issue-1",
            "git push --force-with-lease origin HEAD:main",
            "git push origin --delete work/issue-2",
            "git push -d origin work/issue-2",
            "git push origin :work/issue-2",
            "git push --mirror",
            "git push --all origin",
            "git push --tags",
            "git push origin tag v1.0.0",
            "git push origin refs/tags/v1.0.0",
            "git -C ../other push origin main",
            "cargo test && git push origin main",
            "bash -c 'git push origin main'",
        ] {
            assert!(refused(command, "work/issue-1"), "must refuse: {command}");
        }
    }

    /// The release of a project commits on the shared branch and sends it.
    #[test]
    fn the_checkout_of_a_shared_branch_sends_only_itself() {
        assert!(!refused("git push origin develop", "develop"));
        assert!(!refused("git push", "develop"));
        assert!(refused("git push origin main", "develop"));
        assert!(refused("git push origin develop:main", "develop"));
        assert!(refused("git push --force-with-lease", "develop"));
    }

    #[test]
    fn another_checkout_never_counts_as_this_one() {
        let repo = tempfile::tempdir().unwrap();
        for args in [
            vec!["init", "-q"],
            vec!["symbolic-ref", "HEAD", "refs/heads/develop"],
        ] {
            assert!(gwt_core::process::hidden_command("git")
                .args(args)
                .current_dir(repo.path())
                .status()
                .unwrap()
                .success());
        }
        assert!(evaluate_bash_command("git push origin develop", repo.path()).is_none());
        assert!(evaluate_bash_command("git -C ../x push origin develop", repo.path()).is_some());
    }
}
