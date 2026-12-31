//! Durable PM-authored reports, separate from terminal and conversation history.

mod structured;
#[cfg(test)]
mod structured_tests;
pub use structured::*;

use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

use time::Duration;

use crate::timestamp::UtcTimestamp;
use fs2::FileExt;
use serde::{Deserialize, Serialize};

use crate::{GwtError, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PmReportKind {
    Progress,
    Decision,
    Blocker,
    Qa,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PmReport {
    pub id: String,
    pub kind: PmReportKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<String>,
    pub body: String,
    pub created_at: UtcTimestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structured: Option<StructuredReport>,
}

impl From<&crate::user_instruction::UserInstruction> for PmReport {
    fn from(record: &crate::user_instruction::UserInstruction) -> Self {
        Self {
            id: record.id.clone(),
            kind: PmReportKind::Qa,
            question: Some(record.summary.clone()),
            body: record.answer.clone(),
            created_at: record.created_at,
            structured: None,
        }
    }
}

/// Reports share the repository's machine-local project store and never expire.
pub fn reports_path(repo_path: &Path) -> PathBuf {
    crate::paths::gwt_project_dir_for_repo_path(repo_path).join("project-state/pm-reports.jsonl")
}

/// Validate fields shared by legacy Reports and instruction-backed Q&A.
pub fn validate_report_input(kind: PmReportKind, body: &str, question: Option<&str>) -> Result<()> {
    if kind == PmReportKind::Qa && question.is_none_or(|value| value.trim().is_empty()) {
        return Err(GwtError::Config(
            "PM Q&A report question must be nonempty".into(),
        ));
    }
    if question.is_some_and(|value| value.len() > 64 * 1024) {
        return Err(GwtError::Config(
            "PM report question must not exceed 64 KiB".into(),
        ));
    }
    if body.trim().is_empty() {
        return Err(GwtError::Config("PM report body must be nonempty".into()));
    }
    if body.len() > 64 * 1024 {
        return Err(GwtError::Config(
            "PM report body must not exceed 64 KiB".into(),
        ));
    }
    Ok(())
}

/// A successful post has been appended, synced and read back while holding the lock.
pub fn post_report(
    repo_path: &Path,
    kind: PmReportKind,
    body: &str,
    question: Option<&str>,
) -> Result<PmReport> {
    validate_report_input(kind, body, question)?;
    let path = reports_path(repo_path);
    fs::create_dir_all(path.parent().expect("report store has a parent"))?;
    let mut file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&path)?;
    file.lock_exclusive()?;
    crate::torn_tail::settle(&mut file, &path)?;
    // Reject damaged history before appending a success the reader cannot display.
    read_reports(&mut file, &path)?;
    let report = PmReport {
        id: uuid::Uuid::new_v4().to_string(),
        kind,
        question: question.map(str::to_owned),
        body: body.to_owned(),
        created_at: UtcTimestamp::now(),
        structured: None,
    };
    append_report(&mut file, &path, &report, |file, encoded| {
        file.write_all(encoded)
    })?;
    Ok(report)
}

fn append_report(
    file: &mut File,
    path: &Path,
    report: &PmReport,
    append: impl FnOnce(&mut File, &[u8]) -> io::Result<()>,
) -> Result<()> {
    append_record(file, path, report, append)
}

fn append_record<T: Serialize + serde::de::DeserializeOwned + PartialEq>(
    file: &mut File,
    path: &Path,
    report: &T,
    append: impl FnOnce(&mut File, &[u8]) -> io::Result<()>,
) -> Result<()> {
    append_record_with_sync(file, path, report, append, |file, path| {
        file.sync_all()?;
        sync_report_parent(path)
    })
}

fn append_record_with_sync<T: Serialize + serde::de::DeserializeOwned + PartialEq>(
    file: &mut File,
    path: &Path,
    report: &T,
    append: impl FnOnce(&mut File, &[u8]) -> io::Result<()>,
    sync: impl FnOnce(&File, &Path) -> io::Result<()>,
) -> Result<()> {
    let offset = file.seek(SeekFrom::End(0))?;
    let result = (|| -> Result<()> {
        let mut encoded = serde_json::to_vec(report).map_err(invalid_report_data)?;
        encoded.push(b'\n');
        append(file, &encoded)?;
        sync(file, path)?;
        file.seek(SeekFrom::Start(offset))?;
        let mut persisted = String::new();
        file.read_to_string(&mut persisted)?;
        let readback: T = serde_json::from_str(&persisted).map_err(invalid_report_data)?;
        if &readback != report {
            return Err(invalid_report_data(
                "PM report readback did not match the submitted report",
            )
            .into());
        }
        Ok(())
    })();
    if let Err(error) = result {
        // The caller still holds the exclusive lock, so no other writer can
        // append between this transaction and restoring the previous length.
        if let Err(rollback) = file.set_len(offset).and_then(|()| file.sync_all()) {
            return Err(io::Error::other(format!(
                "PM report append failed: {error}; rollback to byte {offset} failed: {rollback}"
            ))
            .into());
        }
        return Err(error);
    }
    Ok(())
}

#[cfg(unix)]
fn sync_report_parent(path: &Path) -> io::Result<()> {
    File::open(path.parent().expect("report store has a parent"))?.sync_all()
}

#[cfg(not(unix))]
fn sync_report_parent(_path: &Path) -> io::Result<()> {
    Ok(())
}

pub fn load_reports(repo_path: &Path) -> Result<Vec<PmReport>> {
    load_reports_with_deadline(repo_path).map(|(reports, _)| reports)
}

/// Return the next peer timeout with the same read that projects its reports.
pub fn load_reports_with_deadline(
    repo_path: &Path,
) -> Result<(Vec<PmReport>, Option<UtcTimestamp>)> {
    project_reports(repo_path, load_report_journal(repo_path)?.reports)
}

/// Read native cards, decisions and revisions from one locked snapshot.
pub fn load_reports_and_journal(repo_path: &Path) -> Result<(Vec<PmReport>, ReportJournal)> {
    let journal = load_report_journal(repo_path)?;
    let (reports, _) = project_reports(repo_path, journal.reports.clone())?;
    Ok((reports, journal))
}

fn project_reports(
    repo_path: &Path,
    mut reports: Vec<PmReport>,
) -> Result<(Vec<PmReport>, Option<UtcTimestamp>)> {
    // Captured Q&A and its instruction share one durable source. Legacy
    // reports remain readable without introducing a second write transaction.
    reports.extend(
        crate::user_instruction::load(repo_path)?
            .iter()
            .map(PmReport::from),
    );
    let deadline = match crate::pm_peer::reports_with_deadline(
        &crate::pm_peer::project_dir(repo_path),
        UtcTimestamp::now(),
    ) {
        Ok((peer, deadline)) => {
            reports.extend(peer);
            deadline
        }
        Err(error) => {
            tracing::warn!(
                error = %crate::error_ledger::sanitize_error_message(&error.to_string()),
                "PM peer store unreadable; peer reports omitted"
            );
            Some(UtcTimestamp::now() + Duration::seconds(5))
        }
    };
    reports.sort_by_key(|report| report.created_at);
    Ok((reports, deadline))
}

fn read_reports(file: &mut File, path: &Path) -> Result<Vec<PmReport>> {
    Ok(structured::read_journal(file, path)?.reports)
}

fn invalid_report_data(message: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::ScopedGwtHome;

    #[test]
    fn temporarily_unreadable_peer_reports_keep_native_reports_and_schedule_retry() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        let native = post_report(&repo, PmReportKind::Progress, "saved report", None).unwrap();
        fs::write(
            crate::paths::gwt_home().join("pm-peer-messages.json"),
            "invalid peer data",
        )
        .unwrap();
        let (reports, retry_at) = load_reports_with_deadline(&repo).unwrap();
        assert_eq!(reports, vec![native]);
        assert!(
            retry_at.is_some(),
            "a transient peer failure must not be cached indefinitely"
        );
    }

    #[test]
    fn peer_roundtrip_projects_reports_and_expired_wait_from_one_source() {
        use crate::pm_peer::{self, PeerKind, PeerProject, PeerSend};
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let a = PeerProject {
            project: "project-a".into(),
            project_dir: crate::paths::gwt_project_dir_for_repo_path(&home.path().join("a")),
        };
        let b = PeerProject {
            project: "project-b".into(),
            project_dir: crate::paths::gwt_project_dir_for_repo_path(&home.path().join("b")),
        };
        let now = UtcTimestamp::parse_rfc3339("2026-10-15T00:00:00Z").unwrap();
        let request = pm_peer::send(
            PeerSend {
                from: a.clone(),
                to: b.clone(),
                kind: PeerKind::Request,
                text: "Please share capacity token=secret-sentinel".into(),
                reply_to: None,
                timeout_seconds: 900,
                unavailable: None,
            },
            now,
        )
        .unwrap();
        let (before_timeout, deadline) =
            pm_peer::reports_with_deadline(&a.project_dir, now).unwrap();
        assert_eq!(deadline, Some(now + Duration::seconds(900)));
        assert!(!before_timeout[0]
            .body
            .contains("Waiting for the peer PM to respond"));
        assert_eq!(
            pm_peer::reports_with_deadline(&a.project_dir, deadline.unwrap())
                .unwrap()
                .1,
            None
        );
        assert_eq!(pm_peer::pending(&b.project_dir).unwrap().len(), 1);
        assert_eq!(
            pm_peer::pending(&b.project_dir).unwrap().len(),
            1,
            "context reads must not acknowledge messages"
        );
        assert!(pm_peer::pending(&a.project_dir).unwrap().is_empty());
        let reports = pm_peer::reports(&a.project_dir, now + Duration::minutes(16)).unwrap();
        assert_eq!(reports.len(), 1);
        assert!(reports[0]
            .body
            .contains("Waiting for the peer PM to respond"));
        assert!(!reports[0].body.contains("secret-sentinel"));
        let foreign = PeerProject {
            project: "foreign".into(),
            project_dir: home.path().join("foreign"),
        };
        let reply = PeerSend {
            from: b.clone(),
            to: a.clone(),
            kind: PeerKind::Reply,
            text: "One slot available".into(),
            reply_to: Some(request.id.clone()),
            timeout_seconds: 900,
            unavailable: None,
        };
        assert!(pm_peer::send(
            PeerSend {
                from: foreign,
                ..reply.clone()
            },
            now
        )
        .is_err());
        let unavailable = pm_peer::send(
            PeerSend {
                unavailable: Some("stopped".into()),
                ..reply.clone()
            },
            now,
        )
        .unwrap();
        assert!(unavailable.unavailable.is_some());
        assert_eq!(
            pm_peer::pending(&b.project_dir).unwrap().len(),
            1,
            "failed reply never acknowledges"
        );
        pm_peer::send(reply.clone(), now).unwrap();
        assert!(pm_peer::pending(&b.project_dir).unwrap().is_empty());
        assert_eq!(pm_peer::pending(&a.project_dir).unwrap().len(), 1);
        assert!(
            pm_peer::send(reply, now).is_err(),
            "one original cannot be settled twice"
        );
        let a_reports = load_reports(&home.path().join("a")).unwrap();
        let b_reports = load_reports(&home.path().join("b")).unwrap();
        assert_eq!(a_reports.len(), 2);
        assert_eq!(b_reports.len(), 3);
        assert_eq!(load_reports(&home.path().join("a")).unwrap(), a_reports);
    }

    #[test]
    fn peer_text_limit_refuses_loss_instead_of_silently_truncating() {
        let text = "x".repeat(1001);
        assert!(
            crate::pm_peer::validate(crate::pm_peer::PeerKind::Request, &text, None, 900).is_err()
        );
    }

    #[test]
    fn peer_redaction_expansion_refuses_message_loss() {
        use crate::pm_peer::{self, PeerKind, PeerProject, PeerSend};
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let message = pm_peer::send(
            PeerSend {
                from: PeerProject {
                    project: "a".into(),
                    project_dir: home.path().join("a"),
                },
                to: PeerProject {
                    project: "b".into(),
                    project_dir: home.path().join("b"),
                },
                kind: PeerKind::Request,
                text: format!("token=x {}TAIL", "a".repeat(987)),
                reply_to: None,
                timeout_seconds: 900,
                unavailable: None,
            },
            UtcTimestamp::now(),
        );
        assert!(
            message.is_err(),
            "redaction expansion must not discard the message tail"
        );
    }

    #[test]
    fn peer_reports_use_owning_store_from_originless_pm_runtime() {
        use crate::pm_peer::{self, PeerKind, PeerProject, PeerSend};
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let root = home.path().join("project");
        let project_dir = crate::paths::gwt_project_dir_for_repo_path(&root);
        let runtime = project_dir.join("pm/runtime");
        fs::create_dir_all(runtime.join("nested")).unwrap();
        fs::create_dir_all(project_dir.join("pm/worktree")).unwrap();
        pm_peer::send(
            PeerSend {
                from: PeerProject {
                    project: "peer".into(),
                    project_dir: home.path().join("other"),
                },
                to: PeerProject {
                    project: root.display().to_string(),
                    project_dir: project_dir.clone(),
                },
                kind: PeerKind::Notice,
                text: "Runtime report sentinel".into(),
                reply_to: None,
                timeout_seconds: 900,
                unavailable: None,
            },
            UtcTimestamp::now(),
        )
        .unwrap();
        for path in [
            &runtime,
            &runtime.join("nested"),
            &project_dir.join("pm/worktree"),
        ] {
            assert!(
                load_reports(path)
                    .unwrap()
                    .iter()
                    .any(|report| report.body.contains("Runtime report sentinel")),
                "{}",
                path.display()
            );
        }
        let canonical = dunce::canonicalize(&runtime).unwrap();
        assert!(load_reports(&canonical)
            .unwrap()
            .iter()
            .any(|report| report.body.contains("Runtime report sentinel")));
    }

    #[test]
    fn reports_survive_reload_in_project_order() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        assert!(load_reports(&repo).unwrap().is_empty());
        let first =
            post_report(&repo, PmReportKind::Progress, "# Progress\n\n- Done", None).unwrap();
        let second = post_report(
            &repo,
            PmReportKind::Decision,
            "Keep the existing terminal",
            None,
        )
        .unwrap();
        assert_ne!(first.id, second.id);
        assert!(reports_path(&repo).starts_with(home.path().join(".gwt/projects")));
        assert!(reports_path(&repo).ends_with("project-state/pm-reports.jsonl"));
        assert_eq!(load_reports(&repo).unwrap(), [first, second]);
        assert_eq!(
            std::fs::read_to_string(reports_path(&repo))
                .unwrap()
                .lines()
                .count(),
            2
        );
    }

    #[test]
    fn qa_reports_preserve_question_with_legacy_records() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        let path = reports_path(&repo);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let legacy = ["progress", "decision", "blocker"]
            .map(|kind| {
                serde_json::json!({
                    "id": kind, "kind": kind, "body": "Existing report",
                    "created_at": "2026-10-13T00:00:00Z"
                })
                .to_string()
            })
            .join("\n");
        fs::write(&path, format!("{legacy}\n")).unwrap();
        let peer_path = crate::paths::gwt_home().join("pm-peer-messages.json");
        fs::write(&peer_path, b"{").unwrap();
        let qa = post_report(
            &repo,
            PmReportKind::Qa,
            "Yes. Verified the checks.",
            Some("Can we ship?"),
        )
        .unwrap();

        let reports = load_reports(&repo).unwrap();
        assert_eq!(reports.len(), 4);
        for report in &reports[..3] {
            assert!(serde_json::to_value(report)
                .unwrap()
                .get("question")
                .is_none());
        }
        assert_eq!(reports[3], qa);
        assert_eq!(fs::read(&peer_path).unwrap(), b"{");
        assert_eq!(
            serde_json::to_value(&reports[3]).unwrap()["question"],
            "Can we ship?"
        );
    }

    #[test]
    fn report_validation_and_storage_failures_are_explicit() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        for question in [None, Some(" \n ")] {
            let error = post_report(&repo, PmReportKind::Qa, "Answer", question).unwrap_err();
            assert!(
                error.to_string().contains("question must be nonempty"),
                "{error}"
            );
        }
        let blank = post_report(&repo, PmReportKind::Progress, " \n ", None).unwrap_err();
        assert!(blank.to_string().contains("nonempty"), "{blank}");
        let oversized =
            post_report(&repo, PmReportKind::Progress, &"x".repeat(65_537), None).unwrap_err();
        assert!(oversized.to_string().contains("64 KiB"), "{oversized}");
        let oversized_question = "あ".repeat(21_846);
        for kind in [PmReportKind::Qa, PmReportKind::Progress] {
            let error = post_report(&repo, kind, "Answer", Some(&oversized_question)).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("question must not exceed 64 KiB"),
                "{error}"
            );
        }
        let path = reports_path(&repo);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(post_report(&repo, PmReportKind::Blocker, "Cannot write", None).is_err());
        assert!(load_reports(&repo).is_err());
        std::fs::remove_dir(&path).unwrap();
        post_report(&repo, PmReportKind::Progress, "Complete record", None).unwrap();
        // The writer was killed in the middle of the next line.
        let mut stopped = std::fs::read_to_string(&path).unwrap();
        stopped.push_str("{\"id\":\"unfinished");
        std::fs::write(&path, &stopped).unwrap();
        let bodies = |repo: &Path| {
            load_reports(repo)
                .unwrap()
                .into_iter()
                .map(|report| report.body)
                .collect::<Vec<_>>()
        };
        assert_eq!(bodies(&repo), ["Complete record"]);
        post_report(&repo, PmReportKind::Blocker, "Goes on", None).unwrap();
        assert_eq!(bodies(&repo), ["Complete record", "Goes on"]);
        assert_eq!(
            std::fs::read_to_string(path.with_file_name(format!(
                "{}.unfinished",
                path.file_name().unwrap().to_str().unwrap()
            )))
            .unwrap(),
            "{\"id\":\"unfinished\n",
            "the unfinished bytes are kept beside the record"
        );
    }

    #[test]
    fn failed_partial_append_preserves_previously_saved_reports() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        let previous =
            post_report(&repo, PmReportKind::Progress, "Previously saved", None).unwrap();
        let path = reports_path(&repo);
        let original = fs::read(&path).unwrap();
        let report = PmReport {
            id: "failed".into(),
            body: "Not committed".into(),
            ..previous.clone()
        };
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        file.lock_exclusive().unwrap();
        let error = append_report(&mut file, &path, &report, |file, encoded| {
            file.write_all(&encoded[..7])?;
            Err(io::Error::other("injected partial write failure"))
        })
        .unwrap_err();
        assert!(
            error.to_string().contains("injected partial write failure"),
            "{error}"
        );
        drop(file);
        assert_eq!(load_reports(&repo).unwrap(), [previous]);
        assert_eq!(fs::read(&path).unwrap(), original);
    }
}
