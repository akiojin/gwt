//! The model each proficiency level starts with, per tool (Issue #9052, the
//! model-capability-mapping specification).
//!
//! The table names model series, not generations: Claude Code resolves its
//! own alias, and Codex's newest listed model of the series is used. A new
//! generation therefore needs no change here. Change a row, together with
//! FR-003 of the specification, only when a series itself changes.

use crate::agent_names::Proficiency;
use gwt_agent::AgentId;

/// Names the table in Session records. Change it with any row.
pub(crate) const MODEL_RANKS_REVISION: &str = "2026-12-24";

const LEVELS: [Proficiency; 3] = [
    Proficiency::Level1,
    Proficiency::Level2,
    Proficiency::Level3,
];

/// What a tool starts for one proficiency level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RankedModel {
    /// The tool has no row, so gwt does not choose its model.
    ToolChooses,
    Model(String),
    /// The tool does not list the series of this level now.
    Unavailable {
        series: &'static str,
    },
}

/// The series of a tool, weakest level first.
fn series(tool: &AgentId) -> Option<[&'static str; 3]> {
    match tool {
        AgentId::ClaudeCode => Some(["sonnet", "opus", "fable"]),
        AgentId::Codex => Some(["terra", "sol", "astra"]),
        _ => None,
    }
}

fn at_level(tool: &AgentId, level: Proficiency) -> RankedModel {
    let Some(series) = series(tool) else {
        return RankedModel::ToolChooses;
    };
    let series = series[level as usize];
    if *tool != AgentId::Codex {
        return RankedModel::Model(series.to_string());
    }
    // Codex lists its models in its own priority order, newest first.
    super::codex_models::current_rows()
        .iter()
        .find(|row| row.slug.rsplit('-').next() == Some(series))
        .map_or(RankedModel::Unavailable { series }, |row| {
            RankedModel::Model(row.slug.clone())
        })
}

/// The model `tool` starts for `level`. With `allow_lower` the nearest lower
/// level the tool offers stands in for one it does not; never a higher one.
pub(crate) fn model_for(tool: &str, level: Proficiency, allow_lower: bool) -> RankedModel {
    let Some(tool) = gwt_agent::resolve_agent_id(tool) else {
        return RankedModel::ToolChooses;
    };
    let wanted = at_level(&tool, level);
    if !allow_lower || !matches!(wanted, RankedModel::Unavailable { .. }) {
        return wanted;
    }
    LEVELS[..level as usize]
        .iter()
        .rev()
        .map(|lower| at_level(&tool, *lower))
        .find(|model| matches!(model, RankedModel::Model(_)))
        .unwrap_or(wanted)
}

/// What a Session records about the level that chose its model, or `None` when
/// something else did.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct RankRecord {
    /// `level_3@<table revision>`, so a later table can be told apart.
    pub rank: String,
    /// The series of the level, when the tool does not offer it and a lower
    /// level or the tool's own default stands in.
    pub substituted_for: Option<&'static str>,
}

pub(crate) fn rank_record(
    tool: &str,
    level: Proficiency,
    model: Option<&str>,
) -> Option<RankRecord> {
    let tool = gwt_agent::resolve_agent_id(tool)?;
    let is = |level: &Proficiency| matches!(at_level(&tool, *level), RankedModel::Model(name) if Some(name.as_str()) == model);
    let substituted_for = match at_level(&tool, level) {
        RankedModel::Unavailable { series }
            if model.is_none() || LEVELS[..level as usize].iter().any(is) =>
        {
            Some(series)
        }
        RankedModel::Model(_) if is(&level) => None,
        _ => return None,
    };
    Some(RankRecord {
        rank: format!("level_{}@{MODEL_RANKS_REVISION}", level as usize + 1),
        substituted_for,
    })
}

/// The table as the Agent roster shows it: level id to model name, `None`
/// where the tool does not offer the level. Empty for a tool with no row.
pub(crate) fn level_models(tool: &str) -> std::collections::BTreeMap<String, Option<String>> {
    LEVELS
        .iter()
        .zip(["level_1", "level_2", "level_3"])
        .filter_map(|(level, id)| match model_for(tool, *level, false) {
            RankedModel::ToolChooses => None,
            RankedModel::Model(model) => Some((id.to_string(), Some(model))),
            RankedModel::Unavailable { .. } => Some((id.to_string(), None)),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launch_wizard::codex_models::test_override;

    fn models(tool: &str) -> Vec<RankedModel> {
        LEVELS
            .iter()
            .map(|level| model_for(tool, *level, false))
            .collect()
    }

    fn named(models: [&str; 3]) -> Vec<RankedModel> {
        models
            .iter()
            .map(|model| RankedModel::Model((*model).to_string()))
            .collect()
    }

    #[test]
    fn each_level_starts_its_own_series() {
        assert_eq!(models("claude"), named(["sonnet", "opus", "fable"]));
        assert_eq!(
            models("codex"),
            named(["gpt-6.1-terra", "gpt-6.1-sol", "gpt-6.3-astra"]),
            "the bundled list when Codex has written none"
        );
        for tool in ["grok", "agy", "opencode", "my-codex-wrapper", ""] {
            assert_eq!(models(tool), vec![RankedModel::ToolChooses; 3], "{tool}");
            assert!(level_models(tool).is_empty(), "{tool}");
        }
    }
    fn codex_lists(path: &std::path::Path, slugs: &[&str]) {
        let models: Vec<_> = slugs
            .iter()
            .enumerate()
            .map(|(priority, slug)| {
                serde_json::json!({
                    "slug": slug, "visibility": "list", "priority": priority,
                    "supported_reasoning_levels": [{"effort": "low"}, {"effort": "high"}],
                })
            })
            .collect();
        std::fs::write(path, serde_json::json!({ "models": models }).to_string()).unwrap();
    }

    /// Codex's own list decides the generation, and a level it does not list
    /// is never started as another one unless a downgrade is allowed.
    #[test]
    fn the_live_codex_list_decides_what_a_level_can_start() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("models_cache.json");
        let _catalog = test_override::set(path.clone());
        codex_lists(
            &path,
            &[
                "gpt-9-astra",
                "gpt-9-astra-mini",
                "gpt-6.3-astra",
                "gpt-8-sol",
                "gpt-7-terra",
            ],
        );
        assert_eq!(
            models("codex"),
            named(["gpt-7-terra", "gpt-8-sol", "gpt-9-astra"])
        );

        codex_lists(&path, &["gpt-8-terra-long", "gpt-7-terra"]);
        let missing = RankedModel::Unavailable { series: "astra" };
        assert_eq!(model_for("codex", Proficiency::Level3, false), missing);
        assert_eq!(
            model_for("codex", Proficiency::Level3, true),
            RankedModel::Model("gpt-7-terra".into()),
            "the nearest lower level it lists"
        );
        let record = |level, model| {
            rank_record("codex", level, model).map(|record| (record.rank, record.substituted_for))
        };
        let level_3 = format!("level_3@{MODEL_RANKS_REVISION}");
        assert_eq!(
            record(Proficiency::Level3, Some("gpt-7-terra")),
            Some((level_3.clone(), Some("astra"))),
            "a lower model stands in for the requested level"
        );
        assert_eq!(
            record(Proficiency::Level3, None),
            Some((level_3, Some("astra"))),
            "so does the tool's default, which starts a Project Manager"
        );
        assert_eq!(
            record(Proficiency::Level1, Some("gpt-7-terra")),
            Some((format!("level_1@{MODEL_RANKS_REVISION}"), None))
        );
        assert_eq!(record(Proficiency::Level3, Some("gpt-6-luna")), None);
        assert_eq!(
            rank_record("claude", Proficiency::Level3, Some("sonnet")),
            None,
            "a lower model saved by the user stands in for nothing"
        );
        assert_eq!(level_models("codex")["level_3"], None);
        assert_eq!(
            level_models("codex")["level_1"].as_deref(),
            Some("gpt-7-terra")
        );

        codex_lists(&path, &["gpt-9-astra"]);
        assert_eq!(
            model_for("codex", Proficiency::Level1, true),
            RankedModel::Unavailable { series: "terra" },
            "a downgrade never starts a higher level"
        );
    }
}
