//! Who can push to a GitHub repository.
use std::collections::BTreeSet;

use serde_json::Value;

/// Read every collaborator that can push, in lower case. Any failure, such as
/// a sign-in without the right to list them, confirms nobody.
pub fn fetch(owner: &str, repo: &str) -> Result<BTreeSet<String>, String> {
    fetch_with(owner, repo, |path| {
        let hub = gwt_core::process_console::global();
        let output = gwt_core::process_console::spawn_logged_blocking(
            &hub,
            gwt_core::process_console::ProcessKind::Gh,
            "gh",
            &["api", path, "--include"],
            gwt_core::process_console::SpawnOptions::new("gh api collaborators")
                .github_caller("issue-monitor.repository-writers"),
        )
        .map_err(|error| error.to_string())?;
        if output.success() {
            Ok(output.stdout)
        } else {
            Err(output.stderr.trim().to_string())
        }
    })
}

fn fetch_with(
    owner: &str,
    repo: &str,
    fetch: impl FnMut(&str) -> Result<String, String>,
) -> Result<BTreeSet<String>, String> {
    let endpoint = format!("repos/{owner}/{repo}/collaborators?affiliation=all");
    let pages = crate::gh_rest::read_complete_pages_with(&endpoint, fetch)?;
    Ok(pages
        .rows
        .iter()
        .filter(|row| row.pointer("/permissions/push").and_then(Value::as_bool) == Some(true))
        .filter_map(|row| row.get("login").and_then(Value::as_str))
        .map(str::to_ascii_lowercase)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_people_who_can_push_are_writers_and_a_failed_page_confirms_nobody() {
        let page = r#"[{"login":"Owner","permissions":{"push":true}},{"login":"reader","permissions":{"push":false}},{"login":"unsaid"}]"#;
        let writers = fetch_with("o", "r", |path| {
            assert!(path.starts_with("repos/o/r/collaborators?affiliation=all&"));
            Ok(format!("HTTP/2.0 200 OK\n\n{page}"))
        })
        .unwrap();
        assert_eq!(writers, BTreeSet::from(["owner".to_string()]));
        assert!(fetch_with("o", "r", |_| Err("HTTP 403".into())).is_err());
    }
}
