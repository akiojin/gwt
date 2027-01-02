//! A PM's question becomes a decision card (Issue #9174).
//!
//! A provider's choice screen opens only inside the PM's own terminal, where
//! nobody may be looking, and the PM's turn waits behind it. What the user has
//! to decide belongs on a decision card, which Home shows for every project
//! (pm-conversation-home FR-024). So the screen is refused before
//! it opens, and the refusal carries the call that registers the question.
//!
//! Only a registered PM is held to this. An unattended implementation session
//! has [`autonomous_question_guard`](super::autonomous_question_guard), and a
//! session the user started keeps its question screen.

use std::path::Path;

use serde_json::{json, Value};

use super::{
    pm_prose_question::{choice_in_prose, ProseQuestion},
    pm_reporting, HookError, HookEvent, HookOutput,
};
use crate::autonomous_handoff::{extract_question, is_question_tool};

/// Denial headline. Stable so the contract is greppable.
pub const PM_QUESTION_SUMMARY: &str =
    "The PM asks on a decision card, not on a choice screen in its own terminal";

pub fn handle_with_input(
    input: &str,
    worktree_root: &Path,
    current_session: Option<&str>,
) -> Result<HookOutput, HookError> {
    let Some(event) = HookEvent::read_from_str(input)? else {
        return Ok(HookOutput::Silent);
    };
    if !event.tool_name.as_deref().is_some_and(is_question_tool)
        || !super::is_resident_pm_session(worktree_root, current_session)
    {
        return Ok(HookOutput::Silent);
    }
    Ok(denial(event.tool_input.as_ref()))
}

fn denial(input: Option<&Value>) -> HookOutput {
    let calls: Vec<String> = questions(input).into_iter().map(registration).collect();
    HookOutput::pre_tool_use_permission(
        PM_QUESTION_SUMMARY,
        format!(
            "The choice screen opens only in this terminal, so the user may never see it. {}\n\n\
A question whose answer is a name, a number or free text is no decision card. Ask it in the conversation, with an example.",
            how_to_register(&calls)
        ),
    )
}

fn how_to_register(calls: &[String]) -> String {
    format!(
        "Register the question; Home shows it as a card with one button per option.\n\n\
Fill in every `<...>` and run:\n\n{}\n\n\
- `options`: 2 to 4, the one you recommend first. `option_effects`: what each one changes, one line each, in the same order.\n\
- `issue`: add the Issue number when the question belongs to one.\n\
- Several questions are several registrations.\n\n\
The answer comes back into this conversation by itself. Do not wait for it: go on with everything that does not depend on it.",
        calls.join("\n\n")
    )
}

/// A choice the PM wrote into its last words goes onto a card too, before the
/// turn ends (decision-queue FR-039). Once per turn, so a question that is
/// none, or that cannot be registered, never keeps the PM from ending.
pub(super) fn handle_stop(input: &str, worktree: &Path, session: Option<&str>) -> HookOutput {
    let Some(session) = pm_reporting::registered_pm_session(worktree, session) else {
        return HookOutput::Silent;
    };
    let remind = || -> std::io::Result<HookOutput> {
        let input: Value = serde_json::from_str(input).unwrap_or_default();
        let said = match input.get("last_assistant_message").and_then(Value::as_str) {
            Some(answer) => answer.to_owned(),
            // A choice mentioned while working is not a request for a decision
            // (pm-conversation-home FR-073).
            None => super::overall_pm::answer_of_the_turn(&session)?,
        };
        let Some(asked) = choice_in_prose(&said) else {
            return Ok(HookOutput::Silent);
        };
        if !pm_reporting::first_unregistered_choice(worktree, &session, &asked.question)? {
            return Ok(HookOutput::Silent);
        }
        Ok(HookOutput::stop_block(prose_reason(&asked)))
    };
    remind().unwrap_or_else(|error| {
        tracing::warn!(%error, "a choice in the PM's text was not looked at");
        HookOutput::Silent
    })
}

fn prose_reason(asked: &ProseQuestion) -> String {
    let options: Vec<Value> = asked
        .options
        .iter()
        .map(|(label, effect)| json!({"label": label, "description": effect}))
        .collect();
    let call = registration(&json!({"question": asked.question, "options": options}));
    format!(
        "Your answer ends with a choice for the user: {:?}. Written in the conversation it is easy to miss, and Home does not count it. {}\n\n\
Then end with one line that says the card is on Home. Do not write the question out again.\n\n\
End as it is when the user has to answer in their own words (a name, a number, free text), when nobody has to answer it, or when the registration failed. This reminder is issued once per turn.",
        asked.question,
        how_to_register(&[call])
    )
}

/// The tool's questions, each with its own options.
fn questions(input: Option<&Value>) -> Vec<&Value> {
    let asked: Vec<&Value> = input
        .and_then(|input| input.get("questions"))
        .and_then(Value::as_array)
        .map(|questions| questions.iter().collect())
        .unwrap_or_default();
    if asked.is_empty() {
        return vec![input.unwrap_or(&Value::Null)];
    }
    asked
}

/// The call that registers `question`, with what the tool call already said.
fn registration(question: &Value) -> String {
    let asked = extract_question(Some(question));
    let blank_or = |text: &str, blank: &str| {
        if text.trim().is_empty() {
            blank.to_owned()
        } else {
            text.to_owned()
        }
    };
    let (options, effects): (Vec<String>, Vec<String>) = if asked.options.len() < 2 {
        ["first", "second"]
            .map(|nth| {
                (
                    format!("<{nth} option>"),
                    format!("<what the {nth} changes>"),
                )
            })
            .into_iter()
            .unzip()
    } else {
        asked
            .options
            .iter()
            .map(|option| {
                (
                    option.label.clone(),
                    blank_or(&option.description, "<what it changes>"),
                )
            })
            .unzip()
    };
    let envelope = json!({
        "schema_version": 1,
        "operation": "decision.register",
        "params": {
            "kind": "product",
            "target": "<what it is about, in a few words>",
            "question": asked.question,
            "materials": "<what the user needs to know to choose>",
            "options": options,
            "option_effects": effects,
            "recommendation": "<the option you recommend>",
            "reason": "<why>",
            "against": "<what speaks against it, or that you found nothing>",
            "unknowns": "<what is not known yet, or that nothing is open>",
        }
    });
    format!("gwtd <<'JSON'\n{envelope}\nJSON")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the refusal prints is what `decision.register` accepts.
    #[test]
    fn the_refusal_carries_one_registration_per_question() {
        let output = denial(Some(&json!({"questions": [
            {"question": "Ship today?", "options": [
                {"label": "Ship", "description": "Users get it tonight."},
                {"label": "Wait"}]},
            {"question": "Which\nname?"},
        ]})));
        assert_eq!(output.summary(), PM_QUESTION_SUMMARY);
        let calls: Vec<Value> = output
            .permission_decision_reason()
            .split("gwtd <<'JSON'\n")
            .skip(1)
            .map(|call| serde_json::from_str(call.split("\nJSON").next().unwrap()).unwrap())
            .collect();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0]["params"]["question"], "Ship today?");
        assert_eq!(calls[0]["params"]["options"], json!(["Ship", "Wait"]));
        assert_eq!(
            calls[0]["params"]["option_effects"],
            json!(["Users get it tonight.", "<what it changes>"])
        );
        assert_eq!(calls[1]["params"]["question"], "Which\nname?");
        for call in &calls {
            let operation = call["operation"].as_str().unwrap();
            crate::cli::json_envelope::parse_operation(operation, &call["params"])
                .expect("the printed call is accepted");
        }
    }

    #[test]
    fn a_call_without_readable_questions_still_gets_the_way_out() {
        for input in [None, Some(json!("?")), Some(json!({"questions": []}))] {
            let output = denial(input.as_ref());
            let detail = output.permission_decision_reason();
            assert!(detail.contains("decision.register"), "{detail}");
            assert!(detail.contains("<first option>"), "{detail}");
        }
    }
}
