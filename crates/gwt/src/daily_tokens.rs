//! Telling the person, once a day, that this computer used the amount of
//! tokens they asked to be told about (settings-and-profiles FR-030).
//!
//! It only tells: nothing is stopped. The amount is the one the list of
//! projects shows for today, from the read that the open pages already get.

use std::path::Path;

use gwt_core::usage::ProviderConsumption;
use serde::{Deserialize, Serialize};

/// What was told last, so that a restart does not tell it again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Told {
    date: String,
    millions: u32,
}

/// Every token of today, with the local date it belongs to.
fn today(consumption: &[ProviderConsumption]) -> Option<(String, u64)> {
    let date = consumption
        .iter()
        .find_map(|provider| provider.days.last())?
        .date
        .clone();
    Some((
        date,
        consumption
            .iter()
            .map(|provider| provider.today.total())
            .sum(),
    ))
}

/// The words for the person, when the amount was just passed.
pub fn due(consumption: &[ProviderConsumption]) -> Option<String> {
    let millions = gwt_config::Settings::load().ok()?.daily_tokens_millions?;
    due_at(
        &gwt_core::paths::gwt_home().join("daily-tokens.json"),
        millions,
        consumption,
    )
}

fn due_at(path: &Path, millions: u32, consumption: &[ProviderConsumption]) -> Option<String> {
    let (date, used) = today(consumption)?;
    if used < u64::from(millions) * 1_000_000 {
        return None;
    }
    let told = std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Told>(&bytes).ok());
    // A larger amount chosen later the same day is told about again.
    if told.is_some_and(|told| told.date == date && told.millions >= millions) {
        return None;
    }
    let told = serde_json::to_vec(&Told { date, millions }).ok()?;
    if let Err(error) = gwt_core::atomic_file::write_atomic(path, &told) {
        // Told again after a restart at worst, but not on every read.
        tracing::warn!(%error, "what was told about today's tokens could not be kept");
        return None;
    }
    Some(format!(
        "This computer used more than {millions} million tokens today, the amount you set in Settings. Work goes on."
    ))
}

#[cfg(test)]
mod tests {
    use gwt_core::usage::{ConsumptionBreakdown, DayConsumption, UsageProvider};

    use super::*;

    fn used(date: &str, millions: &[u64]) -> Vec<ProviderConsumption> {
        millions
            .iter()
            .zip([UsageProvider::ClaudeCode, UsageProvider::Codex])
            .map(|(millions, provider)| {
                let today = ConsumptionBreakdown {
                    input: millions * 400_000,
                    output: millions * 100_000,
                    cached: millions * 500_000,
                    ..Default::default()
                };
                ProviderConsumption {
                    provider,
                    today,
                    today_hours: [0; 24],
                    this_week: today,
                    days: vec![DayConsumption {
                        date: date.into(),
                        breakdown: today,
                    }],
                    partial: false,
                }
            })
            .collect()
    }

    #[test]
    fn an_amount_is_told_once_a_day_and_again_for_a_larger_one() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("daily-tokens.json");
        let due = |millions, consumption: &[_]| due_at(&path, millions, consumption);

        assert_eq!(due(100, &[]), None, "nothing was counted yet");
        assert_eq!(due(100, &used("2026-12-26", &[60, 39])), None);
        let told = due(100, &used("2026-12-26", &[60, 40])).unwrap();
        assert!(told.contains("100 million tokens"), "{told}");
        assert_eq!(due(100, &used("2026-12-26", &[90, 40])), None, "told once");
        assert_eq!(
            due(50, &used("2026-12-26", &[90, 40])),
            None,
            "less says nothing new"
        );
        assert_eq!(due(200, &used("2026-12-26", &[90, 40])), None);
        assert!(due(200, &used("2026-12-26", &[190, 40])).is_some());
        assert!(
            due(100, &used("2026-12-27", &[60, 40])).is_some(),
            "a new day"
        );
    }

    #[test]
    fn nothing_repeats_when_what_was_told_cannot_be_kept() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("a-file/daily-tokens.json");
        std::fs::write(home.path().join("a-file"), b"").unwrap();
        assert_eq!(due_at(&path, 1, &used("2026-12-26", &[2])), None);
    }
}
