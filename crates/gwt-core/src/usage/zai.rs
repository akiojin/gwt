//! What is left of a GLM Coding Plan, and whether a key of Z.ai belongs to one
//! (the tools-and-accounts specification, FR-044).
//!
//! Z.ai's own `glm-plan-usage` plugin reads this address. Its guides do not
//! describe it, so an answer in any other form counts as not known, never as
//! room that is left.

use std::time::Duration;

use serde_json::Value;

use super::{ProviderUsage, UsageProvider, UsageState, UsageWindow, WindowKind};
use crate::timestamp::UtcTimestamp;

pub const QUOTA_URL: &str = "https://api.z.ai/api/monitor/usage/quota/limit";
const ANSWER_LIMIT: Duration = Duration::from_secs(15);

/// What Z.ai said about a key.
#[derive(Debug, Clone, PartialEq)]
pub enum KeyPlan {
    /// The key draws on a GLM Coding Plan, with these limits.
    Plan {
        name: Option<String>,
        windows: Vec<UsageWindow>,
    },
    /// The key belongs to no plan, so each use is billed.
    NoPlan,
    /// Nothing that says which of the two it is.
    Unclear(&'static str),
}

/// Ask about `key` at `url`. Costs nothing: no text is written.
pub async fn ask(url: &str, key: &str) -> KeyPlan {
    // Only gwt's own address gets the key, never one it is sent on to.
    let client = reqwest::Client::builder()
        .timeout(ANSWER_LIMIT)
        .redirect(reqwest::redirect::Policy::none())
        .build();
    let Ok(client) = client else {
        return KeyPlan::Unclear("request failed");
    };
    // This address takes the key as it is, without `Bearer`.
    let answer = client
        .get(url)
        .header(reqwest::header::AUTHORIZATION, key.trim())
        .send()
        .await;
    match answer {
        Ok(answer) if answer.status().is_success() => match answer.text().await {
            Ok(body) => read(&body),
            Err(_) => KeyPlan::Unclear("request failed"),
        },
        Ok(answer) if answer.status().as_u16() == 429 => KeyPlan::Unclear("rate limited"),
        Ok(answer) if matches!(answer.status().as_u16(), 401 | 403) => {
            KeyPlan::Unclear("key refused")
        }
        Ok(_) => KeyPlan::Unclear("service unavailable"),
        Err(_) => KeyPlan::Unclear("request failed"),
    }
}

/// Read the answer. A key without a plan gets a success for HTTP whose body
/// says that it failed, with words that end in "coding plan".
fn read(body: &str) -> KeyPlan {
    let Ok(answer) = serde_json::from_str::<Value>(body) else {
        return KeyPlan::Unclear("unparseable usage");
    };
    if answer["success"].as_bool() == Some(false) {
        let said = answer["msg"].as_str().unwrap_or_default();
        return if said.to_ascii_lowercase().contains("coding plan") {
            KeyPlan::NoPlan
        } else {
            KeyPlan::Unclear("key refused")
        };
    }
    let data = &answer["data"];
    let windows: Vec<_> = data["limits"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(window)
        .collect();
    if windows.is_empty() {
        return KeyPlan::Unclear("unparseable usage");
    }
    KeyPlan::Plan {
        name: data["level"]
            .as_str()
            .map(str::trim)
            .filter(|level| !level.is_empty())
            .map(str::to_owned),
        windows,
    }
}

/// One limit of the plan's models. `TIME_LIMIT` is about its extra tools (web
/// search and the like), which stops no work.
fn window(limit: &Value) -> Option<UsageWindow> {
    if limit["type"].as_str()? == "TIME_LIMIT" {
        return None;
    }
    let used = limit["percentage"].as_f64()?;
    let number = limit["number"].as_u64().and_then(|n| u32::try_from(n).ok());
    let minutes = number.and_then(|number| {
        let unit = match limit["unit"].as_u64()? {
            3 => 60,
            6 => 7 * 24 * 60,
            _ => return None,
        };
        number.checked_mul(unit)
    });
    let kind = minutes
        .and_then(WindowKind::from_minutes)
        .unwrap_or(WindowKind::Unknown);
    let resets_at = limit["nextResetTime"]
        .as_i64()
        .filter(|at| *at > 0)
        .and_then(|at| UtcTimestamp::from_unix_seconds(at / 1000));
    Some(UsageWindow::new(kind, used as f32, resets_at).with_window_minutes(minutes))
}

/// The row of the account `id` for the usage screens.
pub fn usage_row(id: &str, plan: KeyPlan, now: UtcTimestamp) -> ProviderUsage {
    let row = |state| ProviderUsage {
        pool_account_id: Some(id.to_owned()),
        fetched_at: Some(now),
        ..ProviderUsage::degraded(UsageProvider::ZAi, state)
    };
    match plan {
        KeyPlan::Plan { name, windows } => ProviderUsage {
            plan: name,
            limit_reached: windows.iter().any(|window| window.used_percent >= 100.0),
            windows,
            ..row(UsageState::Ok)
        },
        KeyPlan::NoPlan => row(UsageState::Unknown {
            reason: "no plan with limits".into(),
        }),
        KeyPlan::Unclear(reason) => row(UsageState::Unavailable {
            reason: reason.into(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAN: &str = r#"{"code":200,"msg":"Operation successful","success":true,"data":{
        "level":"pro","limits":[
        {"type":"TIME_LIMIT","unit":5,"number":1,"percentage":100,"nextResetTime":1800000000000},
        {"type":"TOKENS_LIMIT","unit":3,"number":5,"percentage":12.5,"nextResetTime":1798536725000},
        {"type":"TOKENS_LIMIT","unit":6,"number":1,"percentage":100,"nextResetTime":1799000000000}]}}"#;

    #[test]
    fn a_plan_says_its_limits_and_leaves_out_the_one_of_its_extra_tools() {
        let KeyPlan::Plan { name, windows } = read(PLAN) else {
            panic!("a plan");
        };
        assert_eq!(name.as_deref(), Some("pro"));
        let said: Vec<_> = windows
            .iter()
            .map(|window| (window.kind, window.used_percent))
            .collect();
        assert_eq!(
            said,
            [(WindowKind::FiveHour, 12.5), (WindowKind::Weekly, 100.0)]
        );
        assert_eq!(
            windows[0].resets_at,
            UtcTimestamp::from_unix_seconds(1_798_536_725)
        );
        let now = UtcTimestamp::from_unix_seconds(1_798_500_000).unwrap();
        let row = usage_row("model-server-1", read(PLAN), now);
        assert!(row.limit_reached, "the week is used up");
        assert_eq!(row.pool_account(), "model-server-1");
        assert_eq!(row.provider.agent_command(), "company-zai");
    }

    #[test]
    fn only_a_clear_answer_says_that_a_key_has_no_plan() {
        let no_plan = r#"{"code":500,"msg":"This key has no active coding plan","success":false}"#;
        assert_eq!(read(no_plan), KeyPlan::NoPlan);
        for unclear in [
            "",
            "<html>",
            "{}",
            r#"{"code":401,"msg":"token expired","success":false}"#,
            r#"{"success":true,"data":{"limits":[]}}"#,
            r#"{"success":true,"data":{"limits":[{"type":"TOKENS_LIMIT"}]}}"#,
        ] {
            assert!(matches!(read(unclear), KeyPlan::Unclear(_)), "{unclear}");
        }
    }
}
