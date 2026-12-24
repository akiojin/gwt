//! Which repository-administration changes the PM may carry out (Issue #8617).
//!
//! The owner decided the delegated part field by field. Anything else in a
//! request refuses the whole request, whatever instruction or approval id comes
//! with it. The delegated part also waits for a PM-only GitHub App identity:
//! see [`CliEnv::require_isolated_administration`].
use std::io;

use gwt_core::pm_authorization::{OperationIntent, ADMINISTRATION};
use serde_json::Value;

use crate::cli::CliEnv;

/// Where the owner makes the change on GitHub.
pub(in crate::cli) fn owner_action(operation: &str) -> &'static str {
    match operation {
        "repository.required_checks.update" => "The owner edits the protection rule for `develop` or `main` on GitHub: Settings > Branches > Require status checks to pass before merging. Give the exact check names to add or remove, and re-read the rule afterwards.",
        "repository.branch_protection.update" => "The owner edits the protection rule for `develop` or `main` on GitHub: Settings > Branches. Give the exact toggles with their current and new values, and re-read the rule afterwards.",
        _ => "The owner changes the repository on GitHub: About on the repository page for description, website and topics, or Settings for features, merge options, default branch, archive and security. Give the exact fields with their current and new values, and re-read them afterwards.",
    }
}

/// The requested changes that stay with the owner, in request order.
fn owner_only(intent: &OperationIntent) -> Vec<String> {
    let fields = intent.params.as_object().into_iter().flatten();
    match intent.operation.as_str() {
        "repository.required_checks.update" => intent.params["remove"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|name| format!("remove {name}"))
            .collect(),
        "repository.branch_protection.update" => fields
            .filter(|(key, value)| {
                *key != "branch" && **value != Value::Bool(key.as_str() != "allow_force_pushes")
            })
            .map(|(key, value)| format!("{key}:{value}"))
            .collect(),
        _ => fields
            .flat_map(|(key, value)| match (key.as_str(), value.as_object()) {
                ("security_and_analysis", Some(features)) => features
                    .iter()
                    .filter(|(feature, setting)| {
                        // Advanced Security is a paid product.
                        !matches!(
                            feature.as_str(),
                            "secret_scanning" | "secret_scanning_push_protection"
                        ) || setting["status"] != "enabled"
                    })
                    .map(|(feature, setting)| format!("{feature}:{}", setting["status"]))
                    .collect(),
                (
                    "description"
                    | "homepage"
                    | "topics"
                    | "squash_merge_commit_title"
                    | "squash_merge_commit_message"
                    | "merge_commit_title"
                    | "merge_commit_message",
                    _,
                ) => Vec::new(),
                _ => vec![format!("{key}:{value}")],
            })
            .collect(),
    }
}

/// Refuse before any read, authorization record or GitHub request.
pub(super) fn require_delegated<E: CliEnv>(env: &E, intent: &OperationIntent) -> io::Result<()> {
    if !ADMINISTRATION.contains(&intent.operation.as_str()) {
        return Ok(());
    }
    let owner_only = owner_only(intent);
    let reason = if owner_only.is_empty() {
        match env.require_isolated_administration() {
            Ok(()) => return Ok(()),
            Err(error) => error.to_string(),
        }
    } else {
        format!("the owner keeps {}", owner_only.join(", "))
    };
    Err(io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!(
            "{} refused: {reason}. No instruction_id or approval_id changes this, and nothing was changed. {} Never use a raw GitHub write instead.",
            intent.operation,
            owner_action(&intent.operation)
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn refusal(isolated: bool, operation: &str, params: Value) -> Option<String> {
        let mut env = crate::cli::TestEnv::new(std::path::PathBuf::from("."));
        env.isolated_administration = isolated;
        let intent = OperationIntent {
            operation: operation.into(),
            params,
        };
        // The scope decides about requests the typed validation accepts.
        super::super::validate(&intent).unwrap();
        require_delegated(&env, &intent)
            .err()
            .map(|error| error.to_string())
    }

    #[test]
    fn only_the_decided_part_of_each_group_is_delegated() {
        const CHECKS: &str = "repository.required_checks.update";
        const PROTECTION: &str = "repository.branch_protection.update";
        const SETTINGS: &str = "repository.settings.set";
        let security = |feature: &str, status: &str| {
            let mut features = serde_json::Map::new();
            features.insert(feature.into(), json!({ "status": status }));
            json!({ "security_and_analysis": features })
        };
        for (operation, params) in [
            (CHECKS, json!({"branch":"develop","add":["Lint"]})),
            (
                PROTECTION,
                json!({"branch":"main","allow_force_pushes":false,"required_conversation_resolution":true,"enforce_admins":true,"strict":true}),
            ),
            (SETTINGS, json!({"description":"New","homepage":""})),
            (SETTINGS, json!({"topics":["agents"]})),
            (
                SETTINGS,
                json!({"squash_merge_commit_title":"PR_TITLE","squash_merge_commit_message":"PR_BODY","merge_commit_title":"PR_TITLE","merge_commit_message":"BLANK"}),
            ),
            (SETTINGS, security("secret_scanning", "enabled")),
            (
                SETTINGS,
                security("secret_scanning_push_protection", "enabled"),
            ),
        ] {
            assert_eq!(refusal(true, operation, params.clone()), None, "{params}");
            let refused = refusal(false, operation, params.clone())
                .unwrap_or_else(|| panic!("no isolated identity: {params}"));
            assert!(refused.contains("The owner"), "{refused}");
        }
        for (operation, params, kept) in [
            (
                CHECKS,
                json!({"branch":"develop","add":["Lint"],"remove":["Rust"]}),
                "remove \"Rust\"",
            ),
            (
                PROTECTION,
                json!({"branch":"main","allow_force_pushes":true}),
                "allow_force_pushes:true",
            ),
            (
                PROTECTION,
                json!({"branch":"main","allow_force_pushes":false,"enforce_admins":false}),
                "enforce_admins:false",
            ),
            (
                PROTECTION,
                json!({"branch":"main","strict":false}),
                "strict:false",
            ),
            (
                PROTECTION,
                json!({"branch":"main","required_conversation_resolution":false}),
                "required_conversation_resolution:false",
            ),
            (
                SETTINGS,
                json!({"description":"New","has_discussions":true}),
                "has_discussions:true",
            ),
            (
                SETTINGS,
                security("secret_scanning", "disabled"),
                "secret_scanning:\"disabled\"",
            ),
            (
                SETTINGS,
                security("advanced_security", "enabled"),
                "advanced_security:\"enabled\"",
            ),
        ] {
            let refused = refusal(true, operation, params.clone())
                .unwrap_or_else(|| panic!("must stay with the owner: {params}"));
            assert!(refused.contains(kept), "{refused}");
        }
        for key in [
            "archived",
            "has_issues",
            "has_projects",
            "has_wiki",
            "has_discussions",
            "is_template",
            "allow_forking",
            "allow_squash_merge",
            "allow_merge_commit",
            "allow_rebase_merge",
            "allow_auto_merge",
            "allow_update_branch",
            "delete_branch_on_merge",
        ] {
            for value in [true, false] {
                let mut params = json!({});
                params[key] = value.into();
                assert!(refusal(true, SETTINGS, params).is_some(), "{key}:{value}");
            }
        }
        assert!(refusal(true, SETTINGS, json!({"default_branch":"trunk"})).is_some());
        assert_eq!(refusal(false, "pr.reopen", json!({"number":7})), None);
    }
}
