//! Which answers a phone asks for twice (mobile-remote-access FR-065). A thumb
//! hits the wrong button more easily than a mouse does, and some answers let
//! gwt do what nobody can take back.

use gwt_core::decision_queue::{DecisionItem, BOOST_OPERATION, FEEDBACK_TARGET_PREFIX};

const DELETES: &str = "It can delete something, and gwt cannot bring that back.";
const PUBLIC: &str = "Others can read it at once, and gwt cannot take it back.";
const PUBLISHES: &str = "It can publish something, and gwt cannot take that back.";
const HIDDEN: &str = "It merges the hidden characters too. They can hold orders for an AI.";
const SPENDS: &str = "It uses up your plan's limit sooner.";
const UNKNOWN: &str = "gwt may not be able to take this back.";

/// What to say about a card that lets gwt do one of these. They are the operations of the PM and of agents, and the scopes of gwt's own
/// questions.
const ASKED_TWICE: &[(&str, &[&str])] = &[
    (
        DELETES,
        &[
            "agent.backend.delete",
            "agent.custom.delete",
            "branch.prune_merged",
            // Making a container again drops what was changed inside.
            "container.change",
            "pm.theme.delete",
            "settings.environment_set.delete",
            "worktree.remove_merged",
        ],
    ),
    (
        PUBLIC,
        &[
            "discussion.create",
            "issue.comment",
            "issue.create",
            "issue.spec.create",
            "pm.team_question.send",
            "pr.comment",
            "pr.create",
            "pr.create_from_ci",
            "pr.review.submit",
            "pr.review_threads.reply_and_resolve",
            "release.metadata.set",
        ],
    ),
    (
        PUBLISHES,
        &[
            "actions.dispatch",
            "actions.release_policy.add",
            "repository.settings.set",
        ],
    ),
    (HIDDEN, &["pr.hidden_characters"]),
    (SPENDS, &[BOOST_OPERATION]),
];

/// What can be put back, ended or stopped again. Anything in neither list is
/// asked twice, so that a new operation is never let through by being new.
const ONE_PRESS: &[&str] = &[
    "actions.diagnostic.policy.add",
    "actions.diagnostic.policy.rollback",
    "actions.diagnostic.request",
    "actions.release_policy.rollback",
    "actions.rerun",
    "agent.tool.auto_update.set",
    "agent.tool.maintain",
    "issue.close",
    "issue.monitor.first_order",
    "issue.monitor.outside_issue",
    "issue.monitor.person_order",
    "issue.settle",
    "pane.close",
    "pane.restart",
    "pm.direct_talk.computer",
    "pm.loop_interval.set",
    "pm.message.send",
    "pm.team_question.person",
    "pr.auto_merge.enable",
    "pr.close",
    "pr.reopen",
    "project.base_branch.set",
    "project.clone",
    "project.container_use.set",
    "project.environment_set.set",
    "project.execution.choose",
    "project.mark.set",
    "repository.branch_protection.update",
    "repository.required_checks.update",
    "scheduler.stop",
    "settings.agent_resource.set",
    "settings.autostart.set",
    "settings.board_provider.set",
    "settings.environment_set.create",
    "settings.environment_set.default.set",
    "settings.machine.set",
    "settings.notifications.set",
    "settings.system.set",
    "update.apply_when_idle",
    "update.auto_apply.cancel",
    "update.download",
    "update.download.cancel",
    "update.hours.set",
    "update.settings.set",
    "usage.claude_account.set",
    "usage.refresh",
    "worktree.gc_build_artifacts",
];

fn of_operation(operation: &str) -> Option<&'static str> {
    if ONE_PRESS.contains(&operation) {
        return None;
    }
    let why = ASKED_TWICE
        .iter()
        .find(|(_, operations)| operations.contains(&operation))
        .map_or(UNKNOWN, |(why, _)| why);
    Some(why)
}

/// What to say before the first option of this card is taken, if that is one
/// that nobody can take back. The first one is the yes on every card that lets
/// gwt act, and every other answer leaves things as they are.
pub fn before_the_yes(item: &DecisionItem) -> Option<&'static str> {
    if item.target.starts_with(FEEDBACK_TARGET_PREFIX) {
        return Some(PUBLIC);
    }
    of_operation(&item.confirms.as_ref()?.operation)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gwt_core::{pm_authorization, pm_change, user_rule};

    /// A new operation has to be put into one of the lists.
    #[test]
    fn every_operation_that_can_be_asked_about_is_in_one_list() {
        let host = pm_authorization::HOST_OPERATIONS
            .iter()
            .map(|(name, _)| *name);
        let known: Vec<&str> = host
            .chain(pm_authorization::OPERATIONS.iter().copied())
            .chain(pm_authorization::CONFIRMED_DELETIONS.iter().copied())
            .chain(user_rule::stoppable())
            .chain([BOOST_OPERATION])
            .collect();
        for operation in known {
            let twice = of_operation(operation);
            assert_ne!(twice, Some(UNKNOWN), "{operation} is in no list");
            let words = pm_change::words(operation).map_or("", |words| words.ask);
            if words.starts_with("delete") {
                assert_eq!(twice, Some(DELETES), "{operation}");
            }
        }
        for (_, operations) in ASKED_TWICE {
            for operation in *operations {
                assert!(!ONE_PRESS.contains(operation), "{operation} is in both");
            }
        }
        assert_eq!(of_operation("something.new"), Some(UNKNOWN));
    }
}
