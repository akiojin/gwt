//! Which account a boost may use: only one that cannot cost anything beyond
//! its plan (the boost specification, FR-008).
//!
//! The list names what is let through, not what is kept out. An account whose
//! answer to any of the questions is missing or old is not used.
//!
//! This is asked again right before each boosted start, not only when the
//! person says yes: they may turn on paid use at any time in between.

use std::path::{Path, PathBuf};

use gwt_agent::{resolve_agent_id, AgentId};
use gwt_core::{
    boost::{BoostReading, LIMIT_NEAR_PERCENT, READING_FRESH},
    timestamp::UtcTimestamp,
    usage::{claude, codex, ProviderUsage},
};

use crate::{
    account_homes::{is_billed_by_api_key, usual_home},
    execution_environments::Store,
};

/// Why a boost leaves an account alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotForBoost {
    /// The project does not use it, or it waits for the person's yes.
    NotUsed,
    /// Nobody can tell whether this tool goes on for money at its limit.
    OtherTool,
    /// Each use is billed: an API key or a cloud provider.
    Billed,
    /// Its tool may do the work with something else than the plan.
    NotByPlan,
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
            Self::NotByPlan => "gwt cannot tell that this account works with its plan",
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
    let home = account.credential_home.as_deref().map(PathBuf::from);
    let home = home
        .or_else(|| usual_home(&account.tool))
        .ok_or(NotForBoost::NotRead)?;
    if !works_with_its_plan(claude, &home) {
        return Err(NotForBoost::NotByPlan);
    }
    // The usage may still be that of who was signed in a moment ago.
    let signed_in = if claude {
        claude::read_profile_account_identity(&home)
    } else {
        codex::read_auth_account_identity(&home)
    };
    let row = rows
        .iter()
        .find(|row| {
            row.provider.agent_command() == account.tool && row.pool_account() == account_id
        })
        .ok_or(NotForBoost::NotRead)?;
    // What the person changed since an older reading is not in it.
    let reading = BoostReading::of(row)
        .filter(|reading| reading.identity.is_some() && reading.identity == signed_in)
        .filter(|reading| now.signed_duration_since(reading.at).abs() <= READING_FRESH)
        .filter(|reading| reading.week_resets_at > now)
        .ok_or(NotForBoost::NotRead)?;
    let paid_use = if claude {
        row.extra_usage.as_ref().map(|extra| extra.is_enabled)
    } else {
        let paid = |credits: &gwt_core::usage::CodexCredits| {
            credits.has_credits
                || credits.unlimited
                || credits.balance.is_some_and(|left| left > 0.0)
        };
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

/// Whether nothing that goes with one start leads its tool away from the plan:
/// the environment it gets, and what the repository says in `folder`. Looser
/// words than in [`works_with_its_plan`] stop it, because these come from
/// anybody who writes to the repository.
pub(crate) fn keeps_to_the_plan(
    claude: bool,
    env: &std::collections::HashMap<String, String>,
    folder: &Path,
) -> bool {
    let leads_away = |name: &str| {
        let name = name.to_ascii_uppercase();
        let starts: &[&str] = if claude {
            &[
                "ANTHROPIC_",
                "CLAUDE_CODE_USE_",
                "CLAUDE_CODE_OAUTH_",
                "CLAUDE_CODE_API_KEY",
            ]
        } else {
            &["OPENAI_", "CODEX_API_", "CHATGPT_"]
        };
        starts.iter().any(|start| name.starts_with(start))
    };
    if env
        .iter()
        .any(|(name, value)| !value.trim().is_empty() && leads_away(name))
    {
        return false;
    }
    // A file that is there and cannot be read may say anything.
    let read = |file: &str| match std::fs::read_to_string(folder.join(file)) {
        Ok(text) => Some(Some(text)),
        Err(error) => (error.kind() == std::io::ErrorKind::NotFound).then_some(None),
    };
    if !claude {
        return read(".codex/config.toml")
            .is_some_and(|config| config.is_none_or(|config| codex_keeps_to_the_plan(&config)));
    }
    [".claude/settings.json", ".claude/settings.local.json"]
        .into_iter()
        .all(|file| match read(file) {
            None => false,
            Some(None) => true,
            Some(Some(settings)) => {
                serde_json::from_str::<serde_json::Value>(&settings).is_ok_and(|settings| {
                    let helper = &settings["apiKeyHelper"];
                    let env = settings["env"].as_object();
                    (helper.is_null() || helper.as_str() == Some(""))
                        && (settings["env"].is_null() || env.is_some())
                        && !env.is_some_and(|env| {
                            env.iter()
                                .any(|(name, value)| leads_away(name) && value.as_str() != Some(""))
                        })
                })
            }
        })
}

/// Whether nothing leads the tool away from the plan it is signed in to. Its
/// usage can be read all the same then, so that says nothing.
fn works_with_its_plan(claude: bool, home: &Path) -> bool {
    /// What Claude Code takes before its sign-in, beside what
    /// `is_billed_by_api_key` knows.
    const CLAUDE: [&str; 6] = [
        "ANTHROPIC_AUTH_TOKEN",
        "ANTHROPIC_BASE_URL",
        "ANTHROPIC_FEDERATION_RULE_ID",
        "ANTHROPIC_PROFILE",
        "CLAUDE_CODE_OAUTH_TOKEN",
        "CLAUDE_CODE_USE_ANTHROPIC_AWS",
    ];
    const CODEX: [&str; 2] = ["CODEX_API_KEY", "OPENAI_BASE_URL"];
    let names: &[&str] = if claude { &CLAUDE } else { &CODEX };
    // The shell that runs the tests is not part of them.
    let in_env = |name: &&str| gwt_core::env::var(name).is_ok_and(|value| !value.trim().is_empty());
    if !cfg!(test) && names.iter().any(in_env) {
        return false;
    }
    let file = home.join(if claude {
        "settings.json"
    } else {
        "config.toml"
    });
    let settings = match std::fs::read_to_string(file) {
        Ok(settings) => settings,
        Err(error) => return error.kind() == std::io::ErrorKind::NotFound,
    };
    if claude {
        let Ok(settings) = serde_json::from_str::<serde_json::Value>(&settings) else {
            return false;
        };
        let empty = |value: &serde_json::Value| {
            value.is_null() || value.as_str().is_some_and(|text| text.trim().is_empty())
        };
        return names.iter().all(|name| empty(&settings["env"][name]));
    }
    codex_keeps_to_the_plan(&settings)
}

fn codex_keeps_to_the_plan(config: &str) -> bool {
    let Ok(config) = toml::from_str::<toml::Table>(config) else {
        return false;
    };
    let is = |name: &str, usual: &str| {
        (config.get(name)).is_none_or(|value| value.as_str() == Some(usual))
    };
    is("model_provider", "openai")
        && is("forced_login_method", "chatgpt")
        && ["openai_base_url", "chatgpt_base_url", "profile"]
            .iter()
            .all(|name| !config.contains_key(*name))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::execution_environments::Account;
    use gwt_core::usage::{
        types::ExtraUsage, CodexCredits, UsageProvider, UsageState, UsageWindow, WindowKind,
    };
    use std::path::Path;

    const MINUTE: i64 = 60;
    const HOUR: i64 = 60 * MINUTE;

    pub(crate) fn t(secs: i64) -> UtcTimestamp {
        UtcTimestamp::from_timestamp(1_790_000_000 + secs, 0).unwrap()
    }

    /// One Claude Code and one Codex account, each on a plan.
    pub(crate) fn on_plans(home: &Path) -> Store {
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
        let codex = serde_json::json!({"auth_mode": "chatgpt",
            "tokens": {"access_token": "sample", "account_id": "a"}});
        let profile = serde_json::json!({"oauthAccount": {
            "accountUuid": "a", "organizationUuid": "a"}});
        sign_in("claude", ".claude.json", profile);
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
    pub(crate) fn rows(home: &Path) -> Vec<ProviderUsage> {
        let of = |provider| match provider {
            UsageProvider::ClaudeCode => {
                claude::read_profile_account_identity(&home.join("claude"))
            }
            _ => codex::read_auth_account_identity(&home.join("codex")),
        };
        let row = |provider: UsageProvider| ProviderUsage {
            pool_account_id: Some(provider.agent_command().into()),
            account_id: of(provider),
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
        assert_eq!(both(&store, &rows(home.path())), [None, None]);
        let reading = may_boost(&store, "codex", &rows(home.path()), t(0)).unwrap();
        assert_eq!((reading.week_percent, reading.at), (50.0, t(-MINUTE)));
    }

    /// Everything else is kept out, and most of all what is not known.
    #[test]
    fn what_could_cost_or_is_not_known_is_kept_out() {
        use NotForBoost::*;
        let home = tempfile::tempdir().unwrap();
        let store = on_plans(home.path());
        type Change = fn(&mut ProviderUsage);
        let cases: [(&str, Change, [Option<NotForBoost>; 2]); 16] = [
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
                "a balance alone",
                |row| {
                    if let Some(credits) = &mut row.credits {
                        credits.balance = Some(1.0);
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
            let mut rows = rows(home.path());
            rows.iter_mut().for_each(change);
            assert_eq!(both(&store, &rows), expected, "{name}");
        }
        assert_eq!(both(&store, &[]), [Some(NotRead), Some(NotRead)]);
        assert_eq!(
            may_boost(&store, "grok", &rows(home.path()), t(0)),
            Err(OtherTool)
        );
        assert_eq!(
            may_boost(&store, "claude-9", &rows(home.path()), t(0)),
            Err(NotUsed)
        );
    }

    /// The usage was read before somebody else signed in.
    #[test]
    fn whoever_signed_in_since_the_reading_is_kept_out() {
        let home = tempfile::tempdir().unwrap();
        let store = on_plans(home.path());
        let read = rows(home.path());
        assert_eq!(both(&store, &read), [None, None]);
        let profile = r#"{"oauthAccount": {"accountUuid": "b", "organizationUuid": "b"}}"#;
        std::fs::write(home.path().join("claude/.claude.json"), profile).unwrap();
        let auth =
            r#"{"auth_mode": "chatgpt", "tokens": {"access_token": "sample", "account_id": "b"}}"#;
        std::fs::write(home.path().join("codex/auth.json"), auth).unwrap();
        assert_eq!(both(&store, &read), [Some(NotForBoost::NotRead); 2]);
    }

    /// The sign-in and its usage stay as they are, and the work goes elsewhere.
    #[test]
    fn a_tool_that_works_with_another_service_is_kept_out() {
        let home = tempfile::tempdir().unwrap();
        let store = on_plans(home.path());
        let claude = [
            r#"{"env": {"ANTHROPIC_AUTH_TOKEN": "sample"}}"#,
            r#"{"env": {"ANTHROPIC_BASE_URL": "https://gateway.example"}}"#,
            r#"{"env": {"CLAUDE_CODE_USE_ANTHROPIC_AWS": 1}}"#,
            "not settings",
        ];
        let codex = [
            "model_provider = \"azure\"",
            "openai_base_url = \"https://gateway.example\"",
            "forced_login_method = \"api\"",
            "not settings",
        ];
        for (claude, codex) in claude.into_iter().zip(codex) {
            std::fs::write(home.path().join("claude/settings.json"), claude).unwrap();
            std::fs::write(home.path().join("codex/config.toml"), codex).unwrap();
            let kept_out = both(&store, &rows(home.path()));
            assert_eq!(
                kept_out,
                [Some(NotForBoost::NotByPlan); 2],
                "{claude} {codex}"
            );
        }
        let usual = r#"{"env": {"ANTHROPIC_AUTH_TOKEN": "", "OTHER": "x"}, "model": "opus"}"#;
        std::fs::write(home.path().join("claude/settings.json"), usual).unwrap();
        let usual = "model = \"gpt\"\nmodel_provider = \"openai\"";
        std::fs::write(home.path().join("codex/config.toml"), usual).unwrap();
        assert_eq!(both(&store, &rows(home.path())), [None, None]);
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
            assert!(
                may_boost(&store, id, &rows(home.path()), t(0)).is_err(),
                "{id}"
            );
        }
        store = on_plans(home.path());
        store.accounts[1].api_key_end = Some("ple".into());
        assert_eq!(
            may_boost(&store, "codex", &rows(home.path()), t(0)),
            Err(NotForBoost::Billed)
        );
    }

    /// The last look: what the repository and the environment say.
    #[test]
    fn a_folder_or_an_environment_that_leads_elsewhere_is_seen() {
        let none = std::collections::HashMap::new();
        for (file, text, claude, codex) in [
            ("none", "", true, true),
            (".claude/settings.json", "{}", true, true),
            (
                ".claude/settings.json",
                r#"{"env":{"FOO":"1","ANTHROPIC_BASE_URL":""},"apiKeyHelper":""}"#,
                true,
                true,
            ),
            (
                ".claude/settings.json",
                r#"{"env":{"ANTHROPIC_BASE_URL":"https://example.invalid"}}"#,
                false,
                true,
            ),
            (
                ".claude/settings.local.json",
                r#"{"env":{"CLAUDE_CODE_USE_BEDROCK":1}}"#,
                false,
                true,
            ),
            (
                ".claude/settings.local.json",
                r#"{"apiKeyHelper":"./key.sh"}"#,
                false,
                true,
            ),
            (".claude/settings.json", r#"{"env":["a"]}"#, false, true),
            (".claude/settings.json", "{", false, true),
            (".codex/config.toml", "model = \"a\"\n", true, true),
            (
                ".codex/config.toml",
                "model_provider = \"another\"\n",
                true,
                false,
            ),
            (".codex/config.toml", "profile = \"another\"\n", true, false),
            (".codex/config.toml", "= =", true, false),
        ] {
            let folder = tempfile::tempdir().unwrap();
            let path = folder.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
            let seen = [true, false].map(|tool| keeps_to_the_plan(tool, &none, folder.path()));
            assert_eq!(seen, [claude, codex], "{file}: {text}");
        }
        let folder = tempfile::tempdir().unwrap();
        for (name, value, claude, codex) in [
            ("ANTHROPIC_API_KEY", "sample", false, true),
            ("ANTHROPIC_API_KEY", " ", true, true),
            ("CLAUDE_CODE_USE_VERTEX", "1", false, true),
            ("OPENAI_BASE_URL", "https://example.invalid", true, false),
            ("CLAUDE_CODE_DISABLE_FEEDBACK_SURVEY", "1", true, true),
        ] {
            let env = std::collections::HashMap::from([(name.to_string(), value.to_string())]);
            let seen = [true, false].map(|tool| keeps_to_the_plan(tool, &env, folder.path()));
            assert_eq!(seen, [claude, codex], "{name}={value}");
        }
    }
}
