//! What is left of the Google plan of Antigravity CLI, as its own
//! `agy usage --json` says it (the tools-and-accounts specification, FR-050).
//!
//! Google documents the command but not the form of the answer, so anything
//! that does not read as a limit is left out, and never counts as room.

use serde_json::Value;

use super::{ProviderUsage, UsageProvider, UsageState, UsageWindow, WindowKind};
use crate::timestamp::UtcTimestamp;

/// The command that prints it.
pub const COMMAND: [&str; 2] = ["usage", "--json"];

/// The row of the account, from what the command printed.
pub fn usage_row(printed: &str, now: UtcTimestamp) -> ProviderUsage {
    let row = |state| ProviderUsage {
        fetched_at: Some(now),
        ..ProviderUsage::degraded(UsageProvider::Antigravity, state)
    };
    let answer = serde_json::from_str::<Value>(printed.trim()).unwrap_or_default();
    let mut windows = Vec::new();
    limits_in(&answer, &mut windows);
    if windows.is_empty() {
        return row(UsageState::Unavailable {
            reason: "unparseable usage".into(),
        });
    }
    ProviderUsage {
        limit_reached: windows.iter().any(|window| window.used_percent >= 100.0),
        windows,
        ..row(UsageState::Ok)
    }
}

/// Every limit in the answer, wherever its groups are. The limits of the
/// models of other makers are not those of Gemini, the models gwt picks.
fn limits_in(value: &Value, windows: &mut Vec<UsageWindow>) {
    match value {
        Value::Array(items) => items.iter().for_each(|item| limits_in(item, windows)),
        Value::Object(fields) => {
            if let Some(window) = limit(value) {
                windows.push(window);
            } else {
                fields.values().for_each(|item| limits_in(item, windows));
            }
        }
        _ => {}
    }
}

fn limit(bucket: &Value) -> Option<UsageWindow> {
    let left = bucket["remaining_fraction"].as_f64()?;
    let id = bucket["id"].as_str()?.to_ascii_lowercase();
    if !id.starts_with("gemini") || bucket["disabled"].as_bool() == Some(true) {
        return None;
    }
    let length = format!("{id} {}", bucket["window"].as_str().unwrap_or_default()).to_lowercase();
    let kind = if length.contains("week") || length.contains("7d") {
        WindowKind::Weekly
    } else if length.contains("5h") || length.contains("5-h") || length.contains("5 h") {
        WindowKind::FiveHour
    } else {
        WindowKind::Unknown
    };
    // A limit nothing was used of says 1970.
    let resets_at = bucket["reset_time"]
        .as_str()
        .and_then(UtcTimestamp::parse_rfc3339)
        .filter(|at| at.timestamp() > 0);
    Some(UsageWindow::new(
        kind,
        ((1.0 - left) * 100.0) as f32,
        resets_at,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As agy printed it on a real account, with the limit of five hours and the
    /// other group that some plans have.
    const PRINTED: &str = r#"{"conversation_id":"","status":"SUCCESS","response":"Gemini Models\tWeekly Limit Remaining\t0%\t2027-01-02T07:50:32Z\n","usage":{"total_tokens":0},"command":{"name":"usage","data":{"description":"Within each group, models share a weekly limit.","groups":[
        {"name":"Gemini Models","description":"Models within this group: Gemini Helium, Gemini Hydrogen","buckets":[
          {"id":"gemini-5h","window":"5h","remaining_fraction":0.75,"reset_time":"2026-12-29T14:00:00Z"},
          {"id":"gemini-weekly","name":"Weekly Limit Remaining","description":"You have used your weekly limit.","window":"weekly","remaining_fraction":0,"reset_time":"2027-01-02T07:50:32Z"}]},
        {"name":"Claude and GPT","buckets":[
          {"id":"3p-weekly","window":"weekly","remaining_fraction":0.1,"reset_time":"1970-01-01T00:00:00Z"}]}]}}}"#;

    #[test]
    fn the_limits_of_gemini_are_read_and_others_are_not() {
        let now = UtcTimestamp::now();
        let row = usage_row(PRINTED, now);
        assert_eq!(row.state, UsageState::Ok);
        let said: Vec<_> = row
            .windows
            .iter()
            .map(|window| (window.kind, window.used_percent))
            .collect();
        assert_eq!(
            said,
            [(WindowKind::FiveHour, 25.0), (WindowKind::Weekly, 100.0)]
        );
        assert!(row.limit_reached);
        assert_eq!(
            row.windows[0].resets_at,
            UtcTimestamp::parse_rfc3339("2026-12-29T14:00:00Z")
        );
    }

    #[test]
    fn an_answer_without_limits_is_not_room() {
        let unused = r#"{"buckets":[{"id":"gemini-weekly","remaining_fraction":1,"reset_time":"1970-01-01T00:00:00Z"}]}"#;
        let row = usage_row(unused, UtcTimestamp::now());
        assert_eq!(
            (row.windows[0].used_percent, row.windows[0].resets_at),
            (0.0, None)
        );
        for other in ["", "Quota", "{}", r#"{"buckets":[{"id":"gemini-weekly"}]}"#] {
            let row = usage_row(other, UtcTimestamp::now());
            assert!(
                matches!(row.state, UsageState::Unavailable { .. }),
                "{other}"
            );
            assert!(row.windows.is_empty() && !row.limit_reached);
        }
    }
}
