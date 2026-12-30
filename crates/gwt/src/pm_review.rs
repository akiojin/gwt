//! Settings > PM: how the Project Manager of each project did, and what
//! another tool found (SPEC pm/pm-evaluation-and-audit FR-004, FR-005, FR-030
//! to FR-034). Only a person's press gets here: none of it is an operation.

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, PoisonError};

use gwt_config::Settings;
use gwt_core::decision_queue as queue;
use gwt_core::pm_audit::{self as record, Audit, Why};
use gwt_core::timestamp::UtcTimestamp;
use serde::{Deserialize, Serialize};

use crate::pm_audit::{self, AuditView, Outcome};
use crate::pm_evaluation::{self, PmEvaluation};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ReviewRequest {
    Status {
        /// The project that is open in the list.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        shown: Option<String>,
    },
    /// Turn the daily check on or off, for every project of this computer.
    Switch {
        enabled: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        shown: Option<String>,
    },
    /// Check this project now.
    Run { shown: String },
    /// Say of an answered question that it need not have been asked.
    Needless {
        shown: String,
        decision: String,
        needless: bool,
    },
}

impl ReviewRequest {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Status { .. } => "status",
            Self::Switch { .. } => "switch",
            Self::Run { .. } => "run",
            Self::Needless { .. } => "needless",
        }
    }

    pub fn shown(&self) -> Option<&str> {
        match self {
            Self::Status { shown } | Self::Switch { shown, .. } => shown.as_deref(),
            Self::Run { shown } | Self::Needless { shown, .. } => Some(shown),
        }
    }
}

/// An open project, as the list of the settings knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub project_key: String,
    pub name: String,
    pub root: PathBuf,
}

/// One line of the list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReviewRow {
    pub project_key: String,
    pub name: String,
    /// A check goes on now.
    pub running: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last: Option<LastCheck>,
    /// Why there is no newer check, or why nothing could be read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waits_because: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LastCheck {
    pub at: UtcTimestamp,
    pub tool: String,
    pub findings: usize,
    /// Findings of every check that the Project Manager has not answered.
    pub unanswered: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AnsweredQuestion {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issue: Option<u64>,
    pub question: String,
    pub answer: String,
    pub answered_at: UtcTimestamp,
    pub needless: bool,
}

/// Everything of the one project that is open in the list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ShownReview {
    pub project_key: String,
    pub evaluation: PmEvaluation,
    /// The questions the user answered in the same days, the latest first.
    pub questions: Vec<AnsweredQuestion>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checks: Option<AuditView>,
}

static RUNNING: LazyLock<Mutex<BTreeSet<PathBuf>>> = LazyLock::new(Default::default);

fn running() -> std::sync::MutexGuard<'static, BTreeSet<PathBuf>> {
    RUNNING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Marks a check a person started, until it is dropped.
pub struct Running(PathBuf);

impl Running {
    /// `None` while one of the same project goes on.
    pub fn start(root: &Path) -> Option<Self> {
        running()
            .insert(root.to_path_buf())
            .then(|| Self(root.to_path_buf()))
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        running().remove(&self.0);
    }
}

/// Check now. The words are for the person when nothing came of it.
pub fn check_now(root: &Path) -> Result<Box<Audit>, String> {
    match pm_audit::run(root, Why::Asked) {
        Ok(Outcome::Audited(audit)) => Ok(audit),
        Ok(Outcome::NothingNew) => Err("There is nothing new to check since the last time.".into()),
        Ok(Outcome::Waits(why)) => Err(why),
        Ok(Outcome::Busy) => {
            Err("Another project is being checked. Try again when it is done.".into())
        }
        Err(error) => Err(error.to_string()),
    }
}

pub fn switch(on: bool) -> Result<(), String> {
    let path = gwt_core::paths::gwt_config_path();
    Settings::update_at_path(&path, |settings| {
        settings.pm_audit = on;
        Ok(())
    })
    .map_err(|error| error.to_string())
}

pub fn mark(root: &Path, decision: &str, needless: bool) -> Result<(), String> {
    queue::mark_needless(root, decision, needless)
        .map(drop)
        .map_err(|error| error.to_string())
}

pub fn rows(places: &[Place]) -> Vec<ReviewRow> {
    let going: BTreeSet<PathBuf> = running().clone();
    places
        .iter()
        .map(|place| {
            let mut row = ReviewRow {
                project_key: place.project_key.clone(),
                name: place.name.clone(),
                running: going.contains(&place.root),
                last: None,
                waits_because: pm_audit::waits_because(&place.root),
            };
            match record::load(&place.root) {
                Ok(audits) => {
                    row.last = audits.audits.last().map(|audit| LastCheck {
                        at: audit.at,
                        tool: audit.tool.clone(),
                        findings: audit.findings.len(),
                        unanswered: record::unanswered(&audits).len(),
                    });
                }
                Err(error) => {
                    row.waits_because = Some(format!("Its checks could not be read: {error}"));
                }
            }
            row
        })
        .collect()
}

/// Reads several stores, so call it off the event loop.
pub fn show(place: &Place) -> ShownReview {
    let now = UtcTimestamp::now();
    ShownReview {
        project_key: place.project_key.clone(),
        evaluation: pm_evaluation::evaluate(&place.root, now),
        questions: questions(&place.root, now).unwrap_or_else(|error| {
            // The numbers beside it say so already.
            tracing::warn!(%error, "the answered questions could not be read");
            Vec::new()
        }),
        checks: pm_audit::view(&place.root, pm_audit::READ_AT_ONCE)
            .map_err(|error| tracing::warn!(%error, "the checks could not be read"))
            .ok(),
    }
}

fn questions(root: &Path, now: UtcTimestamp) -> io::Result<Vec<AnsweredQuestion>> {
    let since = now - time::Duration::days(pm_evaluation::DAYS);
    let items = queue::list(root, None, true).map_err(io::Error::other)?;
    let mut questions: Vec<_> = items
        .into_iter()
        .filter(queue::DecisionItem::can_be_needless)
        .filter_map(|item| {
            let answer = item.answer?;
            (answer.answered_at >= since).then_some(AnsweredQuestion {
                id: item.id,
                issue: item.issue,
                question: item.question,
                answer: answer.text,
                answered_at: answer.answered_at,
                needless: item.needless_at.is_some(),
            })
        })
        .collect();
    questions.sort_by_key(|question| std::cmp::Reverse(question.answered_at));
    Ok(questions)
}
