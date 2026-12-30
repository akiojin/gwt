//! Project settings > Team: what the people of one repository see of each
//! other through GitHub, and the switches that only the person has.

use std::path::Path;

use gwt_core::{coordination::PERSON_QUESTION_REPLIES, timestamp::UtcTimestamp};
use gwt_github::{Cache, FetchResult, IssueClient, IssueNumber};
use serde::{Deserialize, Serialize};

use super::{
    asking::Unsent,
    questions::{self, PersonView, QuestionView},
    record::{self, Act, Entry},
    team::{self, TeamAction, TeamView},
};
use crate::board_discussions;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Request {
    /// Everything, the others' work as GitHub has it now included.
    Status,
    /// Only what is shared at all, for the mark beside the project's name.
    Sharing,
    ShareProgress {
        enabled: bool,
    },
    /// Stop the questions between PMs in this project, or let them go on.
    StopQuestions {
        stopped: bool,
    },
    /// Stop the questions with one other person, or let the PMs talk.
    StopPerson {
        account: String,
        stopped: bool,
    },
    /// The same for every project of this machine, whatever each one says.
    StopAllQuestions {
        stopped: bool,
    },
    /// Offer stopped work, take the offer back or say no to one.
    Change {
        issue: u64,
        change: TeamAction,
    },
}

impl Request {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Sharing => "sharing",
            Self::ShareProgress { .. } => "share_progress",
            Self::StopQuestions { .. } => "stop_questions",
            Self::StopPerson { .. } => "stop_person",
            Self::StopAllQuestions { .. } => "stop_all_questions",
            Self::Change { .. } => "change",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Reply {
    /// Absent when the project has no GitHub repository.
    pub repository: Option<String>,
    /// `PUBLIC` when everybody can read what is shared.
    pub visibility: Option<String>,
    /// The Board is shared, which questions need.
    pub board_shared: bool,
    pub share_progress: bool,
    /// In this project.
    pub questions_stopped: bool,
    /// In every project of this machine.
    pub all_questions_stopped: bool,
    pub reply_limit: usize,
    pub questions: Vec<QuestionView>,
    pub people: Vec<PersonView>,
    /// Posts that wait for the person's press on their card.
    pub unsent: Vec<Unsent>,
    /// The latest acts of both sides, newest first.
    pub record: Vec<Entry>,
    /// Only in the answers that asked GitHub: [`Request::Status`] and
    /// [`Request::Change`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub team: Option<TeamView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Do what the screen asked and say how things stand. It asks GitHub and reads
/// files, so callers run it off the event loop.
pub fn answer(root: &Path, request: &Request) -> Reply {
    let repository = gwt_core::repo_hash::repository_local_origin(root)
        .and_then(|origin| crate::scheduler_worker::parse_github_remote_url(&origin));
    let client = |(owner, repo): &(String, String)| {
        gwt_github::client::http::HttpIssueClient::from_runtime_environment(owner, repo)
            .map_err(|error| error.to_string())
    };
    answer_with(root, repository, request, client)
}

fn answer_with<C: IssueClient>(
    root: &Path,
    repository: Option<(String, String)>,
    request: &Request,
    client: impl FnOnce(&(String, String)) -> Result<C, String>,
) -> Reply {
    let mut errors = Vec::new();
    let mut done = |saved: Result<(), String>, changed: bool, act| match saved {
        Ok(()) if changed => record::add(root, &Entry::here(act, record::Role::Person)),
        Ok(()) => {}
        Err(error) => errors.push(format!("The setting was not saved: {error}")),
    };
    match request {
        Request::Status | Request::Sharing | Request::Change { .. } => {}
        Request::ShareProgress { enabled } => {
            let act = if *enabled {
                Act::ProgressShown
            } else {
                Act::ProgressHidden
            };
            let changed = shares_progress() != *enabled;
            done(write_share_progress(*enabled), changed, act);
        }
        Request::StopQuestions { stopped } => {
            let act = if *stopped {
                Act::QuestionsStopped
            } else {
                Act::QuestionsResumed
            };
            let changed = questions::project_is_stopped(root) != *stopped;
            let saved = questions::set_stopped(root, *stopped).map_err(|error| error.to_string());
            done(saved, changed, act);
        }
        Request::StopPerson { account, stopped } => {
            match questions::set_person(root, account, !*stopped) {
                Ok(()) => record::add(
                    root,
                    &Entry {
                        with: Some(account.clone()),
                        ..Entry::here(
                            if *stopped {
                                Act::PersonStopped
                            } else {
                                Act::PersonAgreed
                            },
                            record::Role::Person,
                        )
                    },
                ),
                Err(error) => done(Err(error.to_string()), false, Act::PersonStopped),
            }
        }
        Request::StopAllQuestions { stopped } => {
            let act = if *stopped {
                Act::AllQuestionsStopped
            } else {
                Act::AllQuestionsResumed
            };
            let changed = questions::all_are_stopped() != *stopped;
            let saved = questions::set_all_stopped(*stopped).map_err(|error| error.to_string());
            done(saved, changed, act);
        }
    }
    let mut reply = Reply {
        repository: repository
            .as_ref()
            .map(|(owner, repo)| format!("{owner}/{repo}")),
        share_progress: shares_progress(),
        questions_stopped: questions::project_is_stopped(root),
        all_questions_stopped: questions::all_are_stopped(),
        reply_limit: PERSON_QUESTION_REPLIES,
        ..Reply::default()
    };
    if let Some(sharing) = board_discussions::sharing(root) {
        reply.board_shared = true;
        reply.visibility = sharing.visibility;
    }
    if *request == Request::Sharing {
        return reply;
    }
    let mut me = None;
    let asks_github = matches!(request, Request::Status | Request::Change { .. });
    if let (true, Some(repository)) = (asks_github, &repository) {
        match client(repository) {
            Ok(client) => {
                me = questions::person(&client);
                let cache = crate::issue_cache::issue_cache_root_for_repo_path_or_detached(root);
                let cache = Cache::new(cache);
                if let Request::Change { issue, change } = request {
                    if let Err(error) = change_offer(root, &client, &cache, *issue, change) {
                        errors.push(format!("#{issue} did not change: {error}."));
                    }
                }
                match team::read_with_overlaps(root, &cache, &client, UtcTimestamp::now()) {
                    Ok(view) => {
                        record::notice(root, &view);
                        reply.team = Some(view);
                    }
                    Err(error) => errors.push(error),
                }
            }
            Err(error) => errors.push(format!("GitHub cannot be asked: {error}")),
        }
    }
    match questions::read(root, || me) {
        Ok(view) => {
            reply.people = questions::people(root, &view.questions);
            reply.questions = view.questions;
            reply.unsent = view.unsent;
        }
        Err(error) => errors.push(error),
    }
    match record::read(root, &board_discussions::accounts(root)) {
        Ok(entries) => reply.record = entries,
        Err(error) => errors.push(error),
    }
    reply.error = (!errors.is_empty()).then(|| errors.join(" "));
    reply
}

fn change_offer<C: IssueClient>(
    root: &Path,
    client: &C,
    cache: &Cache,
    issue: u64,
    change: &TeamAction,
) -> Result<(), String> {
    let person = record::Role::Person;
    team::act(root, client, issue, change, person, UtcTimestamp::now())?;
    // The list starts from the copies here, which do not hold a new offer yet.
    if let Ok(FetchResult::Updated(now)) = client.fetch(IssueNumber(issue), None) {
        if let Err(error) = cache.write_snapshot(&now) {
            tracing::warn!(%error, issue, "the offer shows up after the next sync");
        }
    }
    Ok(())
}

fn shares_progress() -> bool {
    gwt_config::Settings::load().is_ok_and(|settings| settings.team.share_progress)
}

fn write_share_progress(enabled: bool) -> Result<(), String> {
    let path = gwt_config::Settings::global_config_path().ok_or("the home folder is unknown")?;
    crate::system_settings::write_share_progress(&path, enabled).map_err(|error| error.to_string())
}

#[cfg(test)]
#[path = "panel_tests.rs"]
mod tests;
