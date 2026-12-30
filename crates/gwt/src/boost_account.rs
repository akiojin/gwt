//! Which account a boost may use: only one that cannot cost anything beyond
//! its plan (the boost specification, FR-008).
//!
//! The list names what is let through, not what is kept out. An account whose
//! answer to any of the questions is missing or old is not used.
//!
//! This is asked again right before each boosted start, not only when the
//! person says yes: they may turn on paid use at any time in between.

use gwt_agent::{resolve_agent_id, AgentId};
use gwt_core::{
    boost::{BoostReading, LIMIT_NEAR_PERCENT, READING_FRESH},
    timestamp::UtcTimestamp,
    usage::ProviderUsage,
};

use crate::{account_homes::is_billed_by_api_key, execution_environments::Store};

/// Why a boost leaves an account alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotForBoost {
    /// The project does not use it, or it waits for the person's yes.
    NotUsed,
    /// Nobody can tell whether this tool goes on for money at its limit.
    OtherTool,
    /// Each use is billed: an API key or a cloud provider.
    Billed,
    /// Its usage, its reset or who is signed in cannot be read now.
    NotRead,
    /// It goes on with paid use after its limit.
    PaidUseOn,
    /// Whether it does is not known.
    PaidUseUnknown,
    /// Too little is left before a limit.
    NearLimit,
}

impl NotForBoost {
    /// One line for the card and the screen.
    pub fn text(self) -> &'static str {
        match self {
            Self::NotUsed => "This project does not use this account",
            Self::OtherTool => "gwt cannot tell whether this tool goes on for money at its limit",
            Self::Billed => "Each use of this account is billed",
            Self::NotRead => "gwt cannot read the usage of this account now",
            Self::PaidUseOn => "This account goes on with paid use at its limit",
            Self::PaidUseUnknown => {
                "gwt cannot tell whether this account goes on with paid use at its limit"
            }
            Self::NearLimit => "This account is near a limit",
        }
    }
}

/// Whether a boost may use `account_id` of `store` now, and where the account
/// stands. `store` is what the project uses of this computer's accounts.
pub fn may_boost(
    store: &Store,
    account_id: &str,
    rows: &[ProviderUsage],
    now: UtcTimestamp,
) -> Result<BoostReading, NotForBoost> {
    let account = store.account(account_id).ok_or(NotForBoost::NotUsed)?;
    if !store
        .accounts_without_extra_charge(&account.tool)
        .contains(&account_id)
    {
        return Err(NotForBoost::NotUsed);
    }
    let tool = resolve_agent_id(&account.tool);
    let claude = match tool {
        Some(AgentId::ClaudeCode) => true,
        Some(AgentId::Codex) => false,
        _ => return Err(NotForBoost::OtherTool),
    };
    if is_billed_by_api_key(account) {
        return Err(NotForBoost::Billed);
    }
    let row = rows
        .iter()
        .find(|row| {
            row.provider.agent_command() == account.tool && row.pool_account() == account_id
        })
        .ok_or(NotForBoost::NotRead)?;
    // What the person changed since an older reading is not in it.
    let reading = BoostReading::of(row)
        .filter(|reading| reading.identity.is_some())
        .filter(|reading| now.signed_duration_since(reading.at).abs() <= READING_FRESH)
        .filter(|reading| reading.week_resets_at > now)
        .ok_or(NotForBoost::NotRead)?;
    let paid_use = if claude {
        row.extra_usage.as_ref().map(|extra| extra.is_enabled)
    } else {
        let paid =
            |credits: &gwt_core::usage::CodexCredits| credits.has_credits || credits.unlimited;
        row.credits.as_ref().map(paid)
    };
    match paid_use {
        None => return Err(NotForBoost::PaidUseUnknown),
        Some(true) => return Err(NotForBoost::PaidUseOn),
        Some(false) => {}
    }
    if reading.fullest_percent >= LIMIT_NEAR_PERCENT {
        return Err(NotForBoost::NearLimit);
    }
    Ok(reading)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution_environments::Account;
    use gwt_core::usage::{
        types::ExtraUsage, CodexCredits, UsageProvider, UsageState, UsageWindow, WindowKind,
    };
    use std::path::Path;

    const MINUTE: i64 = 60;
    const HOUR: i64 = 60 * MINUTE;

    fn t(secs: i64) -> UtcTimestamp {
        UtcTimestamp::from_timestamp(1_790_000_000 + secs, 0).unwrap()
    }

    /// One Claude Code and one Codex account, each on a plan.
    fn on_plans(home: &Path) -> Store {
        let sign_in = |tool: &str, file: &str, content: serde_json::Value| {
            let dir = home.join(tool);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(file), content.to_string()).unwrap();
            Account {
                id: tool.into(),
                tool: tool.into(),
                name: tool.into(),
                credential_home: Some(dir.to_string_lossy().into_owned()),
                added_at: None,
                origin: None,
                sign_in_identity: None,
                api_key_end: None,
            }
        };
        let claude = serde_json::json!({"claudeAiOauth": {"accessToken": "sample"}});
        let codex =
            serde_json::json!({"auth_mode": "chatgpt", "tokens": {"access_token": "sample"}});
        let mut store = Store::default();
        store.accounts = vec![
            sign_in("claude", ".credentials.json", claude),
            sign_in("codex", "auth.json", codex),
            Account {
                credential_home: None,
                ..sign_in("grok", "auth.json", serde_json::json!({}))
            },
        ];
        store
    }

    /// Both read a minute ago, half of the week used, and no paid use.
    fn rows() -> Vec<ProviderUsage> {
        let row = |provider: UsageProvider| ProviderUsage {
            pool_account_id: Some(provider.agent_command().into()),
            account_id: Some("fingerprint-a".into()),
            windows: vec![
                UsageWindow::new(WindowKind::FiveHour, 20.0, Some(t(HOUR))),
                UsageWindow::new(WindowKind::Weekly, 50.0, Some(t(9 * HOUR))),
            ],
            fetched_at: Some(t(-MINUTE)),
            ..ProviderUsage::degraded(provider, UsageState::Ok)
        };
        vec![
            ProviderUsage {
                extra_usage: Some(ExtraUsage::default()),
                ..row(UsageProvider::ClaudeCode)
            },
            ProviderUsage {
                credits: Some(CodexCredits::default()),
                ..row(UsageProvider::Codex)
            },
        ]
    }

    fn both(store: &Store, rows: &[ProviderUsage]) -> [Option<NotForBoost>; 2] {
        ["claude", "codex"].map(|id| may_boost(store, id, rows, t(0)).err())
    }

    #[test]
    fn a_plan_without_paid_use_is_let_through() {
        let home = tempfile::tempdir().unwrap();
        let store = on_plans(home.path());
        assert_eq!(both(&store, &rows()), [None, None]);
        let reading = may_boost(&store, "codex", &rows(), t(0)).unwrap();
        assert_eq!((reading.week_percent, reading.at), (50.0, t(-MINUTE)));
    }

    /// Everything else is kept out, and most of all what is not known.
    #[test]
    fn what_could_cost_or_is_not_known_is_kept_out() {
        use NotForBoost::*;
        let home = tempfile::tempdir().unwrap();
        let store = on_plans(home.path());
        type Change = fn(&mut ProviderUsage);
        let cases: [(&str, Change, [Option<NotForBoost>; 2]); 15] = [
            (
                "paid use on",
                |row| {
                    if let Some(extra) = &mut row.extra_usage {
                        extra.is_enabled = true;
                    }
                    if let Some(credits) = &mut row.credits {
                        credits.has_credits = true;
                    }
                },
                [Some(PaidUseOn), Some(PaidUseOn)],
            ),
            (
                "unlimited credits",
                |row| {
                    if let Some(credits) = &mut row.credits {
                        credits.unlimited = true;
                    }
                },
                [None, Some(PaidUseOn)],
            ),
            (
                "nothing said of paid use",
                |row| {
                    row.extra_usage = None;
                    row.credits = None;
                },
                [Some(PaidUseUnknown), Some(PaidUseUnknown)],
            ),
            (
                "said in the other tool's words",
                |row| {
                    let extra = row.extra_usage.take();
                    row.extra_usage = row.credits.take().map(|_| ExtraUsage::default());
                    row.credits = extra.map(|_| CodexCredits::default());
                },
                [Some(PaidUseUnknown), Some(PaidUseUnknown)],
            ),
            (
                "ten minutes old",
                |row| row.fetched_at = Some(t(-10 * MINUTE)),
                [None, None],
            ),
            (
                "older",
                |row| row.fetched_at = Some(t(-10 * MINUTE - 1)),
                [Some(NotRead), Some(NotRead)],
            ),
            (
                "from a clock ahead",
                |row| row.fetched_at = Some(t(HOUR)),
                [Some(NotRead), Some(NotRead)],
            ),
            (
                "never read",
                |row| row.fetched_at = None,
                [Some(NotRead), Some(NotRead)],
            ),
            (
                "not readable",
                |row| {
                    row.state = UsageState::Unavailable {
                        reason: String::new(),
                    }
                },
                [Some(NotRead), Some(NotRead)],
            ),
            (
                "nobody known",
                |row| row.account_id = None,
                [Some(NotRead), Some(NotRead)],
            ),
            (
                "no week",
                |row| row.windows.truncate(1),
                [Some(NotRead), Some(NotRead)],
            ),
            (
                "no reset",
                |row| row.windows[1].resets_at = None,
                [Some(NotRead), Some(NotRead)],
            ),
            (
                "a week that is over",
                |row| row.windows[1].resets_at = Some(t(0)),
                [Some(NotRead), Some(NotRead)],
            ),
            (
                "another account's row",
                |row| row.pool_account_id = Some("other".into()),
                [Some(NotRead), Some(NotRead)],
            ),
            (
                "five hours nearly used",
                |row| row.windows[0].used_percent = 90.0,
                [Some(NearLimit), Some(NearLimit)],
            ),
        ];
        for (name, change, expected) in cases {
            let mut rows = rows();
            rows.iter_mut().for_each(change);
            assert_eq!(both(&store, &rows), expected, "{name}");
        }
        assert_eq!(both(&store, &[]), [Some(NotRead), Some(NotRead)]);
        assert_eq!(may_boost(&store, "grok", &rows(), t(0)), Err(OtherTool));
        assert_eq!(may_boost(&store, "claude-9", &rows(), t(0)), Err(NotUsed));
    }

    /// The usage of a plan stays on the screen after somebody put a key in.
    #[test]
    fn a_key_is_kept_out_whatever_the_usage_says() {
        let home = tempfile::tempdir().unwrap();
        let mut store = on_plans(home.path());
        std::fs::write(
            home.path().join("claude/settings.json"),
            r#"{"env": {"ANTHROPIC_API_KEY": "sample"}}"#,
        )
        .unwrap();
        std::fs::write(
            home.path().join("codex/auth.json"),
            r#"{"auth_mode": "apikey", "OPENAI_API_KEY": "sample"}"#,
        )
        .unwrap();
        for id in ["claude", "codex"] {
            assert!(may_boost(&store, id, &rows(), t(0)).is_err(), "{id}");
        }
        store = on_plans(home.path());
        store.accounts[1].api_key_end = Some("ple".into());
        assert_eq!(
            may_boost(&store, "codex", &rows(), t(0)),
            Err(NotForBoost::Billed)
        );
    }
}
