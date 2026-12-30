//! The private repository on GitHub that joins this person's computers
//! (request-task-sharing FR-040, FR-041).
//!
//! One press finds it or creates it, so the same press on every computer leads
//! to the same place. gwt creates one only on that press.

use serde_json::Value;

const NAME: &str = "gwt-my-computers";
const DESCRIPTION: &str =
    "gwt uses this to share requests and work between your own computers. Keep it private.";

/// Why GitHub did not do what it was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Refused {
    NotFound,
    Other(String),
}

/// `gh api` with these arguments.
pub(super) type Api<'a> = &'a dyn Fn(&[&str]) -> Result<Value, Refused>;

pub(super) fn api(args: &[&str]) -> Result<Value, Refused> {
    use gwt_core::process_console::{self, ProcessKind, SpawnOptions};
    let args = [&["api", "--hostname", "github.com"], args].concat();
    let output = process_console::spawn_logged_blocking(
        &process_console::global(),
        ProcessKind::Gh,
        "gh",
        &args,
        // The answer holds more of the account than the Console should show.
        SpawnOptions::new("gh api repository of the person's computers").forward_output(false),
    )
    .map_err(|error| Refused::Other(error.to_string()))?;
    if !output.success() {
        let reason = output.stderr.trim();
        return Err(if reason.contains("(HTTP 404)") {
            Refused::NotFound
        } else {
            Refused::Other(reason.to_string())
        });
    }
    serde_json::from_str(&output.stdout).map_err(|error| Refused::Other(error.to_string()))
}

/// `owner/name` of the repository, created if this person has none yet.
pub(super) fn find_or_create(api: Api) -> Result<String, String> {
    let asked = |refused| match refused {
        Refused::NotFound => "GitHub did not say whose account this is.".to_string(),
        Refused::Other(reason) => {
            format!("GitHub was not reached with the account of the gh command: {reason}")
        }
    };
    let me = api(&["user"]).map_err(asked)?;
    let me = me["login"].as_str().filter(|login| !login.is_empty());
    let me = me.ok_or_else(|| asked(Refused::NotFound))?;
    if let Some(found) = find(api, me)? {
        return Ok(found);
    }
    let description = format!("description={DESCRIPTION}");
    let name = format!("name={NAME}");
    let created = api(&[
        "user/repos",
        "--method",
        "POST",
        "-f",
        &name,
        "-f",
        &description,
        "-F",
        "private=true",
        "-F",
        "has_issues=false",
        "-F",
        "has_projects=false",
        "-F",
        "has_wiki=false",
    ]);
    let refused = match created {
        Ok(created) => return usable(&created, me),
        Err(refused) => refused,
    };
    // Another computer of the person was faster, or the answer was lost. What
    // gh prints does not say which, so GitHub is asked again.
    if let Some(found) = find(api, me)? {
        return Ok(found);
    }
    Err(match refused {
        Refused::Other(reason) => format!("GitHub did not create the repository: {reason}"),
        Refused::NotFound => "GitHub did not create the repository.".into(),
    })
}

fn find(api: Api, me: &str) -> Result<Option<String>, String> {
    match api(&[&format!("repos/{me}/{NAME}")]) {
        Ok(found) => usable(&found, me).map(Some),
        Err(Refused::NotFound) => Ok(None),
        Err(Refused::Other(reason)) => Err(format!("GitHub did not answer: {reason}")),
    }
}

/// Nothing goes to one that others can read, or that is there for something
/// else.
fn usable(repository: &Value, me: &str) -> Result<String, String> {
    let is = |field: &str| repository.pointer(field).and_then(Value::as_str);
    let ours = is("/owner/login").is_some_and(|owner| owner.eq_ignore_ascii_case(me))
        && is("/name") == Some(NAME)
        && is("/description") == Some(DESCRIPTION);
    if !ours {
        return Err(format!(
            "{me}/{NAME} on GitHub is not one that gwt made, so nothing was changed. Rename it there, or enter the address of another repository."
        ));
    }
    if is("/visibility") != Some("private") {
        return Err(format!(
            "{me}/{NAME} on GitHub is not private any more, so nothing was changed. Make it private there and press again."
        ));
    }
    Ok(format!("{me}/{NAME}"))
}

/// Where git reaches it. The way that already works for the open project is
/// tried first.
pub(super) fn addresses(repository: &str, origin: Option<&str>) -> [String; 2] {
    let https = format!("https://github.com/{repository}.git");
    let ssh = format!("git@github.com:{repository}.git");
    let over_ssh = origin.is_some_and(|origin| {
        origin.starts_with("ssh://") || (!origin.contains("://") && origin.contains('@'))
    });
    if over_ssh {
        [ssh, https]
    } else {
        [https, ssh]
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use serde_json::json;

    use super::*;

    fn repository(visibility: &str, description: &str) -> Value {
        json!({"name": NAME, "owner": {"login": "Octo"}, "visibility": visibility,
            "description": description})
    }

    /// What GitHub answers in turn, and what it was asked.
    fn github(answers: Vec<Result<Value, Refused>>) -> (Result<String, String>, Vec<String>) {
        let answers = RefCell::new(answers.into_iter());
        let asked = RefCell::new(Vec::new());
        let result = find_or_create(&|args| {
            asked.borrow_mut().push(args.join(" "));
            answers.borrow_mut().next().expect("not asked for more")
        });
        (result, asked.into_inner())
    }

    fn me() -> Result<Value, Refused> {
        Ok(json!({"login": "octo"}))
    }

    #[test]
    fn the_first_computer_creates_it_privately_and_the_next_one_finds_it() {
        let made = repository("private", DESCRIPTION);
        let (found, asked) = github(vec![me(), Err(Refused::NotFound), Ok(made.clone())]);
        assert_eq!(found.unwrap(), "octo/gwt-my-computers");
        assert!(asked[2].starts_with("user/repos --method POST"));
        assert!(asked[2].contains("private=true"), "{}", asked[2]);

        let (found, asked) = github(vec![me(), Ok(made.clone())]);
        assert_eq!(found.unwrap(), "octo/gwt-my-computers");
        assert_eq!(asked, ["user", "repos/octo/gwt-my-computers"]);

        // Two computers at the same moment.
        // All that gh prints on stderr; the reason is in the answer's body.
        let exists = Refused::Other("gh: Repository creation failed. (HTTP 422)".into());
        let (found, _) = github(vec![
            me(),
            Err(Refused::NotFound),
            Err(exists.clone()),
            Ok(made),
        ]);
        assert_eq!(found.unwrap(), "octo/gwt-my-computers");
        let none = Err(Refused::NotFound);
        let (refused, _) = github(vec![me(), none.clone(), Err(exists), none]);
        assert!(refused.unwrap_err().contains("HTTP 422"));
    }

    #[test]
    fn one_that_others_read_or_that_gwt_did_not_make_is_refused() {
        let (public, _) = github(vec![me(), Ok(repository("public", DESCRIPTION))]);
        assert!(public.unwrap_err().contains("not private"));
        let (foreign, asked) = github(vec![me(), Ok(repository("private", "my notes"))]);
        assert!(foreign.unwrap_err().contains("not one that gwt made"));
        assert_eq!(asked.len(), 2, "and none is created beside it");
        // Even right after gwt asked for a private one.
        let made = Ok(repository("public", DESCRIPTION));
        assert!(github(vec![me(), Err(Refused::NotFound), made]).0.is_err());
        let away = Refused::Other("not signed in".into());
        let (refused, asked) = github(vec![me(), Err(away.clone())]);
        assert!(refused.unwrap_err().contains("not signed in"));
        assert_eq!(asked.len(), 2, "nothing is created on a guess");
        assert!(github(vec![Err(away)])
            .0
            .unwrap_err()
            .contains("gh command"));
    }

    #[test]
    fn git_goes_the_way_it_goes_for_the_project() {
        let first = |origin| addresses("octo/x", origin)[0].clone();
        let (https, ssh) = ("https://github.com/octo/x.git", "git@github.com:octo/x.git");
        assert_eq!(first(None), https);
        assert_eq!(first(Some("https://github.com/octo/app.git")), https);
        assert_eq!(first(Some("git@github.com:octo/app.git")), ssh);
        assert_eq!(first(Some("ssh://git@github.com/octo/app.git")), ssh);
    }
}
