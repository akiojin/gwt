//! Which level each model counts as, and the model a tool starts for a level
//! (Issue #9052, the model-capability-mapping specification).
//!
//! This is gwt's one table. Claude and OpenAI models are named by series:
//! Claude Code resolves its own alias, and Codex's newest listed model of the
//! series is used, so a new generation needs no change here. Every other model
//! is named exactly, because its maker's next one may be far stronger or
//! weaker. A model that is not here is never chosen by gwt. Change a row
//! together with FR-003 of the specification, which says how the first values
//! were set.

use crate::{agent_names::Proficiency, execution_environments::local_models};
use gwt_agent::{model_connection::OtherCompany, AgentId};

/// Names the table in Session records. Change it with any row.
pub(crate) const MODEL_RANKS_REVISION: &str = "2026-12-29";

const LEVELS: [Proficiency; 3] = [
    Proficiency::Level1,
    Proficiency::Level2,
    Proficiency::Level3,
];

/// The series of a maker, weakest level first.
const CLAUDE: [&str; 3] = ["sonnet", "opus", "fable"];
const OPENAI: [&str; 3] = ["terra", "sol", "astra"];

/// The order counts: of two models of one maker in the same level, a tool that
/// offers both starts the upper one. Keep the newer version above the older.
const OTHER_MODELS: [(&str, Proficiency); 10] = [
    ("gemini-4-neon", Proficiency::Level3),
    ("gemini-4-carbon", Proficiency::Level3),
    ("gemini-helium", Proficiency::Level2),
    ("gemini-4-hydrogen", Proficiency::Level2),
    ("gemini-4-argon", Proficiency::Level1),
    ("grok-4.7", Proficiency::Level1),
    ("glm-5.4", Proficiency::Level1),
    ("glm-5.3", Proficiency::Level1),
    ("kimi-k3.1-pro", Proficiency::Level1),
    ("deepseek-v4.1-flash", Proficiency::Level1),
];

/// The level of a model by the name a tool gives it, with or without its
/// provider in front (`anthropic/claude-opus-5-6` is an Opus). `None` for a
/// model that is not in the table, a smaller edition of one included.
pub(crate) fn level_of_model(model: &str) -> Option<Proficiency> {
    let name = model.trim().to_ascii_lowercase();
    // `glm-5.3[1m]` is the same model with a longer context.
    let name = name.split('[').next().unwrap_or_default();
    let name = name.rsplit('/').next().unwrap_or_default();
    let level = |series: [&str; 3], word: &str| {
        let index = series.iter().position(|name| *name == word)?;
        Some(LEVELS[index])
    };
    let words: Vec<_> = name.split(['-', ' ']).collect();
    match words[..] {
        [alias] if CLAUDE.contains(&alias) => level(CLAUDE, alias),
        ["claude", series, ..] => level(CLAUDE, series),
        ["gpt", .., series] => level(OPENAI, series),
        _ => OTHER_MODELS
            .iter()
            .find(|(model, _)| *model == name)
            .map(|(_, level)| *level),
    }
}

/// What a tool starts for one proficiency level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RankedModel {
    /// gwt has no list of this tool's models, so it does not choose one.
    ToolChooses,
    Model(String),
    /// The tool offers no model of this level now.
    Unavailable {
        /// The series the level needs, where the maker has series.
        series: Option<&'static str>,
    },
    /// The model is on a server that is stopped. The text says which.
    Stopped(String),
}

fn at_level(tool: &AgentId, level: Proficiency) -> RankedModel {
    let index = level as usize;
    match tool {
        AgentId::ClaudeCode => RankedModel::Model(CLAUDE[index].to_string()),
        AgentId::Codex => codex_model(level),
        AgentId::GrokBuild => OTHER_MODELS
            .iter()
            .find(|(model, offered)| model.starts_with("grok-") && *offered == level)
            .map_or(RankedModel::Unavailable { series: None }, |(model, _)| {
                RankedModel::Model((*model).to_string())
            }),
        AgentId::Antigravity => google_models()
            .into_iter()
            .find(|model| google_level(&model.id) == Some(level))
            .map_or(RankedModel::Unavailable { series: None }, |model| {
                RankedModel::Model(model.id)
            }),
        _ => RankedModel::ToolChooses,
    }
}

/// The models of the signed-in Google account in the order of the table: the
/// strongest first, and of one level the one to use first. The order the tool
/// lists them in says nothing.
pub(super) fn google_models() -> Vec<gwt_agent::AntigravityModel> {
    let mut models = gwt_agent::antigravity_models();
    models.sort_by_key(|model| {
        let place = OTHER_MODELS.iter().position(|(name, _)| *name == model.id);
        place.unwrap_or(OTHER_MODELS.len())
    });
    models
}

/// The models of other makers in Antigravity draw on a small limit of their
/// own, so gwt picks none of them.
fn google_level(model: &str) -> Option<Proficiency> {
    level_of_model(model).filter(|_| model.starts_with("gemini-"))
}

/// The newest model of the level Codex offers. It lists them in its own
/// priority order, newest first.
fn codex_model(level: Proficiency) -> RankedModel {
    super::codex_models::current_rows()
        .iter()
        .find(|row| level_of_model(&row.slug) == Some(level))
        .map_or(
            RankedModel::Unavailable {
                series: Some(OPENAI[level as usize]),
            },
            |row| RankedModel::Model(row.slug.clone()),
        )
}

/// The model `tool` starts for `level`. No other level ever stands in for it.
pub(crate) fn model_for(tool: &str, level: Proficiency) -> RankedModel {
    if let Some(company) = OtherCompany::from_tool(tool) {
        return crate::execution_environments::companies::model_for(company, level).map_or(
            RankedModel::Unavailable { series: None },
            RankedModel::Model,
        );
    }
    // The person said how hard the work is that a local model can do.
    if local_models::is_local_model(tool) {
        return match local_models::offer(tool, level) {
            local_models::Offer::Nothing => RankedModel::Unavailable { series: None },
            local_models::Offer::Model(model) => RankedModel::Model(model),
            local_models::Offer::Stopped(why) => RankedModel::Stopped(why),
        };
    }
    gwt_agent::resolve_agent_id(tool)
        .map_or(RankedModel::ToolChooses, |tool| at_level(&tool, level))
}

/// Whether gwt knows which models `tool` starts.
pub(crate) fn has_levels(tool: &str) -> bool {
    model_for(tool, Proficiency::Level1) != RankedModel::ToolChooses
}

/// The level to start work at whose level nobody decided. It is `first`, unless
/// no model of any of `tools` is in that row at all: a machine with Grok Build
/// alone starts at Level 1 instead of waiting for a tool it does not have. A
/// tool whose list lacks the model only now still counts. A local model does
/// not: the person said which levels it gets (tools-and-accounts FR-057).
pub(crate) fn first_level_offered(tools: &[String], first: Proficiency) -> Proficiency {
    let offers = |level: Proficiency| {
        tools
            .iter()
            .filter(|tool| !local_models::is_local_model(tool))
            .any(|tool| model_for(tool, level) != RankedModel::Unavailable { series: None })
    };
    let index = first as usize;
    let nearest = LEVELS[..=index].iter().rev().chain(&LEVELS[index + 1..]);
    nearest
        .copied()
        .find(|level| offers(*level))
        .unwrap_or(first)
}

/// Why `tool` cannot start work of `level` now, in words for the user, or
/// `None` when it can. A tool gwt knows no models of gives no reason here.
pub(crate) fn level_unavailable(tool: &str, level: Proficiency) -> Option<String> {
    let series = match model_for(tool, level) {
        RankedModel::Unavailable { series } => series,
        RankedModel::Stopped(why) => return Some(local_models::wait_reason(&why)),
        RankedModel::ToolChooses | RankedModel::Model(_) => return None,
    };
    let name = crate::execution_environments::tool_name(tool);
    let level = level as usize + 1;
    Some(match series {
        Some(series) => format!("{name} lists no {series} model, which Level {level} needs"),
        None => format!("{name} offers no Level {level} model"),
    })
}

/// What a Session records about the level that chose its model, or `None` when
/// something else did.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct RankRecord {
    /// `level_3@<table revision>`, so a later table can be told apart.
    pub rank: String,
    /// The series of the level, when the tool does not offer it and the tool's
    /// own default stands in (only a Project Manager starts so).
    pub substituted_for: Option<&'static str>,
}

pub(crate) fn rank_record(
    tool: &str,
    level: Proficiency,
    model: Option<&str>,
) -> Option<RankRecord> {
    let substituted_for = match model_for(tool, level) {
        RankedModel::Unavailable { series } if model.is_none() => series,
        RankedModel::Model(name) if Some(name.as_str()) == model => None,
        _ => return None,
    };
    Some(RankRecord {
        rank: format!("level_{}@{MODEL_RANKS_REVISION}", level as usize + 1),
        substituted_for,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launch_wizard::codex_models::test_override;

    fn models(tool: &str) -> Vec<RankedModel> {
        LEVELS.iter().map(|level| model_for(tool, *level)).collect()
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
        let none = RankedModel::Unavailable { series: None };
        assert_eq!(
            models("grok"),
            vec![RankedModel::Model("grok-4.7".into()), none.clone(), none]
        );
        for tool in ["opencode", "my-codex-wrapper", ""] {
            assert_eq!(models(tool), vec![RankedModel::ToolChooses; 3], "{tool}");
        }
    }

    /// tools-and-accounts FR-049: the plan of the account decides what there is.
    #[test]
    fn antigravity_starts_what_its_account_lists() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let none = RankedModel::Unavailable { series: None };
        assert_eq!(models("agy"), vec![none.clone(); 3], "signed out");
        let model = |id: &str| RankedModel::Model(id.into());
        let lists = crate::antigravity_cli::tests::signed_in_with;
        lists(&[
            "gemini-9-new-high",
            "gemini-4-hydrogen-high",
            "claude-fable-5-2",
        ]);
        let hydrogen = model("gemini-4-hydrogen");
        assert_eq!(models("agy"), vec![none.clone(), hydrogen.clone(), none]);
        // The table says which one of a level comes first, not the tool.
        lists(&[
            "gemini-4-argon-low",
            "gemini-4-carbon-high",
            "gemini-4-hydrogen-high",
            "gemini-4-neon-high",
        ]);
        let all = vec![model("gemini-4-argon"), hydrogen, model("gemini-4-neon")];
        assert_eq!(models("agy"), all);
    }

    #[test]
    fn undecided_work_starts_at_a_level_the_machine_has() {
        use Proficiency::{Level1, Level2, Level3};
        let first = |tools: &[&str], level| {
            let tools: Vec<_> = tools.iter().map(|tool| tool.to_string()).collect();
            first_level_offered(&tools, level)
        };
        assert_eq!(first(&["grok"], Level3), Level1);
        assert_eq!(first(&["grok"], Level2), Level1);
        assert_eq!(first(&["grok", "claude"], Level2), Level2);
        assert_eq!(first(&["codex"], Level3), Level3);
        assert_eq!(first(&["opencode"], Level2), Level2);
        assert_eq!(first(&[], Level2), Level2);
    }

    /// AC-008: a level belongs to the model, whichever tool names it.
    #[test]
    fn a_model_has_the_same_level_in_every_tool_and_an_unknown_one_has_none() {
        let level = |model: &str| level_of_model(model).map(|level| level as usize + 1);
        for (model, expected) in [
            ("fable", 3),
            ("claude-fable-5-2", 3),
            ("anthropic/claude-opus-5-6", 2),
            ("Claude Sonnet 5.6", 1),
            ("openai/gpt-6.3-astra", 3),
            ("gpt-6.1-sol", 2),
            ("gpt-6.1-terra", 1),
            ("zai/glm-5.3", 1),
            ("glm-5.4", 1),
            ("gemini-4-neon", 3),
            ("gemini-helium", 2),
            ("gemini-4-hydrogen", 2),
            (" grok-4.7 ", 1),
        ] {
            assert_eq!(level(model), Some(expected), "{model}");
        }
        for model in [
            "",
            "haiku",
            "claude-haiku-5-5",
            "gpt-9-astra-mini",
            "gpt-6-luna",
            "glm-5.3-flash",
            "glm-6",
            "opus-clone",
            "local/sol",
        ] {
            assert_eq!(level(model), None, "{model}");
        }
    }

    /// AC-015: Levels 3 and 2 have four seats each, one for a series, so that
    /// a new model takes a seat from another instead of adding one.
    #[test]
    fn levels_with_seats_stay_within_them() {
        // Two versions of a series share its seat: `glm-5.4` and `glm-5.3`.
        let series = |model: &str| {
            // Google's successor to Gemini 4 Hydrogen, under a name of its own.
            let model = match model {
                "gemini-helium" => "gemini-4-hydrogen",
                model => model,
            };
            let words = model.split('-');
            words
                .filter(|word| !word.contains(|c: char| c.is_ascii_digit()))
                .collect::<Vec<_>>()
                .join("-")
        };
        for level in [Proficiency::Level2, Proficiency::Level3] {
            let index = level as usize;
            let others = OTHER_MODELS.iter().filter(|(_, offered)| *offered == level);
            let seated: std::collections::BTreeSet<_> = others
                .map(|(model, _)| series(model))
                .chain([CLAUDE[index].to_string(), OPENAI[index].to_string()])
                .collect();
            assert!(seated.len() <= 4, "Level {}: {seated:?}", index + 1);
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
    /// is never started as another one.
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
        let missing = RankedModel::Unavailable {
            series: Some("astra"),
        };
        assert_eq!(model_for("codex", Proficiency::Level3), missing);
        let record = |level, model| {
            rank_record("codex", level, model).map(|record| (record.rank, record.substituted_for))
        };
        let level_3 = format!("level_3@{MODEL_RANKS_REVISION}");
        assert_eq!(
            record(Proficiency::Level3, Some("gpt-7-terra")),
            None,
            "a lower level never stands in"
        );
        assert_eq!(
            record(Proficiency::Level3, None),
            Some((level_3, Some("astra"))),
            "the tool's default, which starts a Project Manager"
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
    }
}
