//! Put a published work branch back at the head its merged pull request had
//! (pm-self-completion-operations FR-018).
//!
//! GitHub's create-a-reference call is the only write: it never moves a branch
//! that exists. It is sent once, and what GitHub has afterwards decides.

use super::*;

pub(super) const OPERATION: &str = "branch.restore_retained";

/// gwt makes work branches under this name. No base or release branch has it.
const WORK_PREFIX: &str = "work/";

/// What GitHub has under the name of the branch.
enum Tip {
    Absent,
    Submitted,
    Other(String),
}

fn elsewhere(branch: &str, sha: &str) -> ApiError {
    refused(format!(
        "{branch} is on GitHub at another commit ({sha}); it was left as it is"
    ))
}

fn refused(reason: String) -> ApiError {
    ApiError::PermissionDenied {
        message: format!("{OPERATION} refused: {reason}"),
    }
}

pub(super) fn accepts(params: &Value) -> bool {
    params["number"].as_u64().is_some_and(|number| number > 0)
        && params.as_object().is_some_and(|fields| {
            fields.iter().all(|(key, value)| match key.as_str() {
                "number" => true,
                "retained_by" => value.as_str().is_some_and(|id| !id.trim().is_empty()),
                _ => false,
            })
        })
}

fn is_work_branch(branch: &str) -> bool {
    branch.strip_prefix(WORK_PREFIX).is_some_and(|name| {
        name.split('/')
            .all(|part| !part.is_empty() && !part.starts_with('.'))
            && !name.contains("..")
            && !name.chars().any(|ch| ch.is_control() || ch.is_whitespace())
    })
}

fn is_commit(sha: &str) -> bool {
    sha.len() == 40 && sha.bytes().all(|byte| byte.is_ascii_hexdigit())
}

impl<T: HttpTransport> HttpIssueClient<T> {
    fn is_this_repository(&self, name: &Value) -> bool {
        name.as_str()
            .is_some_and(|name| name.eq_ignore_ascii_case(&format!("{}/{}", self.owner, self.repo)))
    }

    fn rest_json(&self, path: &str) -> Result<Value, ApiError> {
        serde_json::from_str(&self.rest_get(path)?.body)
            .map_err(|_| pm_settings_error(OPERATION, "the answer of GitHub could not be read"))
    }

    /// Everything that has to hold before the branch may be created, or the
    /// first thing that does not.
    pub(super) fn retained_branch_snapshot(&self, params: &Value) -> Result<Value, ApiError> {
        let number = &params["number"];
        let root = format!("/repos/{}/{}", self.owner, self.repo);
        let pull = self.rest_json(&format!("{root}/pulls/{number}"))?;
        if pull["number"] != *number {
            return Err(refused("GitHub answered with another pull request".into()));
        }
        if pull["merged"] != true {
            return Err(refused(format!("pull request #{number} is not merged")));
        }
        if !self.is_this_repository(&pull["base"]["repo"]["full_name"])
            || !self.is_this_repository(&pull["head"]["repo"]["full_name"])
        {
            return Err(refused(format!(
                "pull request #{number} comes from or goes to another repository"
            )));
        }
        let branch = pull["head"]["ref"].as_str().unwrap_or_default();
        if !is_work_branch(branch) {
            return Err(refused(format!(
                "`{branch}` is not a work branch; only names under {WORK_PREFIX} are restored"
            )));
        }
        if pull["base"]["ref"] == branch {
            return Err(refused(format!(
                "{branch} is what the pull request merges into"
            )));
        }
        let head = pull["head"]["sha"].as_str().unwrap_or_default();
        if !is_commit(head) {
            return Err(refused(format!(
                "GitHub does not show the submitted head of pull request #{number}"
            )));
        }
        // One branch can carry several pull requests, and only the last one
        // has the head that was deleted.
        let listed = self.rest_json(&format!(
            "{root}/pulls?state=all&head={}&sort=created&direction=desc&per_page=100",
            encode_path_segment(&format!("{}:{branch}", self.owner))
        ))?;
        let last = listed
            .as_array()
            .into_iter()
            .flatten()
            .filter(|pull| {
                pull["head"]["ref"] == branch
                    && self.is_this_repository(&pull["head"]["repo"]["full_name"])
            })
            .filter_map(|pull| pull["number"].as_u64())
            .max();
        if last != number.as_u64() {
            return Err(refused(match last {
                Some(last) => format!(
                    "pull request #{last} came from {branch} after #{number}, so #{number} does not have its last head"
                ),
                None => format!("#{number} could not be shown to be the last pull request of {branch}"),
            }));
        }
        let current = match self.tip(branch, head)? {
            Tip::Absent => Value::Null,
            Tip::Submitted => head.into(),
            Tip::Other(sha) => return Err(elsewhere(branch, &sha)),
        };
        Ok(
            json!({"repository":format!("{}/{}", self.owner, self.repo),"number":number,"branch":branch,"head_sha":head,"current_sha":current}),
        )
    }

    fn tip(&self, branch: &str, head: &str) -> Result<Tip, ApiError> {
        let name = branch
            .split('/')
            .map(encode_path_segment)
            .collect::<Vec<_>>()
            .join("/");
        let path = format!("/repos/{}/{}/git/ref/heads/{name}", self.owner, self.repo);
        let value = match self.rest_json(&path) {
            Ok(value) => value,
            // The pull request was just read here, so this is the branch.
            Err(ApiError::Unexpected(error)) if error.starts_with("not found") => {
                return Ok(Tip::Absent)
            }
            Err(error) => return Err(error),
        };
        match value["object"]["sha"].as_str() {
            Some(sha) if value["ref"] == format!("refs/heads/{branch}") && is_commit(sha) => {
                Ok(if sha.eq_ignore_ascii_case(head) {
                    Tip::Submitted
                } else {
                    Tip::Other(sha.into())
                })
            }
            _ => Err(pm_settings_error(
                OPERATION,
                "the branch on GitHub could not be read",
            )),
        }
    }

    /// `before` is the answer of [`Self::retained_branch_snapshot`].
    pub(super) fn restore_retained_branch(&self, before: &Value) -> Result<Value, ApiError> {
        let (Some(branch), Some(head), true) = (
            before["branch"]
                .as_str()
                .filter(|name| is_work_branch(name)),
            before["head_sha"].as_str().filter(|sha| is_commit(sha)),
            self.is_this_repository(&before["repository"]),
        ) else {
            return Err(refused("the checked state is incomplete".into()));
        };
        let done = |created: bool| {
            let mut after = before.clone();
            after["current_sha"] = head.into();
            after["created"] = created.into();
            after
        };
        if before["current_sha"] == head {
            return Ok(done(false));
        }
        let sent = self.rest_post(
            &format!("/repos/{}/{}/git/refs", self.owner, self.repo),
            json!({"ref":format!("refs/heads/{branch}"),"sha":head}),
        );
        match (self.tip(branch, head), sent) {
            (Ok(Tip::Submitted), sent) => Ok(done(sent.is_ok())),
            (Ok(Tip::Other(sha)), _) => Err(elsewhere(branch, &sha)),
            (Ok(Tip::Absent), Err(error)) => Err(error),
            (Ok(Tip::Absent), Ok(_)) => Err(pm_settings_error(
                OPERATION,
                "GitHub accepted the branch and does not show it; send the same call again",
            )),
            (Err(error), _) => Err(pm_settings_error(
                OPERATION,
                &format!("whether {branch} is back could not be read ({error}); send the same call again"),
            )),
        }
    }
}
