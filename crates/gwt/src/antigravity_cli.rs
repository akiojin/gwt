//! Asking Antigravity CLI (`agy`) about its Google account, with the commands
//! Google documents (tools-and-accounts FR-049).

use std::time::{Duration, Instant};

use gwt_agent::{
    antigravity_account, parse_antigravity_models, save_antigravity_account, AntigravityAccount,
};
use gwt_core::{
    process_console::{
        self, spawn_logged_blocking_with_deadline, ProcessKind, SpawnOptions, SpawnOutput,
    },
    timestamp::UtcTimestamp,
    usage::ProviderUsage,
};

const ANSWER_LIMIT: Duration = Duration::from_secs(12);
/// How long an answer holds. A sign-in from gwt asks at once.
const ASK_AGAIN_AFTER: time::Duration = time::Duration::minutes(10);

/// Runs `agy` with these arguments, or `None` when it could not run.
type Run<'a> = &'a dyn Fn(&[&str]) -> Option<SpawnOutput>;

/// Never in a test or a relocated gwt home, which must not reach the person's
/// real sign-in.
fn run(args: &[&str]) -> Option<SpawnOutput> {
    if cfg!(test) || gwt_config::home::gwt_home_override().is_some() {
        return None;
    }
    let options = SpawnOptions::new("Ask Antigravity CLI")
        .current_dir(gwt_config::home::user_home()?)
        .capture(true, false)
        .forward_output(false);
    spawn_logged_blocking_with_deadline(
        &process_console::global(),
        ProcessKind::AgentBootstrap,
        "agy",
        args,
        options,
        Instant::now() + ANSWER_LIMIT,
    )
    .ok()
}

/// Ask again who is signed in and what they can use, unless the last answer
/// still holds. `now` asks in any case.
pub(crate) fn refresh(at_once: bool) {
    let now = UtcTimestamp::now();
    let holds = |account: &AntigravityAccount| now - account.asked_at < ASK_AGAIN_AFTER;
    if !at_once && antigravity_account().is_some_and(|account| holds(&account)) {
        return;
    }
    let Some(account) = ask(&run, now) else {
        return;
    };
    if let Err(error) = save_antigravity_account(&account) {
        tracing::warn!(%error, "what Antigravity CLI said could not be kept");
    }
}

/// `None` when the CLI is not here or gave no clear answer: what it said
/// before still counts.
fn ask(run: Run, now: UtcTimestamp) -> Option<AntigravityAccount> {
    // Google documents 0 for signed in and 1 for not.
    let status = run(&["login", "--status"])?;
    let signed_in = match status.exit_code? {
        0 => true,
        1 => false,
        _ => return None,
    };
    let models = match signed_in {
        true => run(&["models"]).filter(SpawnOutput::success),
        false => None,
    };
    let before = antigravity_account().filter(|_| signed_in);
    let email = email_in(&status.stdout).filter(|_| signed_in);
    Some(AntigravityAccount {
        asked_at: now,
        signed_in,
        // A failure to list keeps what the same account could use.
        models: models.map_or_else(
            || {
                before
                    .map(|before| before.models.clone())
                    .unwrap_or_default()
            },
            |models| parse_antigravity_models(&models.stdout),
        ),
        email,
    })
}

fn email_in(text: &str) -> Option<String> {
    text.split(|c: char| c.is_whitespace() || "()<>\"',".contains(c))
        .map(|word| word.trim_end_matches('.'))
        .find(|word| {
            word.split_once('@')
                .is_some_and(|(name, host)| !name.is_empty() && host.contains('.'))
        })
        .map(str::to_owned)
}

/// Sign out, so that the next sign-in can be another account: the CLI keeps
/// one at a time.
pub(crate) fn sign_out() -> Result<(), String> {
    let done = run(&["logout"]).is_some_and(|output| output.success());
    refresh(true);
    done.then_some(()).ok_or_else(|| {
        "Antigravity CLI could not sign out. Run `agy logout`, then try again.".into()
    })
}

/// What is left of the plan, or `None` when the CLI could not say it.
pub(crate) fn usage(now: UtcTimestamp) -> Option<ProviderUsage> {
    refresh(false);
    let row = |account: &AntigravityAccount, printed: &str| ProviderUsage {
        account_label: account.email.clone(),
        ..gwt_core::usage::antigravity::usage_row(printed, now)
    };
    let account = antigravity_account().filter(|account| account.signed_in)?;
    let printed = run(&gwt_core::usage::antigravity::COMMAND)?;
    if !printed.success() {
        // It also fails when somebody signed out in the CLI.
        refresh(true);
        return None;
    }
    Some(row(&account, &printed.stdout))
}

/// Whether the CLI said that it is signed in.
pub(crate) fn is_signed_in() -> bool {
    antigravity_account().is_some_and(|account| account.signed_in)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The CLI said that it is signed in and lists these. Needs a gwt home of
    /// the test's own.
    pub(crate) fn signed_in_with(models: &[&str]) {
        let listed: String = models.iter().map(|id| format!("{id}\tA name\n")).collect();
        save_antigravity_account(&AntigravityAccount {
            asked_at: UtcTimestamp::now(),
            signed_in: true,
            email: Some("dev@example.com".into()),
            models: parse_antigravity_models(&listed),
        })
        .unwrap();
    }

    fn said(exit_code: i32, stdout: &str) -> Option<SpawnOutput> {
        Some(SpawnOutput {
            exit_code: Some(exit_code),
            stdout: stdout.into(),
            stderr: String::new(),
            stdout_lines: 0,
            stderr_lines: 0,
        })
    }

    #[test]
    fn only_a_clear_answer_changes_what_is_known() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let now = UtcTimestamp::now();
        // As agy printed it on a real account.
        let list = "Fetching available models...\ngemini-4-hydrogen-high\tGemini Hydrogen (High)\n";
        let first = ask(
            &|args| match args {
                ["login", "--status"] => said(0, "Signed in as dev@example.com (Google OAuth).\n"),
                ["models"] => said(0, list),
                other => panic!("{other:?}"),
            },
            now,
        )
        .unwrap();
        assert!(first.signed_in);
        assert_eq!(first.email.as_deref(), Some("dev@example.com"));
        assert_eq!(first.models[0].id, "gemini-4-hydrogen");
        save_antigravity_account(&first).unwrap();

        // The CLI is gone, timed out, or answered something else.
        assert_eq!(ask(&|_| None, now), None);
        assert_eq!(ask(&|_| said(2, ""), now), None);
        // It cannot list at the moment.
        let offline = |args: &[&str]| {
            if args == ["models"] {
                said(1, "")
            } else {
                said(0, "")
            }
        };
        assert_eq!(ask(&offline, now).unwrap().models, first.models);

        let gone = ask(
            &|args| (args != ["models"]).then(|| said(1, "")).flatten(),
            now,
        )
        .unwrap();
        assert!(!gone.signed_in && gone.models.is_empty() && gone.email.is_none());
    }
}
