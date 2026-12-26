//! Model → context-window-size lookup (SPEC-2970 FR-018, Issue #3986).
//!
//! Used to estimate per-session "context left" when the source does not embed
//! the window size. Codex rollouts normally carry `info.model_context_window`
//! directly, so this table serves Claude transcripts first and acts as the
//! fallback for Codex rollouts that omit the window. Unknown models return
//! `None`, which the UI renders as "tokens only, no remaining %".

/// Known model families and their approximate context window (tokens).
///
/// Each entry is matched on a name boundary — the model id equals the family
/// or starts with it followed by a separator — never as a free substring, so a
/// new generation (`gpt-6`, `gpt-7`, ...) cannot be swallowed by an older
/// entry. The launch wizard catalog test
/// (`launch_wizard::options::tests::every_catalog_model_resolves_a_context_limit`)
/// walks every selectable model against this table, so adding a catalog row
/// without a family entry fails that test instead of silently returning
/// `None`.
const KNOWN_FAMILIES: &[(&str, u64)] = &[
    // Specific model windows precede the standard Claude family estimate.
    ("claude-fable-5", 1_000_000),
    ("claude-mythos-5", 1_000_000),
    ("claude", 200_000),
    ("fable", 1_000_000),
    // OpenAI generations from the Codex picker catalog. Codex reports the
    // real window in its rollout; these are defensive estimates only.
    ("gpt-6", 400_000),
    ("gpt-5", 400_000),
    ("codex", 400_000),
];

/// Series aliases Claude Code resolves to its newest model of that series.
const CLAUDE_ALIASES: [&str; 4] = ["fable", "opus", "sonnet", "haiku"];

/// Whether `observed`, the model a transcript names, is another model than
/// `requested`, the one the session was launched with (Issue #9052). A name
/// that cannot be compared, such as an alias with its own rules, never differs.
pub fn runs_another_model(requested: &str, observed: &str) -> bool {
    let bare = |model: &str| {
        let model = model.trim().to_ascii_lowercase();
        model
            .split_once('[')
            .map_or(model.clone(), |(name, _)| name.to_string())
    };
    let (requested, observed) = (bare(requested), bare(observed));
    if observed.is_empty() {
        return false;
    }
    if CLAUDE_ALIASES.contains(&requested.as_str()) {
        return !observed
            .split(|ch: char| !ch.is_ascii_alphanumeric())
            .any(|part| part == requested);
    }
    // A full name may carry a provider prefix or a release date on one side.
    (requested.starts_with("claude-") || requested.starts_with("gpt-"))
        && !dated_name_of(&observed, &requested)
        && !dated_name_of(&requested, &observed)
}

/// `name`, or `name` with a provider prefix and a release date or version.
fn dated_name_of(model: &str, name: &str) -> bool {
    model.find(name).is_some_and(|start| {
        let (prefix, rest) = (&model[..start], &model[start + name.len()..]);
        (prefix.is_empty() || prefix.ends_with(['.', '/']))
            && (rest.is_empty()
                || rest
                    .strip_prefix(['-', '@'])
                    .is_some_and(|date| date.len() >= 8 && date.as_bytes()[0].is_ascii_digit()))
    })
}

/// The first version of each Claude series that runs with the 1M window by
/// default (Claude Code's model configuration page, December 2026).
const NATIVE_1M_FROM: [(&str, (u32, u32)); 3] =
    [("opus", (4, 7)), ("sonnet", (5, 0)), ("haiku", (5, 5))];

/// Whether Claude Code runs `model` with the 1M window without a `[1m]` suffix.
/// A bare alias, which the launch wizard passes as `--model`, is the newest
/// model of its series.
pub fn has_native_1m(model: &str) -> bool {
    let model = model.trim().to_ascii_lowercase();
    if ["claude-fable-", "claude-mythos-"]
        .iter()
        .any(|family| model.starts_with(family))
        || CLAUDE_ALIASES.contains(&model.as_str())
    {
        return true;
    }
    NATIVE_1M_FROM.iter().any(|(series, from)| {
        let Some(version) = model.strip_prefix(&format!("claude-{series}-")) else {
            return false;
        };
        // A release date can follow the version: it is no minor version.
        let mut numbers = version
            .split('-')
            .map_while(|part| part.parse::<u32>().ok().filter(|_| part.len() < 3));
        numbers
            .next()
            .is_some_and(|major| (major, numbers.next().unwrap_or(0)) >= *from)
    })
}

/// Return the approximate context window size (in tokens) for a model name,
/// or `None` when the model is unknown. Matching is case-insensitive and
/// family-based (see `KNOWN_FAMILIES`) so versioned names such as
/// `claude-opus-4-7` or `gpt-6-astra` resolve to their family's window.
pub fn context_limit(model: &str) -> Option<u64> {
    let m = model.to_ascii_lowercase();

    // Explicit 1M-context beta variants take priority over the family table.
    if m.contains("[1m]") || m.contains("-1m") || m.contains("1m-context") || has_native_1m(&m) {
        return Some(1_000_000);
    }

    let resolved = KNOWN_FAMILIES
        .iter()
        .find(|(family, _)| matches_family(&m, family))
        .map(|(_, window)| *window);

    if resolved.is_none() && !m.is_empty() {
        tracing::debug!(
            model,
            "context window unknown for model; context-left estimate unavailable"
        );
    }
    resolved
}

/// `model` names `family` exactly, or starts with it followed by a separator.
fn matches_family(model: &str, family: &str) -> bool {
    match model.strip_prefix(family) {
        Some("") => true,
        Some(rest) => rest.starts_with(['-', '.', '_', ':', '@', '[', ' ']),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_comparable_other_model_counts_as_another() {
        for (requested, observed) in [
            ("fable", "claude-fable-5-2"),
            ("fable[1m]", "claude-fable-5-2"),
            ("opus", "us.anthropic.claude-opus-5-20261001-v1:0"),
            ("claude-opus-5", "claude-opus-5-20261001"),
            ("claude-opus-5", "us.anthropic.claude-opus-5-20261001-v1:0"),
            ("gpt-6.3-astra", "gpt-6.3-astra"),
            ("opusplan", "claude-sonnet-5-6"),
            ("default", "claude-opus-5"),
            ("fable", ""),
        ] {
            assert!(
                !runs_another_model(requested, observed),
                "{requested} {observed}"
            );
        }
        for (requested, observed) in [
            ("fable", "claude-opus-5-6"),
            ("claude-opus-5", "claude-opus-5-6"),
            ("claude-opus-5-6", "claude-sonnet-5-6"),
            ("gpt-6.3-astra", "gpt-6.3-astra-mini"),
            ("gpt-6.3-astra", "gpt-6.2-sol"),
        ] {
            assert!(
                runs_another_model(requested, observed),
                "{requested} {observed}"
            );
        }
    }

    #[test]
    fn fable_and_mythos_use_one_million_context() {
        assert_eq!(context_limit("claude-fable-5"), Some(1_000_000));
        assert_eq!(context_limit("CLAUDE-MYTHOS-5"), Some(1_000_000));
    }

    #[test]
    fn older_claude_models_resolve_to_200k() {
        for model in [
            "claude-opus-4-6",
            "claude-opus-4-20250514",
            "claude-sonnet-4-6",
            "Claude-Haiku-4-5-20251001",
            "claude-haiku-5",
            "claude-3-7-sonnet-20250219",
        ] {
            assert_eq!(context_limit(model), Some(200_000), "{model}");
        }
    }

    #[test]
    fn current_claude_models_have_one_million_without_a_suffix() {
        for model in [
            "claude-opus-4-7",
            "claude-opus-5-6",
            "claude-opus-5-20261001",
            "claude-sonnet-5",
            "Claude-Haiku-5-5",
            "claude-fable-5-2",
            "opus",
            "sonnet",
            "haiku",
        ] {
            assert_eq!(context_limit(model), Some(1_000_000), "{model}");
        }
    }

    #[test]
    fn one_million_variant_detected() {
        assert_eq!(context_limit("claude-opus-4-8[1m]"), Some(1_000_000));
        assert_eq!(context_limit("claude-sonnet-1m-context"), Some(1_000_000));
    }

    // Issue #3986 AC-3: the pre-existing gpt-5 / codex answers are unchanged.
    #[test]
    fn gpt5_codex_fallback() {
        assert_eq!(context_limit("gpt-5.5"), Some(400_000));
        assert_eq!(context_limit("gpt-5-codex"), Some(400_000));
        assert_eq!(context_limit("gpt-5.3-codex-spark"), Some(400_000));
        assert_eq!(context_limit("codex-mini-latest"), Some(400_000));
    }

    // Issue #3986 AC-1: the gpt-6 generation heads the Codex catalog and must
    // resolve instead of falling through the old `gpt-5` substring check.
    #[test]
    fn gpt6_generation_resolves() {
        assert_eq!(context_limit("gpt-6-astra"), Some(400_000));
        assert_eq!(context_limit("GPT-6-Astra"), Some(400_000));
    }

    // Issue #3986 AC-2: a family entry matches on a name boundary (exact, or
    // followed by a separator), never as a free substring of another name.
    #[test]
    fn family_match_requires_name_boundary() {
        assert_eq!(context_limit("gpt-5"), Some(400_000));
        assert_eq!(context_limit("gpt-50"), None);
        assert_eq!(context_limit("mygpt-5"), None);
        assert_eq!(context_limit("claudette-1"), None);
    }

    // Issue #3986 AC-4: unknown names are an explicit `None` (rendered as
    // "tokens only"), never a guessed window.
    #[test]
    fn unknown_model_is_none() {
        assert_eq!(context_limit("some-future-model"), None);
        assert_eq!(context_limit(""), None);
    }
}
