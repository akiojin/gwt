//! A change that hides characters is not merged without the user's word
//! (autonomous-execution-auto-merge FR-012, FR-013).
use std::{io, path::Path};

use gwt_core::decision_queue::{self as queue, AnsweredBy, GonePremise, StartAnswer};
use gwt_core::hidden_text::{in_diff, HiddenInChange};
use gwt_core::pm_authorization::OperationScope;

const SCOPE: &str = "pr.hidden_characters";
/// The first one agrees.
const OPTIONS: [&str; 2] = ["Merge it with them", "Do not merge them"];

/// What `head` adds to `base` that no review shows. Both are commits this
/// repository holds.
///
/// `--text` reads the files too that the repository calls binary, since the
/// change itself can say so.
pub(crate) fn read(repo: &Path, base: &str, head: &str) -> io::Result<HiddenInChange> {
    let output = gwt_core::process::run_git_logged(
        &[
            "-c",
            "core.quotepath=true",
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--ignore-submodules",
            "--text",
            "--unified=0",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            &format!("{base}...{head}"),
            "--",
        ],
        Some(repo),
    )?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "the change could not be read for hidden characters: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(in_diff(&output.stdout))
}

/// Which change is asked about.
pub(crate) struct Asked<'a> {
    pub branch: &'a str,
    pub issue: Option<u64>,
    /// The agent that waits for the answer. The PM is always told.
    pub session: Option<&'a str>,
}

/// Why this change may not go on, or `None`. The user is asked once about the
/// same characters, wherever the change moves them.
pub(crate) fn refusal(
    repo: &Path,
    asked: &Asked<'_>,
    hidden: &HiddenInChange,
) -> io::Result<Option<String>> {
    let target = format!("Hidden characters in branch {}", asked.branch);
    if hidden.is_empty() {
        take_back(repo, &target);
        return Ok(None);
    }
    let scope = OperationScope {
        operation: SCOPE.into(),
        params_sha256: hidden.digest(),
    };
    let places = hidden.places();
    let found = format!(
        "this change has characters that no editor or review shows, and that a program or an AI still reads:\n{places}\n"
    );
    let answer = queue::start_answers(repo, SCOPE)
        .map_err(io::Error::other)?
        .into_iter()
        .find_map(|(scoped, answer)| (scoped == scope).then_some(answer));
    match answer {
        Some(StartAnswer::Agreed { .. }) => return Ok(None),
        Some(StartAnswer::Other { text }) => {
            return Ok(Some(format!(
                "{found}The user was asked and answered: {text}\nTake them out, then send the same request again."
            )))
        }
        Some(StartAnswer::Waiting) | None => {}
    }
    let item = queue::register_start_question(
        repo,
        &queue::StartQuestion {
            scope: &scope,
            issue: asked.issue,
            target: &target,
            question: "This change has characters that nobody can see. Merge it with them?",
            materials: &format!("Branch: `{}`\n\n{places}", asked.branch),
            options: &OPTIONS,
            reason: "A program or an order for an AI can be hidden in such characters, so gwt does not merge them by itself. If you did not expect them, do not merge them.",
        },
    )
    .map_err(io::Error::other)?;
    if let Some(session) = asked.session {
        queue::attach(repo, &item.id, session).map_err(io::Error::other)?;
    }
    Ok(Some(format!(
        "{found}Take them out unless the work needs them, then send the same request again. gwt asked the user whether they may stay (decision {}); once they agree, the same request goes through.",
        item.id
    )))
}

/// The question about this branch, where the characters are gone. One that
/// cannot be taken back stays for the user to answer.
fn take_back(repo: &Path, target: &str) {
    let open = queue::list(repo, None, false).unwrap_or_default();
    for item in open.iter().filter(|item| {
        item.target == target
            && item
                .confirms
                .as_ref()
                .is_some_and(|scope| scope.operation == SCOPE)
    }) {
        let _ = queue::withdraw(
            repo,
            &item.id,
            GonePremise::Expired,
            target,
            "The characters are no longer in the change.",
            AnsweredBy::Pm,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gwt_core::test_support::ScopedGwtHome;

    fn git(repo: &Path, args: &[&str]) -> String {
        let output = gwt_core::process::hidden_command("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(repo)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    }

    /// Commit these files on top of what is there.
    fn commit(repo: &Path, files: &[(&str, &str)]) -> String {
        for (path, text) in files {
            std::fs::write(repo.join(path), text).unwrap();
        }
        git(repo, &["add", "-A"]);
        git(repo, &["commit", "-q", "-m", "change"]);
        git(repo, &["rev-parse", "HEAD"])
    }

    fn packed(text: &str) -> String {
        let hidden: String = text
            .bytes()
            .map(|byte| char::from_u32(0xe0100 + u32::from(byte)).unwrap())
            .collect();
        format!("run(`{hidden}`);\n")
    }

    /// AC-020: a repository cannot keep its own files out of the reading, and
    /// only what the change adds counts.
    #[test]
    fn the_whole_change_is_read_and_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        git(repo, &["init", "-q", "-b", "main"]);
        let old = packed("already there");
        let base = commit(repo, &[("old.js", &old), ("keep.md", "plain ✅️\n")]);
        let clean = commit(repo, &[("keep.md", "plain ✅️ سلام\n")]);
        assert!(read(repo, &base, &clean).unwrap().is_empty());
        let head = commit(
            repo,
            &[
                (".gitattributes", "*.js -diff binary\n"),
                ("new.js", &format!("// first\n{}", packed("evil"))),
            ],
        );
        let hidden = read(repo, &base, &head).unwrap();
        assert_eq!(hidden.lines.len(), 1);
        assert_eq!(
            (hidden.lines[0].path.as_str(), hidden.lines[0].line),
            ("new.js", 2)
        );
        assert!(read(repo, &base, "no-such-commit").is_err());

        // The commits can also be only in the other repository.
        let copy = tempfile::tempdir().unwrap();
        git(copy.path(), &["init", "-q"]);
        let remote = repo.display().to_string();
        git(repo, &["checkout", "-q", "-B", "main", &base]);
        git(repo, &["branch", "work", &head]);
        git(repo, &["config", "uploadpack.allowAnySHA1InWant", "true"]);
        let fetched =
            super::super::head_check::hidden_in(copy.path(), &remote, "main", &head).unwrap();
        assert_eq!(fetched, hidden);
    }

    /// AC-022: the user is asked once about the same characters, and
    /// only the user's own yes lets them pass.
    #[test]
    fn only_the_users_yes_lets_hidden_characters_pass() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        let asked = Asked {
            branch: "work/one",
            issue: Some(7),
            session: Some("agent-session"),
        };
        let change = |text: &str| {
            let added = packed(text);
            in_diff(
                format!(
                    "diff --git a/x.js b/x.js\n--- a/x.js\n+++ b/x.js\n@@ -0,0 +1 @@\n+{added}"
                )
                .as_bytes(),
            )
        };
        let cards = || queue::list(repo, None, false).unwrap();

        assert_eq!(
            refusal(repo, &asked, &HiddenInChange::default()).unwrap(),
            None
        );
        let first = refusal(repo, &asked, &change("first")).unwrap().unwrap();
        assert!(
            first.contains("`x.js`, line 1: 5 hidden characters"),
            "{first}"
        );
        assert_eq!(
            refusal(repo, &asked, &change("first")).unwrap(),
            Some(first),
            "the open question is asked once"
        );
        assert_eq!(cards().len(), 1);
        assert!(queue::session_waits(repo, "agent-session").unwrap());

        // Other characters are another question, in place of the first.
        refusal(repo, &asked, &change("other")).unwrap().unwrap();
        let open = cards();
        assert_eq!(open.len(), 1);
        queue::answer(repo, &open[0].id, OPTIONS[0], AnsweredBy::Cli).unwrap();
        assert!(
            refusal(repo, &asked, &change("other")).unwrap().is_some(),
            "a command line is not the user"
        );
        queue::answer(repo, &cards()[0].id, OPTIONS[0], AnsweredBy::User).unwrap();
        assert_eq!(refusal(repo, &asked, &change("other")).unwrap(), None);

        refusal(repo, &asked, &change("three")).unwrap().unwrap();
        queue::answer(repo, &cards()[0].id, OPTIONS[1], AnsweredBy::User).unwrap();
        let declined = refusal(repo, &asked, &change("three")).unwrap().unwrap();
        assert!(declined.contains(OPTIONS[1]), "{declined}");
        assert!(cards().is_empty(), "a no is not asked again");

        // Once they are taken out there is nothing left to ask.
        refusal(repo, &asked, &change("four")).unwrap().unwrap();
        assert_eq!(cards().len(), 1);
        assert_eq!(
            refusal(repo, &asked, &HiddenInChange::default()).unwrap(),
            None
        );
        assert!(cards().is_empty());
    }
}
