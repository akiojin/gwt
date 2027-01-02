//! PM-only reporting obligations. Ordinary Agent producing obligations stay separate.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use fs2::FileExt;
use serde::{Deserialize, Serialize};
use std::io::{Read, Seek, SeekFrom};

use super::HookOutput;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct QaTurn {
    session_id: String,
    turn_id: String,
}

#[derive(Serialize, Deserialize)]
struct TurnReceipt {
    identity: QaTurn,
    requires_qa: bool,
    qa_report_id: Option<String>,
    #[serde(default)]
    prompt_sha256: Option<String>,
    #[serde(default)]
    stop_reminder_sent: bool,
    #[serde(default)]
    unverified_intake_candidate_id: Option<String>,
    /// Issue #7644: the PM recorded this turn's theme decision.
    #[serde(default)]
    theme_recorded: bool,
    #[serde(default)]
    theme_reminder_sent: bool,
    /// What the user wrote before this prompt and the PM has not decided on.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    themes_to_decide: Vec<ThemeToDecide>,
    /// What the user read at the end of this turn, for the record of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    answer: Option<String>,
    /// The PM said what it found in this turn, or that it found nothing.
    #[serde(default)]
    findings_given: bool,
    /// gwt asked a second time whether there is really nothing to change.
    #[serde(default)]
    looked_again: bool,
    /// Issues that fix what the PM found, and the user was not told of.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    to_tell: Vec<u64>,
}

/// A message of the user whose turn went on with another prompt, of gwt or of
/// the user, before the PM recorded its theme decision. It keeps the theme
/// record open and nothing else: an instruction rests on the current turn alone.
#[derive(Clone, Serialize, Deserialize)]
struct ThemeToDecide {
    turn_id: String,
    prompt_sha256: String,
    #[serde(default)]
    recorded: bool,
    #[serde(default)]
    reminder_sent: bool,
    /// Turns that ended while the tool's own conversation did not have it.
    #[serde(default)]
    not_found: u8,
}

/// Words taken back before the tool took them up, or kept by it in another
/// form, never show up. Each look reads the whole conversation.
const MAX_LOOKS: u8 = 3;

/// More than a turn takes up; the oldest give way.
const MAX_THEMES_TO_DECIDE: usize = 20;

impl TurnReceipt {
    /// What stays to decide once `next` replaces this turn. The same words
    /// again, as when a hook is replayed, need one decision.
    fn themes_left_for(self, next: Option<&str>) -> Vec<ThemeToDecide> {
        let mut left = self.themes_to_decide;
        // An answer to a decision is kept by the decision queue.
        let asked = self.requires_qa && self.unverified_intake_candidate_id.is_some();
        if let Some(prompt_sha256) = self.prompt_sha256.filter(|_| asked && !self.theme_recorded) {
            left.push(ThemeToDecide {
                turn_id: self.identity.turn_id,
                prompt_sha256,
                recorded: false,
                reminder_sent: self.theme_reminder_sent,
                not_found: 0,
            });
        }
        left.retain(|theme| Some(theme.prompt_sha256.as_str()) != next);
        let extra = left.len().saturating_sub(MAX_THEMES_TO_DECIDE);
        left.split_off(extra)
    }
}

pub(super) fn project_store(repo: &Path) -> PathBuf {
    repo.ancestors()
        .find_map(|ancestor| {
            crate::pm_registry::pm_worktree_store_dir(ancestor).or_else(|| {
                crate::pm_registry::is_canonical_pm_worktree(ancestor)
                    .then(|| ancestor.parent()?.parent().map(Path::to_path_buf))
                    .flatten()
            })
        })
        .unwrap_or_else(|| gwt_core::paths::gwt_project_dir_for_repo_path(repo))
}

fn receipt_path(repo: &Path, session: &str) -> PathBuf {
    project_store(repo)
        .join("project-state/pm-reporting")
        .join(format!(
            "{}.json",
            crate::pm_registry::pm_delivery_prompt_sha256(session)
        ))
}

fn read_receipt(repo: &Path, session: &str) -> io::Result<Option<TurnReceipt>> {
    match fs::read(receipt_path(repo, session)) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(io::Error::other),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn write_receipt(repo: &Path, receipt: &TurnReceipt) -> io::Result<()> {
    let bytes = serde_json::to_vec(receipt).map_err(io::Error::other)?;
    gwt_github::cache::write_atomic(&receipt_path(repo, &receipt.identity.session_id), &bytes)
}

/// Hook text is an observation, never proof of human authorship. Preserve it
/// before replacing the latest QA receipt, without selecting a native turn.
fn write_unverified_intake_candidate(
    repo: &Path,
    receipt: &TurnReceipt,
    original: &str,
) -> io::Result<()> {
    let project = project_store(repo);
    let project_key = project
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| io::Error::other("PM intake project identity is unavailable"))?;
    let directory = project
        .join("project-state/pm-reporting/intake-candidates")
        .join(crate::pm_registry::pm_delivery_prompt_sha256(
            &receipt.identity.session_id,
        ));
    gwt_config::atomic::create_dir_all_durable(&directory).map_err(io::Error::other)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Protect the raw bytes before the shared writer creates its temp file.
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))?;
    }
    let path = directory.join(format!("{}.json", receipt.identity.turn_id));
    let bytes = serde_json::to_string(&serde_json::json!({
        "schema_version": 1,
        "state": "unverified",
        "project_key": project_key,
        "observation": receipt.identity,
        "original": original,
        "prompt_sha256": receipt.prompt_sha256,
    }))
    .map_err(io::Error::other)?;
    gwt_config::atomic::write_atomic(&path, &bytes).map_err(io::Error::other)?;
    if fs::read(&path)? != bytes.as_bytes() {
        return Err(io::Error::other(
            "PM intake candidate persistence unconfirmed; retain the native input for recovery",
        ));
    }
    Ok(())
}

pub(crate) fn candidate_digest_valid(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub(crate) fn candidate_id_valid(value: &str) -> bool {
    value.split_once('/').is_some_and(|(session, turn)| {
        candidate_digest_valid(session)
            && uuid::Uuid::parse_str(turn).is_ok_and(|id| id.to_string() == turn)
    })
}

/// Inspect fixed directories without following a candidate path outside storage.
fn candidate_directory(project: &Path) -> io::Result<Option<PathBuf>> {
    let mut directory = project.to_path_buf();
    for component in ["project-state", "pm-reporting", "intake-candidates"] {
        directory.push(component);
        match fs::symlink_metadata(&directory) {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => return Err(io::Error::other("invalid PM candidate directory")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        }
    }
    Ok(Some(directory))
}

/// Only the shared atomic writer's unpublished sibling is not a candidate.
fn candidate_temporary_name(name: &str) -> bool {
    name.strip_prefix('.')
        .and_then(|name| name.split_once(".json.tmp."))
        .is_some_and(|(turn, suffix)| {
            uuid::Uuid::parse_str(turn).is_ok_and(|id| id.to_string() == turn)
                && suffix.split_once('.').is_some_and(|(pid, timestamp)| {
                    pid.parse::<u32>().is_ok() && timestamp.parse::<u128>().is_ok()
                })
        })
}

/// The token describes observed immutable IDs, never human provenance or an
/// atomic snapshot. A later cycle must start discovery again for new inputs.
pub(crate) fn candidate_inventory(project: &Path) -> io::Result<(bool, Vec<String>, String)> {
    let directory = candidate_directory(project)?;
    let mut ids = Vec::new();
    if let Some(directory) = &directory {
        for session in fs::read_dir(directory)? {
            let session = session?;
            let session_id = session
                .file_name()
                .into_string()
                .map_err(|_| io::Error::other("invalid PM candidate session name"))?;
            if !candidate_digest_valid(&session_id) || !session.file_type()?.is_dir() {
                return Err(io::Error::other("invalid PM candidate session directory"));
            }
            for entry in fs::read_dir(session.path())? {
                let entry = entry?;
                let name = entry
                    .file_name()
                    .into_string()
                    .map_err(|_| io::Error::other("invalid PM candidate file name"))?;
                if candidate_temporary_name(&name) {
                    continue;
                }
                let id = format!(
                    "{}/{}",
                    session_id,
                    name.strip_suffix(".json").unwrap_or("")
                );
                if !candidate_id_valid(&id) || !entry.file_type()?.is_file() {
                    return Err(io::Error::other("invalid PM candidate file"));
                }
                ids.push(id);
            }
        }
    }
    ids.sort();
    let bytes = serde_json::to_vec(&ids).map_err(io::Error::other)?;
    let digest = gwt_core::pm_authorization::digest(&bytes);
    Ok((directory.is_some(), ids, digest))
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct IntakeCandidate {
    schema_version: u32,
    state: String,
    project_key: String,
    pub(super) observation: IntakeObservation,
    original: String,
    pub(super) prompt_sha256: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct IntakeObservation {
    pub(super) session_id: String,
    turn_id: String,
}

// Match the existing PM native-conversation record budget. This limits the
// serialized record, including JSON escaping, rather than the decoded prompt.
pub(crate) const MAX_CANDIDATE_RECORD_BYTES: u64 = 4 * 1024 * 1024;
// Base64 expands this to at most the existing PM report text budget (64 KiB).
const CANDIDATE_CHUNK_BYTES: u64 = 48 * 1024;

fn open_intake_candidate(project: &Path, id: &str) -> io::Result<fs::File> {
    if !candidate_id_valid(id) {
        return Err(io::Error::other("invalid PM candidate identity"));
    }
    let directory = candidate_directory(project)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "PM candidate not found"))?;
    let (session, turn) = id.split_once('/').expect("validated composite ID");
    let directory = directory.join(session);
    if !fs::symlink_metadata(&directory)?.is_dir() {
        return Err(io::Error::other("invalid PM candidate session directory"));
    }
    let path = directory.join(format!("{turn}.json"));
    if !fs::symlink_metadata(&path)?.is_file() {
        return Err(io::Error::other("invalid PM candidate file"));
    }
    fs::File::open(path)
}

fn read_candidate_record(reader: impl Read) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader
        .take(MAX_CANDIDATE_RECORD_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_CANDIDATE_RECORD_BYTES {
        return Err(io::Error::from(io::ErrorKind::FileTooLarge));
    }
    Ok(bytes)
}

pub(crate) fn read_intake_candidate(project: &Path, id: &str) -> io::Result<serde_json::Value> {
    serde_json::to_value(load_intake_candidate(project, id)?).map_err(io::Error::other)
}

pub(super) fn load_intake_candidate(project: &Path, id: &str) -> io::Result<IntakeCandidate> {
    let file = open_intake_candidate(project, id)?;
    if file.metadata()?.len() > MAX_CANDIDATE_RECORD_BYTES {
        return Err(io::Error::from(io::ErrorKind::FileTooLarge));
    }
    let (session, turn) = id.split_once('/').expect("validated composite ID");
    let candidate: IntakeCandidate =
        serde_json::from_slice(&read_candidate_record(file)?).map_err(io::Error::other)?;
    if candidate.schema_version != 1
        || candidate.state != "unverified"
        || Some(candidate.project_key.as_str())
            != project.file_name().and_then(|name| name.to_str())
        || candidate.observation.turn_id != turn
        || crate::pm_registry::pm_delivery_prompt_sha256(&candidate.observation.session_id)
            != session
        || candidate.prompt_sha256
            != gwt_core::pm_authorization::digest(candidate.original.as_bytes())
    {
        return Err(io::Error::other(
            "PM candidate identity or content does not match",
        ));
    }
    Ok(candidate)
}

/// Every unprocessed input of the project, the latest first.
pub(super) fn intake_candidates_newest_first(project: &Path) -> io::Result<Vec<String>> {
    let mut ids: Vec<_> = candidate_inventory(project)?
        .1
        .into_iter()
        .map(|id| {
            let written = open_intake_candidate(project, &id)
                .and_then(|file| file.metadata()?.modified())
                .ok();
            (written, id)
        })
        .collect();
    ids.sort_by(|left, right| right.cmp(left));
    Ok(ids.into_iter().map(|(_, id)| id).collect())
}

/// Called only after the saved request that stands for it was read back.
pub(super) fn remove_intake_candidate(project: &Path, id: &str) -> io::Result<()> {
    drop(open_intake_candidate(project, id)?);
    let directory = candidate_directory(project)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "PM candidate not found"))?;
    fs::remove_file(directory.join(format!("{id}.json")))
}

/// The input of the turn this session is in, as its receipt names it.
pub(super) fn current_candidate_id(worktree: &Path, session: &str) -> Option<String> {
    let turn = read_receipt(worktree, session)
        .ok()??
        .unverified_intake_candidate_id?;
    Some(format!(
        "{}/{turn}",
        crate::pm_registry::pm_delivery_prompt_sha256(session)
    ))
}

/// Recovery bytes only: no candidate schema/hash validation or snapshot claim.
pub(crate) fn read_intake_candidate_chunk(
    project: &Path,
    id: &str,
    offset: u64,
) -> io::Result<serde_json::Value> {
    use base64::Engine;
    let mut file = open_intake_candidate(project, id)?;
    let observed_total_bytes = file.metadata()?.len();
    if offset > observed_total_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "candidate offset exceeds observed file length; restart at offset 0",
        ));
    }
    file.seek(SeekFrom::Start(offset))?;
    let mut bytes = Vec::new();
    file.take(CANDIDATE_CHUNK_BYTES + 1)
        .read_to_end(&mut bytes)?;
    let more = bytes.len() as u64 > CANDIDATE_CHUNK_BYTES;
    bytes.truncate(CANDIDATE_CHUNK_BYTES as usize);
    Ok(serde_json::json!({
        "schema_version": 1, "ok": true, "state": "unverified_raw", "id": id,
        "offset": offset, "observed_total_bytes": observed_total_bytes,
        "next_offset": more.then_some(offset + bytes.len() as u64),
        "bytes_base64": base64::engine::general_purpose::STANDARD.encode(&bytes),
    }))
}

fn with_receipt_lock<T>(
    repo: &Path,
    session: &str,
    action: impl FnOnce() -> io::Result<T>,
) -> io::Result<T> {
    let path = receipt_path(repo, session).with_extension("lock");
    fs::create_dir_all(path.parent().expect("receipt has a parent"))?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(path)?;
    // A busy sidecar must not turn a foreground prompt into an unbounded wait.
    lock.try_lock_exclusive()?;
    action()
}

pub(super) fn registered_pm_session(worktree: &Path, session: Option<&str>) -> Option<String> {
    if !super::is_resident_pm_worktree(worktree) {
        return None;
    }
    let session = session?.trim();
    (!session.is_empty()
        && crate::pm_registry::session_is_registered_pm(
            &project_store(worktree).join("project-state/agents.json"),
            session,
        ))
    .then(|| session.to_owned())
}

// The preceding receipt fsync may have spent the entire prompt budget.
// Only time spent reading the ledger should degrade its summary.
pub(super) const REQUEST_TASK_READ_BUDGET: gwt_core::deadline_budget::DeadlineBudget =
    gwt_core::deadline_budget::DeadlineBudget::new(
        "PM_REQUEST_TASK_READ",
        std::time::Duration::from_millis(200),
    );

/// Only project aggregate counts enter the hook. The PM must read fresh
/// details through the authorized adapter before deciding on a tracking change.
///
/// `current` is the input of the prompt that is being submitted: the tool has
/// not recorded it yet, so it is not left behind.
pub(crate) fn request_task_context(worktree: &Path, current: Option<String>) -> Option<String> {
    use gwt_core::operation_deadline::now;

    let session = gwt_core::env::var(gwt_agent::GWT_SESSION_ID_ENV).ok()?;
    if !super::is_resident_pm_session(worktree, Some(&session)) {
        return None;
    }
    // Full receipt replay can outlive the prompt. Bound startup too, and
    // never send a late result into another turn.
    let deadline = now() + REQUEST_TASK_READ_BUDGET.resolve();
    let summary = (|| {
        if now() >= deadline {
            return None;
        }
        let store = gwt_core::pm_request_tasks::TaskStore::for_repo(worktree);
        let project = project_store(worktree);
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        std::thread::Builder::new()
            .spawn(move || {
                let unprocessed = unprocessed_input_note(&project, current.as_deref());
                let _ = tx.send(format!("{}{unprocessed}", request_task_summary(store)));
            })
            .ok()?;
        rx.recv_timeout(deadline.saturating_duration_since(now()))
            .ok()
    })()
    .unwrap_or_else(|| {
        "Request tasks degraded (deadline). Keep unresolved and retry the read.".into()
    });
    super::is_resident_pm_session(worktree, Some(&session)).then(|| {
        format!(
            "{summary} {}",
            crate::pm_registry::PM_REQUEST_TASK_WAKE_CLAUSE
        )
    })
}

/// Inputs that wait outside the request store. An unreadable place is said to
/// be unknown, never none.
fn unprocessed_input_note(project: &Path, current: Option<&str>) -> String {
    match candidate_inventory(project) {
        Ok((_, ids, _)) => {
            match ids.iter().filter(|id| Some(id.as_str()) != current).count() {
                0 => String::new(),
                count => format!(" Unprocessed inputs: {count}. gwt could not save them as pending requests yet; read them with selector `candidates` and answer what is still open."),
            }
        }
        Err(_) => " Unprocessed inputs: unknown (unreadable). Do not assume there are none.".into(),
    }
}

fn request_task_summary(store: gwt_core::pm_request_tasks::TaskStore) -> String {
    use gwt_core::pm_request_tasks::TaskStatus;

    match store.read() {
        Ok(Some(state)) => {
            let unfinished = state
                .tasks
                .values()
                .filter(|task| {
                    !matches!(task.status, TaskStatus::Completed | TaskStatus::Cancelled)
                })
                .count();
            let review = state
                .tasks
                .values()
                .filter(|task| task.review_required && task.status != TaskStatus::Cancelled)
                .count();
            format!("Request tasks: revision {}, unfinished {unfinished}, review required {review}, pending intake {}. Reconcile original goals with fresh owner progress, wait reasons and next actions. Temporary recovery is not completion.", state.revision, state.pending.len())
        }
        Ok(None) => {
            "Request tasks degraded (absent). Keep unresolved and recover the store.".into()
        }
        Err(_) => {
            "Request tasks degraded (unreadable). Keep unresolved and recover the store.".into()
        }
    }
}

/// Every observed PM prompt gets a new local turn identity; native/client turn
/// hints never authorize completion of a different turn.
pub(crate) fn handle_user_prompt_submit(worktree: &Path, input: &str) -> io::Result<()> {
    let ambient = crate::cli::pm::ambient_session_id();
    let Some(session_id) = registered_pm_session(worktree, ambient.as_deref()) else {
        return Ok(());
    };
    let prompt = serde_json::from_str::<serde_json::Value>(input)
        .ok()
        .and_then(|value| {
            value
                .get("prompt")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        });
    let requires_qa = prompt.as_deref().is_some_and(|text| {
        !text.trim().is_empty() && !crate::pm_conversation::internal_prompt(text)
    })
    // The overall PM has no Issues to keep these in; its conversation is
    // recorded as a whole (#8152).
        && !crate::overall_pm::is_home_worktree(worktree);
    // An answer is the person's own words, so instructions may rest on it. The
    // decision queue already keeps it: it is no new request to take in, and
    // there is nothing to remind the PM to record.
    let recorded_answer = requires_qa
        && prompt.as_deref().is_some_and(|text| {
            let text = crate::pm_registry::split_provider_paste_envelope(text)
                .filter(|(_, rest)| rest.trim().is_empty())
                .map_or(text, |(pasted, _)| pasted);
            gwt_core::decision_queue::is_answer_to_the_pm(&project_store(worktree), text)
                .unwrap_or(false)
        });
    let prompt_sha256 = prompt
        .as_deref()
        .filter(|_| requires_qa)
        .map(|text| gwt_core::pm_authorization::digest(text.as_bytes()));
    with_receipt_lock(worktree, &session_id, || {
        let identity = QaTurn {
            session_id: session_id.clone(),
            turn_id: uuid::Uuid::new_v4().to_string(),
        };
        // An unreadable receipt names nothing to go on with.
        let themes_to_decide = read_receipt(worktree, &session_id)
            .ok()
            .flatten()
            .map(|before| before.themes_left_for(prompt_sha256.as_deref()))
            .unwrap_or_default();
        let receipt = TurnReceipt {
            unverified_intake_candidate_id: (requires_qa && !recorded_answer)
                .then(|| identity.turn_id.clone()),
            identity,
            requires_qa,
            qa_report_id: None,
            stop_reminder_sent: recorded_answer,
            theme_recorded: false,
            theme_reminder_sent: recorded_answer,
            prompt_sha256,
            themes_to_decide,
            answer: None,
            findings_given: false,
            looked_again: false,
            to_tell: Vec::new(),
        };
        if let Some(original) = prompt
            .as_deref()
            .filter(|_| requires_qa && !recorded_answer)
        {
            write_unverified_intake_candidate(worktree, &receipt, original)?;
        }
        write_receipt(worktree, &receipt)
    })?;
    // The prompt counts without this: what fails here costs a reminder.
    if let Err(error) = super::pm_answer_due::prompt_came(
        worktree,
        &session_id,
        prompt.as_deref(),
        gwt_core::timestamp::UtcTimestamp::now(),
    ) {
        tracing::warn!(%error, "when the user wrote to the PM was not kept");
    }
    Ok(())
}

/// Capture before posting. A later prompt cannot be settled by a post that
/// started during an older turn.
pub(crate) fn capture_qa_turn(repo: &Path) -> io::Result<Option<QaTurn>> {
    let Some(session_id) = crate::cli::pm::ambient_session_id() else {
        return Ok(None);
    };
    with_receipt_lock(repo, &session_id, || {
        let path = receipt_path(repo, &session_id);
        let receipt: TurnReceipt = match fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(receipt) => receipt,
                Err(_) => {
                    // Preserve the exact damaged bytes before replacing the
                    // receipt. A failed report must leave the fresh obligation.
                    let quarantine =
                        path.with_extension(format!("corrupt-{}", uuid::Uuid::new_v4()));
                    gwt_github::cache::write_atomic(&quarantine, &bytes)?;
                    let receipt = TurnReceipt {
                        identity: QaTurn {
                            session_id: session_id.clone(),
                            turn_id: uuid::Uuid::new_v4().to_string(),
                        },
                        requires_qa: true,
                        qa_report_id: None,
                        prompt_sha256: None,
                        stop_reminder_sent: false,
                        unverified_intake_candidate_id: None,
                        theme_recorded: false,
                        theme_reminder_sent: false,
                        themes_to_decide: Vec::new(),
                        answer: None,
                        findings_given: false,
                        looked_again: false,
                        to_tell: Vec::new(),
                    };
                    write_receipt(repo, &receipt)?;
                    receipt
                }
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        Ok(Some(receipt)
            .filter(|receipt| receipt.identity.session_id == session_id && receipt.requires_qa)
            .map(|receipt| receipt.identity))
    })
}

/// Whether a person's own words started the turn the calling PM is in.
pub(crate) fn owner_started_this_turn(repo: &Path) -> bool {
    capture_qa_turn(repo).is_ok_and(|turn| turn.is_some())
        || crate::cli::pm::ambient_session_id().is_some_and(|session| {
            crate::overall_pm::conversation::overall_turn_is_from_owner(&session)
                && crate::overall_pm::is_home_worktree(repo)
        })
}

/// A PM-authored instruction is authority only when its original matches the
/// current human turn captured by the managed prompt boundary.
pub(crate) fn instruction_prompt_identity(
    repo: &Path,
    turn: &QaTurn,
    original: &str,
) -> io::Result<(String, String)> {
    let receipt = read_receipt(repo, &turn.session_id)?
        .filter(|receipt| receipt.identity == *turn && receipt.requires_qa
            && receipt.prompt_sha256.as_deref() == Some(gwt_core::pm_authorization::digest(original.as_bytes()).as_str()))
        .ok_or_else(|| io::Error::new(io::ErrorKind::PermissionDenied,
            "permission_stage=instruction: instruction.original must exactly match the current recorded human prompt; omit instruction_id to run the operation under audited autonomous PM authority"))?;
    native_prompt_identity(&receipt)
}

/// Stop must not demand a report that instruction capture cannot authorize.
fn native_prompt_identity(receipt: &TurnReceipt) -> io::Result<(String, String)> {
    let conversation = native_conversation(&receipt.identity.session_id)?;
    let message = conversation.messages.iter().rev()
        .find(|message| message.role == crate::pm_conversation::PmConversationRole::User)
        .filter(|message| !crate::pm_conversation::internal_prompt(&message.text)
            && receipt.prompt_sha256.as_deref() == Some(gwt_core::pm_authorization::digest(message.text.as_bytes()).as_str()))
        .ok_or_else(|| io::Error::new(io::ErrorKind::PermissionDenied,
            "permission_stage=instruction: the latest native human message must match instruction.original; omit instruction_id to run the operation under audited autonomous PM authority"))?;
    // Native message identity stays stable even if a hook is replayed.
    Ok((receipt.identity.session_id.clone(), message.id.clone()))
}

/// Hook stdin is callable by agents. It is an obligation boundary, not a
/// human-authorship proof. Read the registered Session's native source too.
fn native_conversation(
    session_id: &str,
) -> io::Result<crate::pm_conversation::PmConversationSnapshot> {
    gwt_agent::validate_session_id_path_component(session_id).map_err(io::Error::other)?;
    let session = gwt_agent::Session::load_and_migrate(
        &gwt_core::paths::gwt_sessions_dir().join(format!("{session_id}.toml")),
    )
    .map_err(io::Error::other)?;
    Ok(crate::pm_conversation::read_for_session(&session))
}

/// The newest message a person wrote with exactly these words.
fn native_message<'a>(
    conversation: &'a crate::pm_conversation::PmConversationSnapshot,
    prompt_sha256: &str,
) -> Option<&'a crate::pm_conversation::PmConversationMessage> {
    conversation.messages.iter().rev().find(|message| {
        message.role == crate::pm_conversation::PmConversationRole::User
            && gwt_core::pm_authorization::digest(message.text.as_bytes()) == prompt_sha256
            && !crate::pm_conversation::internal_prompt(&message.text)
    })
}

/// The message a theme decision is about: the user's words of this turn, or
/// words before them that the PM has not decided on. `None` when no words of
/// the user wait for a decision.
pub(crate) fn theme_message(
    repo: &Path,
    original: &str,
) -> io::Result<Option<(QaTurn, String, String)>> {
    let current = capture_qa_turn(repo)?;
    if let Some(turn) = &current {
        if let Ok((session_id, message_id)) = instruction_prompt_identity(repo, turn, original) {
            return Ok(Some((turn.clone(), session_id, message_id)));
        }
    }
    let Some(session_id) = crate::cli::pm::ambient_session_id() else {
        return Ok(None);
    };
    let waiting = with_receipt_lock(repo, &session_id, || read_receipt(repo, &session_id))?
        .filter(|receipt| receipt.identity.session_id == session_id)
        .map(|receipt| receipt.themes_to_decide)
        .unwrap_or_default();
    if current.is_none() && waiting.is_empty() {
        return Ok(None);
    }
    let digest = gwt_core::pm_authorization::digest(original.as_bytes());
    let unknown = || {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the message is no message of the user that waits for a theme decision",
        )
    };
    let theme = waiting
        .into_iter()
        .rfind(|theme| theme.prompt_sha256 == digest)
        .ok_or_else(unknown)?;
    let conversation = native_conversation(&session_id)?;
    let message = native_message(&conversation, &digest).ok_or_else(unknown)?;
    let turn = QaTurn {
        session_id: session_id.clone(),
        turn_id: theme.turn_id,
    };
    Ok(Some((turn, session_id, message.id.clone())))
}

/// Called only after the joined report/instruction persistence path succeeds.
pub(crate) fn acknowledge_qa(repo: &Path, turn: &QaTurn, report_id: &str) -> io::Result<()> {
    if crate::cli::pm::ambient_session_id().as_deref() != Some(turn.session_id.as_str())
        || report_id.trim().is_empty()
    {
        return Ok(());
    }
    with_receipt_lock(repo, &turn.session_id, || {
        let Some(mut receipt) = read_receipt(repo, &turn.session_id)? else {
            return Ok(());
        };
        if receipt.identity == *turn && receipt.requires_qa {
            receipt.qa_report_id = Some(report_id.to_owned());
            write_receipt(repo, &receipt)?;
        }
        Ok(())
    })
}

/// Save what the user wrote as pending requests now, not at the next prompt.
pub(crate) fn settle_requests(repo: &Path) {
    let worktree = if super::is_resident_pm_worktree(repo) {
        repo.to_path_buf()
    } else {
        crate::pm_registry::pm_worktree_path_for_repo_path(repo)
    };
    super::pm_request_intake::settle(
        super::envelope::IntentBoundaryEvent::Stop,
        &worktree,
        crate::cli::pm::ambient_session_id().as_deref(),
    );
}

/// A message of the user that the PM has something to record about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TurnMessage {
    pub original: String,
    pub needs_theme: bool,
    pub needs_report: bool,
}

impl TurnMessage {
    /// Enough to tell which one is meant.
    pub(crate) fn beginning(&self) -> String {
        beginning_of(&self.original)
    }
}

/// What the PM records about its turn.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct TurnToRecord {
    /// Oldest first.
    pub messages: Vec<TurnMessage>,
    /// What the user read at the end of the turn.
    pub answer: Option<String>,
    /// The PM said already what it found in this turn.
    pub findings_given: bool,
}

/// The messages of the user in the turn of the calling PM, in their own words.
/// One that the tool's conversation does not hold is left out: nothing can be
/// recorded about it yet.
pub(crate) fn turn_to_record(repo: &Path) -> io::Result<TurnToRecord> {
    // A damaged receipt is replaced here, as for every other record.
    capture_qa_turn(repo)?;
    let Some(session_id) = crate::cli::pm::ambient_session_id() else {
        return Ok(TurnToRecord::default());
    };
    let Some(receipt) = with_receipt_lock(repo, &session_id, || read_receipt(repo, &session_id))?
        .filter(|receipt| receipt.identity.session_id == session_id)
    else {
        return Ok(TurnToRecord::default());
    };
    // An answer to a decision is kept by the decision queue.
    let asked = receipt.requires_qa && receipt.unverified_intake_candidate_id.is_some();
    let mut wrote: Vec<_> = receipt
        .themes_to_decide
        .iter()
        .map(|theme| (theme.prompt_sha256.as_str(), !theme.recorded, false))
        .collect();
    if let Some(prompt_sha256) = receipt.prompt_sha256.as_deref().filter(|_| asked) {
        wrote.push((
            prompt_sha256,
            !receipt.theme_recorded,
            receipt.qa_report_id.is_none(),
        ));
    } else if let Some(newest) = wrote.last_mut() {
        // A notice of gwt came behind it. Its answer is saved all the same.
        newest.2 = newest.1;
    }
    if wrote.is_empty() {
        return Ok(TurnToRecord::default());
    }
    let conversation = native_conversation(&session_id)?;
    let messages = wrote
        .into_iter()
        .filter_map(|(prompt_sha256, needs_theme, needs_report)| {
            let message = native_message(&conversation, prompt_sha256)?;
            Some(TurnMessage {
                original: message.text.clone(),
                needs_theme,
                needs_report,
            })
        })
        .collect();
    Ok(TurnToRecord {
        messages,
        answer: receipt.answer,
        findings_given: receipt.findings_given,
    })
}

/// Keep the decision on a message locally. Its theme got the words already.
pub(crate) fn record_theme_of(
    repo: &Path,
    original: &str,
    decision: &crate::themes::ThemeDecision,
    number: Option<u64>,
) -> io::Result<ThemeDecisionRecord> {
    let (turn, session_id, message_id) = theme_message(repo, original)?
        .ok_or_else(|| io::Error::other("the message waits for no theme decision"))?;
    let source = crate::themes::ThemeSource {
        session_id,
        message_id,
        recorded_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
    };
    record_theme_decision(repo, &turn, decision, number, &source)
}

/// The words that end the turn are the answer, and the first ones are the ones
/// the user waited for.
pub(super) fn note_answer(worktree: &Path, session: Option<&str>, stop: &str) {
    let Some(words) = super::pm_answer_due::words_for_the_user(stop) else {
        return;
    };
    let Some(session) = registered_pm_session(worktree, session) else {
        return;
    };
    let result = with_receipt_lock(worktree, &session, || {
        let Some(mut receipt) = read_receipt(worktree, &session)? else {
            return Ok(());
        };
        let waits = receipt.requires_qa || !receipt.themes_to_decide.is_empty();
        if receipt.identity.session_id != session || !waits || receipt.answer.is_some() {
            return Ok(());
        }
        receipt.answer = Some(words);
        write_receipt(worktree, &receipt)
    });
    if let Err(error) = result {
        tracing::warn!(%error, "the PM's answer was not kept for its record");
    }
}

/// Change the receipt of the turn the calling PM is in. What is lost here
/// costs a reminder.
fn change_receipt(
    repo: &Path,
    session: Option<String>,
    change: impl FnOnce(&mut TurnReceipt) -> bool,
) -> bool {
    let Some(session) = session else {
        return false;
    };
    with_receipt_lock(repo, &session, || {
        let Some(mut receipt) = read_receipt(repo, &session)? else {
            return Ok(false);
        };
        let changed = receipt.identity.session_id == session && change(&mut receipt);
        if changed {
            write_receipt(repo, &receipt)?;
        }
        Ok(changed)
    })
    .unwrap_or_else(|error| {
        tracing::warn!(%error, "what the PM owes for its findings was not kept");
        false
    })
}

/// Whether gwt may ask for findings a second time. It does so once per turn.
pub(crate) fn looks_again(repo: &Path) -> bool {
    change_receipt(repo, crate::cli::pm::ambient_session_id(), |receipt| {
        !std::mem::replace(&mut receipt.looked_again, true)
    })
}

/// The PM said what it found. `untold` are the Issues that fix it and that its
/// answer did not name.
pub(crate) fn findings_were_given(repo: &Path, untold: &[u64]) {
    change_receipt(repo, crate::cli::pm::ambient_session_id(), |receipt| {
        receipt.findings_given = true;
        receipt.to_tell = untold.to_vec();
        true
    });
}

pub(crate) fn tell_of(issues: &[u64]) -> String {
    let issues: Vec<_> = issues.iter().map(|issue| format!("#{issue}")).collect();
    format!(
        "The user does not know yet that this gets fixed. End this turn with one or two sentences \
         for them, in their language: what you change, with {}.",
        issues.join(", ")
    )
}

/// The PM found something to fix and the user still has to hear of it, or it
/// told them of a flaw and of nothing that fixes it (pm-agent FR-231).
fn findings_to_finish(worktree: &Path, session: Option<&str>, stop: &str) -> Option<String> {
    use crate::cli::pm::findings::{names, sounding_like_one};
    let words = super::pm_answer_due::words_for_the_user(stop).unwrap_or_default();
    let mut reason = None;
    change_receipt(
        worktree,
        registered_pm_session(worktree, session),
        |receipt| {
            if !receipt.to_tell.is_empty() {
                let untold: Vec<_> = std::mem::take(&mut receipt.to_tell)
                    .into_iter()
                    .filter(|issue| !names(&words, *issue))
                    .collect();
                reason = (!untold.is_empty()).then(|| tell_of(&untold));
                return true;
            }
            // In a turn of the user the first words are the ones they waited for.
            let told = receipt.answer.as_deref().unwrap_or(&words);
            let names_work = [told, &words].into_iter().any(|words| {
                (words.split('#').skip(1))
                    .any(|rest| rest.starts_with(|first: char| first.is_ascii_digit()))
            });
            if receipt.findings_given
                || receipt.looked_again
                || names_work
                || crate::overall_pm::is_home_worktree(worktree)
            {
                return false;
            }
            let sentences = sounding_like_one(told);
            if sentences.is_empty() {
                return false;
            }
            receipt.looked_again = true;
            reason = Some(format!(
                "You told the user of something wrong and of nothing that fixes it:\n- {}\n\
                 A report alone helps nobody. Decide the repair now: find its open Issue or \
                 register one, and queue it. Ask the user only what your core rules leave to them. \
                 Then end the turn with what you change and the number of the Issue. If nothing \
                 has to change, end with `[gwt] Reports only`. This is asked once per turn.",
                sentences.join("\n- ")
            ));
            true
        },
    );
    reason
}

/// One text for everything the PM still owes to the user's messages of this
/// turn (pm-agent FR-227). It comes once, after the answer.
pub(crate) fn handle_record_stop(worktree: &Path, session: Option<&str>, stop: &str) -> HookOutput {
    let report = handle_stop(worktree, session);
    let theme = handle_theme_stop(worktree, session);
    let mut open = Vec::new();
    for held in [report, theme] {
        if let HookOutput::StopBlock { reason } = held {
            open.push(reason);
        }
    }
    if open.is_empty() {
        return findings_to_finish(worktree, session, stop)
            .map_or(HookOutput::Silent, HookOutput::stop_block);
    }
    let answer = registered_pm_session(worktree, session)
        .and_then(|session| read_receipt(worktree, &session).ok().flatten())
        .and_then(|receipt| receipt.answer);
    let first = if answer.is_some() {
        "The user has your answer. Do not write it again."
    } else {
        "The user has no answer yet: this turn ended without words for them. Give `pm.turn.record` \
         the answer as `answer`, and end the turn with it."
    };
    let at_hand = super::pm_at_hand::themes_and_requests(worktree)
        .map(|at_hand| format!("\n\n{at_hand}"))
        .unwrap_or_default();
    HookOutput::stop_block(format!(
        "{first} {open}\n\n\
         First read your answer and their message once more: what is wrong, hard to tell, or better \
         another way? Nobody else turns that into work. Register the repair of each and queue it. \
         Finish also what you only started for them: an Issue, its place in the queue, a search. \
         More than a few calls of that go to one background sub-agent. Then record the turn with \
         ONE gwtd call; gwt adds the user's words, your answer and the saved request by itself:\n\
         {{\"schema_version\":1,\"operation\":\"pm.turn.record\",\"params\":{{\"kind\":\"one_off\",\
         \"actions\":[\"what you did\"],\"issue_numbers\":[123],\
         \"findings\":[{{\"what\":\"the rows look all the same\",\"issue\":123}}],\
         \"theme\":{{\"decision\":\"update\",\"number\":45,\"note\":\"what was asked\"}},\
         \"request\":{{\"title\":\"…\",\"purpose\":\"…\",\"completion_conditions\":[\"…\"],\"issue_numbers\":[123]}}}}}}\n\
         - {findings}.\n\
         - `kind`: `standing`, `one_off` or `question`.\n\
         - `theme`: `create` (`title`, `summary`, `done_when`) for a new request or decision, \
         `update` (`number`, `note`) when a theme covers it, `declined` (`reason`) when the user \
         said not to make it one, `none` (`reason`) when nothing was asked or decided.\n\
         - `request`: work to follow, or {{\"non_task\":\"why there is none\"}}. Leave it out with \
         the theme decision `none`.\n\
         - `status`: the fields of `pm.status.set`, when the status card changed.\n\
         One decision covers all their messages of this turn. When they are about different \
         things, pass `messages`, one such decision for each, oldest first.{at_hand}\n\n\
         End with what you change and its Issue number where your answer did not say it, with the \
         one thing they need to know that is new, or with `[gwt] Reports only`. \
         This reminder is issued once per turn.",
        open = open.join(" "),
        findings = crate::cli::pm::findings::HOW,
    ))
}

/// Whether the Q&A report is missing, said once per turn.
fn handle_stop(worktree: &Path, session: Option<&str>) -> HookOutput {
    let Some(session) = registered_pm_session(worktree, session) else {
        return HookOutput::Silent;
    };
    let result = with_receipt_lock(worktree, &session, || {
        let Some(mut receipt) = read_receipt(worktree, &session)? else {
            return Ok(HookOutput::Silent);
        };
        if receipt.identity.session_id != session
            || !receipt.requires_qa
            || receipt.qa_report_id.is_some()
            || receipt.stop_reminder_sent
            || native_prompt_identity(&receipt).is_err()
        {
            return Ok(HookOutput::Silent);
        }
        // One reminder per recorded turn, including providers without a
        // stop_hook_active flag. This is not a successful report or authority.
        receipt.stop_reminder_sent = true;
        write_receipt(worktree, &receipt)?;
        Ok(HookOutput::stop_block("This human PM turn has no successful Q&A report."))
    });
    result.unwrap_or_else(|error| {
        tracing::warn!(%error, "PM reporting Stop reminder failed open");
        HookOutput::Silent
    })
}

/// One theme decision of the PM, kept machine-local next to the turn
/// receipts (Issue #7644). A declined theme is kept here, so "not a theme"
/// stays an explicit, readable decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ThemeDecisionRecord {
    pub decision: String,
    pub number: Option<u64>,
    pub reason: Option<String>,
    pub source: crate::themes::ThemeSource,
}

pub(crate) fn theme_decisions_path(repo: &Path) -> PathBuf {
    project_store(repo).join("project-state/pm-theme-decisions.jsonl")
}

/// Read the recent locally recorded theme sources without using a public
/// Issue or comment as proof of which private conversation created it.
pub(crate) fn local_theme_sources(
    repo: &Path,
    numbers: &std::collections::BTreeSet<u64>,
) -> io::Result<std::collections::BTreeMap<u64, crate::themes::ThemeSource>> {
    use std::io::{BufRead, Read, Seek, SeekFrom};

    const MAX_RECENT_BYTES: u64 = 1024 * 1024;
    let mut file = match fs::File::open(theme_decisions_path(repo)) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Default::default()),
        Err(error) => return Err(error),
    };
    let start = file.metadata()?.len().saturating_sub(MAX_RECENT_BYTES);
    file.seek(SeekFrom::Start(start))?;
    let mut reader = io::BufReader::new(file.take(MAX_RECENT_BYTES));
    if start > 0 {
        // The tail can start in the middle of a record.
        reader.read_until(b'\n', &mut Vec::new())?;
    }
    let mut sources = std::collections::BTreeMap::new();
    let mut line = Vec::new();
    while reader.read_until(b'\n', &mut line)? > 0 {
        if !line.ends_with(b"\n") {
            break; // An append can still be in progress.
        }
        let record: ThemeDecisionRecord = serde_json::from_slice(&line).map_err(io::Error::other)?;
        line.clear();
        if record.decision == "create" {
            if let Some(number) = record.number.filter(|number| numbers.contains(number)) {
                sources.insert(number, record.source);
            }
        }
    }
    Ok(sources)
}

/// Keep the decision and settle the turn's theme obligation. Called after the
/// GitHub side of the decision succeeded.
pub(crate) fn record_theme_decision(
    repo: &Path,
    turn: &QaTurn,
    decision: &crate::themes::ThemeDecision,
    number: Option<u64>,
    source: &crate::themes::ThemeSource,
) -> io::Result<ThemeDecisionRecord> {
    use crate::themes::ThemeDecision;
    let (kind, reason) = match decision {
        ThemeDecision::Create { .. } => ("create", None),
        ThemeDecision::Update { .. } => ("update", None),
        ThemeDecision::None { reason } => ("none", Some(reason.clone())),
        ThemeDecision::Declined { reason } => ("declined", Some(reason.clone())),
    };
    let record = ThemeDecisionRecord {
        decision: kind.to_owned(),
        number,
        reason,
        source: source.clone(),
    };
    with_receipt_lock(repo, &turn.session_id, || {
        let path = theme_decisions_path(repo);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut line = serde_json::to_string(&record).map_err(io::Error::other)?;
        line.push('\n');
        use std::io::Write;
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?
            .write_all(line.as_bytes())?;
        if let Some(mut receipt) = read_receipt(repo, &turn.session_id)? {
            if receipt.identity == *turn {
                receipt.theme_recorded = true;
                write_receipt(repo, &receipt)?;
            } else if let Some(theme) = receipt
                .themes_to_decide
                .iter_mut()
                .find(|theme| theme.turn_id == turn.turn_id)
            {
                theme.recorded = true;
                write_receipt(repo, &receipt)?;
            }
        }
        Ok(())
    })?;
    Ok(record)
}

/// Issue #7644: every human PM turn ends with a theme decision, so what was
/// asked or decided is never left unrecorded. Once for each message, like the
/// Q&A reminder; one the PM cannot bind to its native message is not gated.
fn handle_theme_stop(worktree: &Path, session: Option<&str>) -> HookOutput {
    let Some(session) = registered_pm_session(worktree, session) else {
        return HookOutput::Silent;
    };
    let result = with_receipt_lock(worktree, &session, || {
        let Some(mut receipt) = read_receipt(worktree, &session)? else {
            return Ok(HookOutput::Silent);
        };
        if receipt.identity.session_id != session {
            return Ok(HookOutput::Silent);
        }
        let current = receipt.requires_qa
            && !receipt.theme_recorded
            && !receipt.theme_reminder_sent
            && native_prompt_identity(&receipt).is_ok();
        receipt.theme_reminder_sent |= current;
        let before = receipt.themes_to_decide.len();
        receipt
            .themes_to_decide
            .retain(|theme| !theme.recorded && !theme.reminder_sent);
        let mut changed = current || receipt.themes_to_decide.len() != before;
        let mut earlier = Vec::new();
        if !receipt.themes_to_decide.is_empty() {
            let conversation = native_conversation(&session)?;
            changed = true;
            receipt.themes_to_decide.retain_mut(|theme| {
                match native_message(&conversation, &theme.prompt_sha256) {
                    Some(message) => {
                        theme.reminder_sent = true;
                        earlier.push(beginning_of(&message.text));
                    }
                    None => theme.not_found += 1,
                }
                theme.not_found < MAX_LOOKS
            });
        }
        if changed {
            write_receipt(worktree, &receipt)?;
        }
        let which = match (current, earlier.is_empty()) {
            (false, true) => return Ok(HookOutput::Silent),
            (true, true) => "This human PM turn has no theme decision.".to_owned(),
            (current, false) => format!(
                "{} no theme decision: {}.",
                if current {
                    "This human PM turn and earlier messages of the user have"
                } else {
                    "Earlier messages of the user have"
                },
                earlier.join(", "),
            ),
        };
        Ok(HookOutput::stop_block(which))
    });
    result.unwrap_or_else(|error| {
        tracing::warn!(%error, "PM theme Stop reminder failed open");
        HookOutput::Silent
    })
}

/// Enough of a message to tell which one is meant.
fn beginning_of(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(80) {
        Some((end, _)) => format!("\"{}…\"", &line[..end]),
        None => format!("\"{line}\""),
    }
}

pub(crate) fn reporting_diagnostic(repo: &Path, session_id: &str) -> serde_json::Value {
    match read_receipt(repo, session_id) {
        Ok(Some(receipt)) if receipt.identity.session_id == session_id => serde_json::json!({
            "turn_id": receipt.identity.turn_id,
            "requires_qa": receipt.requires_qa,
            "qa_report_id": receipt.qa_report_id,
            "stop_reminder_sent": receipt.stop_reminder_sent,
            "unverified_intake_candidate_id": receipt.unverified_intake_candidate_id,
        }),
        Ok(None) => serde_json::json!({
            "turn_id": null, "requires_qa": false, "qa_report_id": null,
        }),
        Ok(Some(_)) => serde_json::json!({
            "unreadable": true, "error": "receipt session identity does not match",
        }),
        Err(error) => serde_json::json!({"unreadable": true, "error": error.to_string()}),
    }
}

/// Context only: an unacknowledged Monitor change never becomes a Stop gate.
/// Recompute on every prompt, so a missed status update remains visible.
pub(crate) fn monitor_reminder(worktree: &Path) -> Option<String> {
    let ambient = crate::cli::pm::ambient_session_id();
    registered_pm_session(worktree, ambient.as_deref())?;
    let fingerprint = crate::pm_current::monitor_fingerprint(worktree)?;
    match crate::pm_current::latest_status(worktree) {
        Ok(Some(status)) if status.monitor_fingerprint.as_deref() == Some(fingerprint.as_str()) => {
            None
        }
        Ok(_) => Some(
            "The current Monitor facts have not been acknowledged in PM current status. \
             Reconcile the changes and update JSON operation `pm.status.set` in this turn. \
             This reminder repeats on the next prompt until status acknowledges these facts."
                .into(),
        ),
        Err(_) => Some(
            "PM current status could not be read, so acknowledgement of the Monitor facts is \
             unknown. Inspect the status store and retry `pm.status.set`; do not claim a \
             confirmed Monitor change from this read failure."
                .into(),
        ),
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use gwt_core::test_support::{ScopedEnvOverride, ScopedGwtHome};

    #[test]
    fn candidate_record_read_bounds_growth_after_metadata_check() {
        let mut source = io::Cursor::new(vec![b' '; MAX_CANDIDATE_RECORD_BYTES as usize]);
        assert_eq!(
            read_candidate_record(&mut source).unwrap().len() as u64,
            MAX_CANDIDATE_RECORD_BYTES
        );
        // Deterministic append after a successful length check, without racing
        // a filesystem thread or depending on scheduler timing.
        source.get_mut().extend_from_slice(b"  ");
        source.set_position(0);
        let error = read_candidate_record(&mut source)
            .map(|bytes| bytes.len())
            .expect_err("growth must be limited during the read");
        assert_eq!(error.kind(), io::ErrorKind::FileTooLarge);
        assert_eq!(source.position(), MAX_CANDIDATE_RECORD_BYTES + 1);
    }

    fn instruction_capture() -> Box<gwt_core::user_instruction::UserInstructionInput> {
        Box::new(gwt_core::user_instruction::UserInstructionInput {
            original: "状況は？".into(),
            summary: String::new(),
            answer: String::new(),
            actions: vec!["状況を報告".into()],
            issue_numbers: vec![],
            kind: gwt_core::user_instruction::UserInstructionKind::Question,
            supersedes: vec![],
            authorizations: vec![],
        })
    }

    pub(in crate::cli::hook) fn fixture(home: &Path) -> std::path::PathBuf {
        let repo = home.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let worktree = crate::pm_registry::pm_worktree_path_for_repo_path(&repo);
        std::fs::create_dir_all(&worktree).unwrap();
        crate::pm_registry::save_pm_prefs(
            &worktree
                .parent()
                .unwrap()
                .parent()
                .unwrap()
                .join("project-state/agents.json"),
            &crate::pm_registry::PmPrefs {
                registration: Some(crate::pm_registry::PmRegistration {
                    session_id: "pm-session".into(),
                    agent_id: "codex".into(),
                    worktree_path: worktree.display().to_string(),
                    created_at: None,
                    consecutive_crashes: 0,
                    next_not_before: None,
                }),
                ..Default::default()
            },
        )
        .unwrap();
        worktree
    }

    #[test]
    fn cancelled_only_store_has_no_unfinished_or_reviewable_tasks() {
        use gwt_core::pm_request_tasks::{Actor, ActorKind, TaskStore};
        use serde_json::json;

        let _budget =
            gwt_core::deadline_budget::ScopedDeadlineBudget::hang_guard(&REQUEST_TASK_READ_BUDGET);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let pm = fixture(home.path());
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "pm-session");
        let store = TaskStore::for_repo(&pm);
        let key = gwt_core::pm_peer::project_dir(&pm);
        let actor = Actor {
            kind: ActorKind::Pm,
            id: "pm-session".into(),
        };
        let import = json!({"kind":"import_history",
            "source":{"id":"legacy","project_key":key.file_name().unwrap().to_str().unwrap(),
                "original":null,"status":"incomplete","completion_evidence":[]},
            "root":{"id":"old","title":"Old work","purpose":"Track original goal",
                "completion_conditions":["Verified"],"issue_numbers":[],"goal_ids":[],"assignee":null}});
        for (revision, action) in [import, json!({"kind":"cancel","task_id":"old"})]
            .into_iter()
            .enumerate()
        {
            let request = json!({"operation_id":format!("op-{revision}"),"expected_revision":revision,
                "reason":"Retire old work","action":action});
            store
                .apply(&actor, &serde_json::from_value(request).unwrap())
                .unwrap();
        }
        let summary = request_task_context(&pm, None).unwrap();
        assert!(
            summary.contains("unfinished 0, review required 0"),
            "{summary}"
        );
    }

    fn native_human_fixture(home: &Path, worktree: &Path, original: &str) -> ScopedEnvOverride {
        let native_home = home.join("qa-native");
        let native = ScopedEnvOverride::set("CLAUDE_CONFIG_DIR", &native_home);
        let mut session = gwt_agent::Session::new(worktree, "pm", gwt_agent::AgentId::ClaudeCode);
        session.id = "pm-session".into();
        session.agent_session_id = Some("qa-conversation".into());
        fs::create_dir_all(gwt_core::paths::gwt_sessions_dir()).unwrap();
        session.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
        let directory = native_home.join("projects/project");
        fs::create_dir_all(&directory).unwrap();
        fs::write(directory.join("qa-conversation.jsonl"), format!("{}\n", serde_json::json!({
            "type":"user","uuid":"native-qa-turn","sessionId":"qa-conversation","cwd":worktree,
            "message":{"role":"user","content":original}
        }))).unwrap();
        native
    }

    fn theme_record(
        original: &str,
        decision: crate::themes::ThemeDecision,
    ) -> crate::cli::pm::PmCommand {
        crate::cli::pm::PmCommand::ThemeRecord {
            original: original.into(),
            decision,
        }
    }

    #[test]
    fn a_human_turn_is_recorded_as_a_theme_that_leads_back_to_its_message() {
        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "pm-session");
        let worktree = fixture(home.path());
        let original = "ログ画面に検索を付けて";
        let _native = native_human_fixture(home.path(), &worktree, original);
        let mut env = crate::cli::TestEnv::new(home.path().join("repo"));
        handle_user_prompt_submit(
            &worktree,
            &serde_json::json!({"prompt":original}).to_string(),
        )
        .unwrap();
        let create = || crate::themes::ThemeDecision::Create {
            title: "Search in the log screen".into(),
            summary: "Add search to the log screen.".into(),
            done_when: Vec::new(),
        };

        // The theme gate holds Stop once, independent of the Q&A report.
        assert!(matches!(
            handle_theme_stop(&worktree, Some("pm-session")),
            HookOutput::StopBlock { .. }
        ));
        assert!(matches!(
            handle_theme_stop(&worktree, Some("pm-session")),
            HookOutput::Silent
        ));
        // Only the latest human message can be recorded.
        assert!(crate::cli::pm::run(
            &mut env,
            theme_record("別の依頼", create()),
            &mut String::new()
        )
        .is_err());
        assert!(env
            .client
            .call_log()
            .iter()
            .all(|call| !call.starts_with("create_issue")));

        let mut output = String::new();
        crate::cli::pm::run(&mut env, theme_record(original, create()), &mut output).unwrap();
        let saved: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert_eq!(saved["theme"]["decision"], "create");
        assert_eq!(saved["theme"]["source"]["session_id"], "pm-session");
        assert_eq!(saved["theme"]["source"]["message_id"], "native-qa-turn");
        let number = saved["theme"]["number"].as_u64().unwrap();
        let gwt_github::FetchResult::Updated(issue) =
            gwt_github::IssueClient::fetch(&env.client, gwt_github::IssueNumber(number), None)
                .unwrap()
        else {
            unreachable!()
        };
        assert_eq!(
            issue.labels,
            vec![gwt_github::client::THEME_LABEL.to_string()]
        );
        assert!(crate::themes::parse_theme_source(&issue.body).is_none());
        assert!(!issue.body.contains("pm-session"));
        assert!(!issue.body.contains("native-qa-turn"));
        let sources = local_theme_sources(&worktree, &[number].into_iter().collect()).unwrap();
        let source = &sources[&number];
        assert_eq!((source.session_id.as_str(), source.message_id.as_str()), ("pm-session", "native-qa-turn"));
        assert!(
            read_receipt(&worktree, "pm-session")
                .unwrap()
                .unwrap()
                .theme_recorded
        );

        // A recorded turn no longer holds Stop, even on a fresh reminder.
        handle_user_prompt_submit(
            &worktree,
            &serde_json::json!({"prompt":original}).to_string(),
        )
        .unwrap();
        crate::cli::pm::run(
            &mut env,
            theme_record(
                original,
                crate::themes::ThemeDecision::Declined {
                    reason: "The user said not to make it a theme.".into(),
                },
            ),
            &mut String::new(),
        )
        .unwrap();
        assert!(matches!(
            handle_theme_stop(&worktree, Some("pm-session")),
            HookOutput::Silent
        ));
        let decisions: Vec<serde_json::Value> = fs::read_to_string(theme_decisions_path(&worktree))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(decisions.len(), 2);
        assert_eq!(decisions[1]["decision"], "declined");
        assert_eq!(decisions[1]["number"], serde_json::Value::Null);
        assert_eq!(decisions[1]["source"]["message_id"], "native-qa-turn");
    }

    fn record_turn(
        env: &mut crate::cli::TestEnv,
        params: serde_json::Value,
    ) -> Result<(i32, serde_json::Value), String> {
        let command = crate::cli::json_envelope::parse_operation("pm.turn.record", &params)
            .map_err(|error| error.to_string())?;
        let crate::cli::CliCommand::Pm(command) = command else {
            unreachable!()
        };
        let mut output = String::new();
        let code = crate::cli::pm::run(env, command, &mut output).map_err(|e| e.to_string())?;
        Ok((code, serde_json::from_str(&output).unwrap()))
    }

    /// pm-agent FR-230, AC-154: one call reads a round. The next one names
    /// only what came since, and a new conversation hears all of it.
    #[test]
    fn one_call_reads_a_round_and_the_next_names_the_news() {
        use serde_json::json;
        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "pm-session");
        fixture(home.path());
        let repo = home.path().join("repo");
        let env = std::cell::RefCell::new(crate::cli::TestEnv::new(repo.clone()));
        let round = |params: serde_json::Value| -> Result<serde_json::Value, String> {
            let input = json!({"schema_version": 1, "operation": "pm.round", "params": params});
            let mut answer = Vec::new();
            crate::cli::json_envelope::dispatch_input(
                &mut *env.borrow_mut(),
                "gwtd",
                &input.to_string(),
                Some(&mut answer),
            );
            let answer: serde_json::Value = serde_json::from_slice(&answer).unwrap();
            match answer["ok"] == true {
                true => Ok(answer["data"].clone()),
                false => Err(answer.to_string()),
            }
        };
        let post = |body: &str| {
            let entry = gwt_core::coordination::BoardEntry::new(
                gwt_core::coordination::AuthorKind::Agent,
                "codex",
                gwt_core::coordination::BoardEntryKind::Blocked,
                body,
                None,
                None,
                vec![],
                vec![],
            );
            gwt_core::coordination::post_entry(&repo, entry).unwrap();
        };
        let has = |list: &serde_json::Value, name: &str| {
            list.as_array().unwrap().iter().any(|part| part == name)
        };

        post("I need the port.");
        let first = round(json!({})).unwrap();
        assert_eq!(first["since"], serde_json::Value::Null, "{first}");
        assert_eq!(first["board"][0]["body"], "I need the port.", "{first}");
        assert!(first["project_manager"].is_object(), "{first}");

        let second = round(json!({})).unwrap();
        assert!(second["since"].is_string(), "{second}");
        for (part, place) in [
            ("board", "empty"),
            ("decisions", "empty"),
            ("project_manager", "unchanged"),
        ] {
            assert!(has(&second[place], part), "{part}: {second}");
            assert!(second[part].is_null(), "{part}: {second}");
        }

        post("Done with it.");
        // An answer that never went out told nothing: the next one says it.
        let command = crate::cli::json_envelope::parse_operation("pm.round", &json!({})).unwrap();
        let crate::cli::CliCommand::Pm(command) = command else {
            unreachable!()
        };
        crate::cli::pm::run(&mut *env.borrow_mut(), command, &mut String::new()).unwrap();
        let third = round(json!({})).unwrap();
        assert_eq!(third["board"].as_array().unwrap().len(), 1, "{third}");
        assert_eq!(third["board"][0]["body"], "Done with it.");
        let full = round(json!({"full": true})).unwrap();
        assert_eq!(full["board"].as_array().unwrap().len(), 2, "{full}");
        // A conversation that was shortened may hold none of it.
        super::super::pm_told::forget(Some("pm-session"));
        let again = round(json!({})).unwrap();
        assert_eq!(again["since"], serde_json::Value::Null, "{again}");
        assert_eq!(again["board"].as_array().unwrap().len(), 2, "{again}");

        // Another conversation was told nothing of it.
        let _other = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "an-agent");
        let refused = round(json!({})).unwrap_err();
        assert!(refused.contains("registered PM"), "{refused}");
    }

    /// pm-agent FR-231, AC-155: an answer that only reports what is wrong does
    /// not end the matter. The scenes are two evenings with a real PM.
    #[test]
    fn what_an_answer_calls_wrong_becomes_work_or_the_turn_goes_on() {
        use serde_json::json;
        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "pm-session");
        let worktree = fixture(home.path());
        let _native = native_human_fixture(home.path(), &worktree, "x");
        let native = home
            .path()
            .join("qa-native/projects/project/qa-conversation.jsonl");
        let submit = |id: &str, text: &str| {
            let row = json!({"type":"user","uuid":id,"sessionId":"qa-conversation",
                "cwd":worktree,"message":{"role":"user","content":text}});
            fs::write(&native, format!("{row}\n")).unwrap();
            handle_user_prompt_submit(&worktree, &json!({ "prompt": text }).to_string()).unwrap();
        };
        let stop = |words: &str| {
            let input = json!({ "last_assistant_message": words }).to_string();
            note_answer(&worktree, Some("pm-session"), &input);
            match handle_record_stop(&worktree, Some("pm-session"), &input) {
                HookOutput::StopBlock { reason } => reason,
                _ => String::new(),
            }
        };
        let mut env = crate::cli::TestEnv::new(home.path().join("repo"));
        let issue = |number, state| gwt_github::IssueSnapshot {
            number: gwt_github::IssueNumber(number),
            author_login: None,
            title: "Rows that can be told apart".into(),
            body: "Each row says when it ran.".into(),
            labels: vec![],
            state,
            updated_at: gwt_github::UpdatedAt::new("2027-01-03T00:00:00Z"),
            comments: vec![],
        };
        env.client.seed(issue(41, gwt_github::IssueState::Open));
        env.client.seed(issue(42, gwt_github::IssueState::Closed));
        let record = |more: serde_json::Value| {
            let mut record = json!({"kind":"question","actions":["Answered"],
                "theme":{"decision":"none","reason":"A question"}});
            record.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            record
        };

        for (at, (question, answer)) in [
            ("Stoppedのラベルはユーザーは何に利用するのですか？",
             "同じラベルが並んでも、どの履歴か区別できません。作業履歴にまとめる形が適切だと思います。"),
            ("タスクの自動実行が待機ってどういうことですか？",
             "この表示だけでは、何を待っているのか判断できません。"),
            ("Connected again…この二つは何？ずっと出ています", "接続が戻った時の記録です。"),
        ]
        .into_iter()
        .enumerate()
        {
            submit(&format!("native-{at}"), question);
            assert!(stop(answer).contains("`findings`"), "{question}");
            let mut refused = |more| record_turn(&mut env, record(more)).unwrap_err();
            assert!(refused(json!({})).contains("say what you found"));
            // A question alone, it says. gwt reads the sentences back, once.
            let again = refused(json!({"nothing_to_change": "A question"}));
            assert!(again.contains("sound like something to change"), "{again}");
            // A number is not enough: the work has to be there.
            let closed = refused(json!({"findings": [{"what": "rows alike", "issue": 42}]}));
            assert!(closed.contains("#42 is closed"), "{closed}");
            let idle = refused(json!({"findings": [{"what": "rows alike", "issue": 41}]}));
            assert!(idle.contains("waits in no queue"), "{idle}");
            let unasked = refused(json!({"findings": [{"what": "rows alike", "decision": "no"}]}));
            assert!(unasked.contains("no decision"), "{unasked}");

            // One that was queued a moment ago moves, before any scan saw it.
            let prefs_path = crate::scheduler_prefs_path_for_repo_path(&home.path().join("repo"));
            let mut prefs = crate::load_scheduler_prefs(&prefs_path).unwrap_or_default();
            prefs.terminal_queues.clear();
            let mut found = json!({"what": "rows alike", "issue": 41});
            if at == 0 {
                found["waits_for"] = json!("the merge of #40");
            } else {
                let queue = json!({"entries": [{"number": 41, "queued_at": "2027-01-03T00:00:00Z"},
                    {"number": 42, "queued_at": "2027-01-03T00:00:00Z"}]});
                let queue = serde_json::from_value(queue).unwrap();
                prefs.terminal_queues.insert("this-machine".into(), queue);
            }
            crate::save_scheduler_prefs(&prefs_path, &prefs).unwrap();
            // A closed one fixes nothing, also while it still stands in a queue.
            let closed = refused(json!({"findings": [{"what": "rows alike", "issue": 42}]}));
            assert!(closed.contains("#42 is closed"), "{closed}");
            let found = json!({"findings": [found, found]});
            let (code, saved) = record_turn(&mut env, record(found)).unwrap();
            assert_eq!(code, 0, "{saved}");
            assert!(saved["recorded"]["tell_the_user"].as_str().unwrap().contains("#41"));
            prefs.terminal_queues.clear();
            crate::save_scheduler_prefs(&prefs_path, &prefs).unwrap();
            // The user hears what changes, and hears it once.
            assert!(stop("[gwt] Reports only").contains("#41"));
            assert_eq!(stop("行を見分けられるように直します（#41）。"), "");
        }

        // A plain question makes no Issue and costs no second look.
        submit("native-plain", "日本語対応はいつ入る？");
        stop("次の候補版に入ります。");
        let plain = record(json!({"nothing_to_change": "A question about the plan"}));
        let (code, saved) = record_turn(&mut env, plain).unwrap();
        assert_eq!((code, &saved["recorded"]["tell_the_user"]), (0, &json!(null)), "{saved}");
        assert_eq!(stop("[gwt] Reports only"), "");

        // The report that another operation saved takes the check from nobody.
        submit("native-saved", "この一覧は分かりにくい");
        stop("一覧の並びの説明です。");
        let identity = capture_qa_turn(&worktree).unwrap().unwrap();
        acknowledge_qa(&worktree, &identity, "a-report").unwrap();
        let unsaid = record_turn(&mut env, record(json!({}))).unwrap_err();
        assert!(unsaid.contains("say what you found"), "{unsaid}");
        let found = json!({"findings": [
            {"what": "the order", "issue": 41, "waits_for": "the merge of #40"}]});
        let (code, saved) = record_turn(&mut env, record(found)).unwrap();
        assert_eq!(code, 0, "{saved}");
        assert!(stop("[gwt] Reports only").contains("#41"));
        // The same record again asks for nothing more.
        assert_eq!(record_turn(&mut env, record(json!({}))).unwrap().0, 0);

        // Also what the PM says by itself, in a round.
        submit("native-gwt", "$gwt-pm");
        assert!(stop("The list is misleading.").contains("nothing that fixes it"));
        assert_eq!(stop("The list is misleading."), "");
        submit("native-gwt-2", "$gwt-pm");
        assert_eq!(stop("The list is misleading; #41 fixes it."), "");
    }

    /// pm-agent FR-227, AC-151: the PM decides, and one call writes the report,
    /// the theme, the saved request and the status card.
    #[test]
    fn one_call_records_everything_about_the_users_messages() {
        use gwt_core::pm_request_tasks::TaskStore;
        use serde_json::json;
        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "pm-session");
        let worktree = fixture(home.path());
        let (first, second, notice) = ("ログ画面に検索を付けて", "色も選びたい", "$gwt-pm");
        let _native = native_human_fixture(home.path(), &worktree, first);
        let native = home
            .path()
            .join("qa-native/projects/project/qa-conversation.jsonl");
        let said = std::cell::RefCell::new(Vec::<String>::new());
        let write_native = |text: &str| {
            let mut said = said.borrow_mut();
            let row = json!({"type":"user","uuid":format!("native-{}", said.len()),
                "sessionId":"qa-conversation","cwd":worktree,
                "message":{"role":"user","content":text}});
            said.push(format!("{row}\n"));
            fs::write(&native, said.concat()).unwrap();
        };
        let submit = |text: &str| {
            write_native(text);
            let input = json!({ "prompt": text }).to_string();
            handle_user_prompt_submit(&worktree, &input).unwrap();
        };
        let stop = |words: &str| {
            let input = json!({ "last_assistant_message": words }).to_string();
            note_answer(&worktree, Some("pm-session"), &input);
            match handle_record_stop(&worktree, Some("pm-session"), &input) {
                HookOutput::StopBlock { reason } => reason,
                _ => String::new(),
            }
        };
        let mut env = crate::cli::TestEnv::new(home.path().join("repo"));
        let themes = || -> Vec<serde_json::Value> {
            fs::read_to_string(theme_decisions_path(&worktree))
                .unwrap_or_default()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect()
        };
        let pending = || {
            let store = TaskStore::for_repo(&worktree).read().unwrap().unwrap();
            (store.pending.len(), store.tasks.len())
        };
        let work = json!({"kind":"one_off","actions":["Registered"],"issue_numbers":[7],
            "nothing_to_change":"They ask for something new.",
            "theme":{"decision":"create","title":"Search","summary":"Search the log."},
            "request":{"title":"Search the log","purpose":"Find a line",
                "completion_conditions":["A search box"],"issue_numbers":[7]}});

        // Nothing is recorded before the user has an answer.
        submit(first);
        submit(second);
        let refused = record_turn(&mut env, work.clone()).unwrap_err();
        assert!(refused.contains("no answer yet"), "{refused}");
        assert!(themes().is_empty());

        // One text asks for all of it, once, and the answer is already kept.
        let reason = stop("検索を付けます。");
        for part in ["has your answer", "no successful Q&A report", first, "pm.turn.record"] {
            assert!(reason.contains(part), "`{part}` is missing: {reason}");
        }

        // One decision covers both messages: one theme, one request to follow.
        let (code, saved) = record_turn(&mut env, work.clone()).unwrap();
        assert_eq!((code, &saved["ok"]), (0, &json!(true)), "{saved}");
        let recorded = &saved["recorded"];
        assert!(recorded["instruction_id"].is_string(), "{saved}");
        let number = recorded["themes"][0]["number"].as_u64().unwrap();
        assert_eq!(recorded["themes"][1]["number"], number);
        let created = env.client.call_log();
        let created = created.iter().filter(|call| call.starts_with("create_issue"));
        assert_eq!(created.count(), 1);
        let messages: Vec<_> = themes()
            .iter()
            .map(|theme| theme["source"]["message_id"].clone())
            .collect();
        assert_eq!(messages, ["native-0", "native-1"]);
        assert_eq!(pending(), (0, 1));
        let report = gwt_core::user_instruction::load(&home.path().join("repo"))
            .unwrap()
            .pop()
            .unwrap();
        assert_eq!(
            (report.original.as_str(), report.answer.as_str()),
            (second, "検索を付けます。")
        );
        // It is over, and a second call has nothing to write.
        assert_eq!(stop("検索を付けます。"), "");
        let (code, saved) = record_turn(&mut env, work.clone()).unwrap();
        assert_eq!((code, &saved["recorded"]), (0, &json!({})), "{saved}");

        // A question leaves no work, also where a notice of gwt came behind it.
        submit("状況は？");
        submit(notice);
        assert!(stop("動いています。").contains("状況は？"));
        let question = json!({"kind":"question","actions":["No action"],
            "nothing_to_change":"They only asked how things stand.",
            "theme":{"decision":"none","reason":"A status question"},
            "status":{"items":[{"kind":"working","text":"Search",
                "started_at":"2027-01-02T00:00:00Z"}],"next_trigger":"The PR"}});
        let (code, saved) = record_turn(&mut env, question).unwrap();
        assert_eq!(code, 0, "{saved}");
        assert_eq!(saved["recorded"]["status"], "saved", "{saved}");
        assert!(saved["recorded"]["report_id"].is_string(), "{saved}");
        assert_eq!(pending(), (0, 1));

        // Two things in one turn: one decision for each, in their order. What
        // is missing is named, and the same call again writes only that.
        submit("名前を変えて");
        submit("これは直さないで");
        stop("変えます。");
        let mut renames = work.clone();
        renames["theme"]["title"] = json!("Rename");
        let declined = json!({"kind":"one_off","actions":["No action"],
            "theme":{"decision":"declined","reason":"They said so"}});
        // What was found belongs to the answer, and not to one message.
        let without = |decision: &serde_json::Value| {
            let mut decision = decision.clone();
            decision.as_object_mut().unwrap().remove("nothing_to_change");
            decision
        };
        let refused = record_turn(&mut env, json!({ "messages": [without(&renames)] })).unwrap_err();
        assert!(refused.contains("名前を変えて"), "{refused}");
        let (code, saved) =
            record_turn(&mut env, json!({ "messages": [without(&renames), declined],
                "nothing_to_change": "A new name, and one thing to leave." })).unwrap();
        assert_eq!(code, 1, "{saved}");
        assert_eq!(saved["left"][0]["part"], "request", "{saved}");
        assert_eq!(pending(), (1, 2));
        let mut declined = declined;
        declined["request"] = json!({"non_task":"They said so"});
        let before = themes().len();
        let (code, saved) =
            record_turn(&mut env, json!({ "messages": [without(&renames), declined],
                "nothing_to_change": "A new name, and one thing to leave." })).unwrap();
        assert_eq!(code, 0, "{saved}");
        assert_eq!((pending(), themes().len()), ((0, 2), before));

        // The earlier of two messages is read for what bothers the user, too.
        submit("この一覧は紛らわしい");
        submit("調子はどう？");
        stop("動いています。");
        let question = json!({"kind":"question","actions":["No action"],
            "nothing_to_change":"They only asked how things stand.",
            "theme":{"decision":"none","reason":"A status question"}});
        let again = record_turn(&mut env, question.clone()).unwrap_err();
        assert!(again.contains("この一覧は紛らわしい"), "{again}");
        assert_eq!(record_turn(&mut env, question).unwrap().0, 0);

        // No message waits: a prompt of gwt is no message of the user.
        submit(notice);
        stop("");
        let refused = record_turn(&mut env, work).unwrap_err();
        assert!(refused.contains("no message of the user waits"), "{refused}");
    }

    /// issue-completion-settlement AC-010: the PM alone never completes a
    /// criterion about how the product looks, and a quote the owner did not
    /// write is not an approval.
    #[test]
    fn only_the_owners_own_message_completes_a_visual_criterion() {
        use crate::cli::{CriterionJudgment, IssueCommand};
        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "pm-session");
        let worktree = fixture(home.path());
        let approval = "この見た目でよい";
        let _native = native_human_fixture(home.path(), &worktree, approval);
        let mut env = crate::cli::TestEnv::new(home.path().join("repo"));
        env.client.seed(gwt_github::IssueSnapshot {
            author_login: None,
            number: gwt_github::IssueNumber(7),
            title: "Issue 7".into(),
            body: "## Acceptance Criteria\n- [x] AC-1: the row is blue (visual)\n".into(),
            labels: Vec::new(),
            state: gwt_github::IssueState::Open,
            updated_at: gwt_github::client::UpdatedAt::new("2026-12-24T00:00:00Z"),
            comments: Vec::new(),
        });
        handle_user_prompt_submit(
            &worktree,
            &serde_json::json!({"prompt":approval}).to_string(),
        )
        .unwrap();
        let settle = |env: &mut crate::cli::TestEnv, owner_approval: Option<&str>| {
            let mut out = String::new();
            let code = crate::cli::issue::run(
                env,
                IssueCommand::Settle {
                    number: 7,
                    criteria: vec![CriterionJudgment {
                        id: "AC-1".into(),
                        met: true,
                        evidence: "screenshot".into(),
                        owner_approval: owner_approval.map(Into::into),
                        measured_by: None,
                        handed_to: None,
                    }],
                    confirm_delivered: true,
                },
                &mut out,
            )
            .unwrap();
            (code, out)
        };
        let state = |env: &crate::cli::TestEnv| {
            let gwt_github::FetchResult::Updated(issue) =
                gwt_github::IssueClient::fetch(&env.client, gwt_github::IssueNumber(7), None)
                    .unwrap()
            else {
                unreachable!()
            };
            issue
        };

        let (code, out) = settle(&mut env, None);
        assert_eq!(code, 1, "{out}");
        assert!(out.contains("only the project's owner judges it"), "{out}");
        let (code, out) = settle(&mut env, Some("よい"));
        assert_eq!(code, 1, "{out}");
        assert!(
            out.contains("exactly match the owner's latest message"),
            "{out}"
        );
        assert!(state(&env).comments.is_empty(), "nothing was written");

        let (code, out) = settle(&mut env, Some(approval));
        assert_eq!(code, 0, "{out}");
        let issue = state(&env);
        assert_eq!(issue.state, gwt_github::IssueState::Closed);
        assert!(issue.comments[0].body.contains("認定者: オーナー"));
        assert!(
            !issue.comments[0].body.contains(approval),
            "the owner's words stay on this machine"
        );
    }

    #[test]
    fn theme_records_need_the_registered_pm_and_a_human_turn() {
        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let worktree = fixture(home.path());
        let mut env = crate::cli::TestEnv::new(home.path().join("repo"));
        let none = || {
            theme_record(
                "状況は？",
                crate::themes::ThemeDecision::None {
                    reason: "A status question.".into(),
                },
            )
        };
        {
            let _other = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "ordinary");
            assert!(crate::cli::pm::run(&mut env, none(), &mut String::new()).is_err());
        }
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "pm-session");
        // An automatic prompt is no human turn: nothing to record, no gate.
        handle_user_prompt_submit(&worktree, r#"{"prompt":"$gwt-pm"}"#).unwrap();
        assert!(crate::cli::pm::run(&mut env, none(), &mut String::new()).is_err());
        assert!(matches!(
            handle_theme_stop(&worktree, Some("pm-session")),
            HookOutput::Silent
        ));
        assert!(!theme_decisions_path(&worktree).exists());
    }

    /// A turn of the user can go on with a notice of gwt or with more words of
    /// the user before the PM recorded what was asked.
    #[test]
    fn a_request_keeps_its_theme_when_another_prompt_joins_its_turn() {
        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "pm-session");
        let worktree = fixture(home.path());
        let (first, second, notice) = ("ログ画面に検索を付けて", "色も選びたい", "$gwt-pm");
        let _native = native_human_fixture(home.path(), &worktree, first);
        let native = home
            .path()
            .join("qa-native/projects/project/qa-conversation.jsonl");
        let write_native = |texts: &[&str]| {
            let rows: String = texts
                .iter()
                .enumerate()
                .map(|(index, text)| {
                    let row = serde_json::json!({"type":"user","uuid":format!("native-{index}"),
                        "sessionId":"qa-conversation","cwd":worktree,
                        "message":{"role":"user","content":text}});
                    format!("{row}\n")
                })
                .collect();
            fs::write(&native, rows).unwrap();
        };
        let submit = |text: &str| {
            let input = serde_json::json!({ "prompt": text }).to_string();
            handle_user_prompt_submit(&worktree, &input).unwrap();
        };
        let mut env = crate::cli::TestEnv::new(home.path().join("repo"));
        let mut record = |original: &str| {
            let decision = crate::themes::ThemeDecision::Create {
                title: format!("Theme of {original}"),
                summary: "What was asked.".into(),
                done_when: Vec::new(),
            };
            let mut output = String::new();
            crate::cli::pm::run(&mut env, theme_record(original, decision), &mut output)
                .map(|_| serde_json::from_str::<serde_json::Value>(&output).unwrap())
        };
        let stop = || match handle_theme_stop(&worktree, Some("pm-session")) {
            HookOutput::StopBlock { reason } => reason,
            _ => String::new(),
        };

        // Two requests and a notice of gwt in one turn: Stop names both once.
        submit(first);
        submit(second);
        submit(notice);
        write_native(&[first, second, notice]);
        let reason = stop();
        assert!(
            reason.contains(first) && reason.contains(second),
            "{reason}"
        );
        // The notice gives the PM no authority of the user.
        assert!(!owner_started_this_turn(&worktree));
        let turn = capture_qa_turn(&worktree).unwrap();
        assert!(turn.is_none(), "an instruction rests on the current turn");

        // Each is recorded with the message it came from, and nothing else is.
        assert!(record("別の依頼").is_err());
        assert!(record(notice).is_err());
        for (index, original) in [first, second].into_iter().enumerate() {
            let saved = record(original).unwrap();
            assert_eq!(
                saved["theme"]["source"]["message_id"],
                format!("native-{index}")
            );
        }
        assert_eq!(stop(), "");
        assert!(record(first).is_err(), "it has its decision");

        // One recorded before the notice, and one whose reminder went by, hold
        // no later Stop.
        write_native(&[first]);
        submit(first);
        record(first).unwrap();
        submit(notice);
        write_native(&[first, notice, second]);
        assert_eq!(stop(), "");
        submit(second);
        submit(notice);
        assert!(stop().contains(second));
        submit(notice);
        assert_eq!(stop(), "");
        assert!(record(second).is_err());

        // Words that never reach the conversation are looked for a few times.
        write_native(&[notice]);
        submit("やっぱりやめた");
        submit(notice);
        let waiting = || {
            let receipt = read_receipt(&worktree, "pm-session").unwrap().unwrap();
            receipt.themes_to_decide.len()
        };
        for left in [1, 1, 0, 0] {
            assert_eq!(stop(), "");
            assert_eq!(waiting(), left);
        }

        // The same words again need one decision.
        write_native(&[first, notice, first]);
        submit(first);
        submit(first);
        let reason = stop();
        assert!(!reason.contains(first), "only the current turn: {reason}");
        record(first).unwrap();
        submit(notice);
        assert_eq!(stop(), "");
    }

    #[test]
    fn intake_candidates_preserve_unverified_inputs_before_native_arrival() {
        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "pm-session");
        let worktree = fixture(home.path());
        let directory = project_store(&worktree)
            .join("project-state/pm-reporting/intake-candidates")
            .join(crate::pm_registry::pm_delivery_prompt_sha256("pm-session"));
        let prompt = "元の依頼を直して\n条件を保持してください";
        let mut saved = Vec::new();
        let mut _native = None;
        for _ in 0..2 {
            handle_user_prompt_submit(&worktree, &serde_json::json!({"prompt":prompt}).to_string())
                .unwrap();
            let receipt = read_receipt(&worktree, "pm-session").unwrap().unwrap();
            let path = directory.join(format!("{}.json", receipt.identity.turn_id));
            let bytes =
                fs::read(&path).expect("retain each unverified observation before answering");
            let candidate: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(candidate["state"], "unverified");
            assert_eq!(candidate["schema_version"], 1);
            assert_eq!(candidate["observation"]["session_id"], "pm-session");
            assert_eq!(candidate["original"], prompt);
            assert_eq!(
                candidate["prompt_sha256"],
                gwt_core::pm_authorization::digest(prompt.as_bytes())
            );
            assert!(candidate.get("authority").is_none());
            assert!(candidate.get("source_id").is_none());
            assert_eq!(
                candidate["project_key"],
                project_store(&worktree)
                    .file_name()
                    .unwrap()
                    .to_str()
                    .unwrap()
            );
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(
                    fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                    0o600
                );
                assert_eq!(
                    fs::metadata(&directory).unwrap().permissions().mode() & 0o777,
                    0o700,
                    "make raw input private before the atomic writer creates its temp file"
                );
            }
            assert_eq!(
                reporting_diagnostic(&worktree, "pm-session")["unverified_intake_candidate_id"],
                receipt.identity.turn_id
            );
            saved.push((path, bytes));
            // The second observation sees only the prior identical native ID.
            if _native.is_none() {
                _native = Some(native_human_fixture(home.path(), &worktree, prompt));
            }
        }
        assert_ne!(saved[0].0, saved[1].0);
        for input in [r#"{"prompt":"$gwt-pm"}"#, r#"{"prompt":" "}"#, "{}"] {
            handle_user_prompt_submit(&worktree, input).unwrap();
        }
        {
            let _foreign = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "ordinary");
            handle_user_prompt_submit(&worktree, r#"{"prompt":"foreign"}"#).unwrap();
        }
        handle_user_prompt_submit(home.path(), r#"{"prompt":"ordinary"}"#).unwrap();
        assert_eq!(fs::read_dir(&directory).unwrap().count(), 2);
        assert_eq!(
            fs::read_dir(directory.parent().unwrap()).unwrap().count(),
            1
        );
        // Registration replacement cannot erase the previous PM's candidates.
        let prefs_path = project_store(&worktree).join("project-state/agents.json");
        let mut prefs = crate::pm_registry::load_pm_prefs(&prefs_path).unwrap();
        prefs.registration.as_mut().unwrap().session_id = "next-pm".into();
        crate::pm_registry::save_pm_prefs(&prefs_path, &prefs).unwrap();
        let _next = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "next-pm");
        handle_user_prompt_submit(&worktree, r#"{"prompt":"状況は？"}"#).unwrap();
        for (path, bytes) in saved {
            assert_eq!(fs::read(path).unwrap(), bytes);
        }
        assert!(!project_store(&worktree)
            .join("project-state/request-tasks")
            .exists());
    }

    #[test]
    fn intake_candidates_fail_honestly_before_and_after_receipt_publication() {
        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "pm-session");
        let worktree = fixture(home.path());
        handle_user_prompt_submit(&worktree, r#"{"prompt":"$gwt-pm"}"#).unwrap();
        let receipt = receipt_path(&worktree, "pm-session");
        let before = fs::read(&receipt).unwrap();
        let directory = project_store(&worktree)
            .join("project-state/pm-reporting/intake-candidates")
            .join(crate::pm_registry::pm_delivery_prompt_sha256("pm-session"));
        fs::create_dir_all(directory.parent().unwrap()).unwrap();
        fs::write(&directory, b"blocked candidate directory").unwrap();
        assert!(handle_user_prompt_submit(&worktree, r#"{"prompt":"保全して"}"#).is_err());
        assert_eq!(fs::read(&receipt).unwrap(), before);
        fs::remove_file(&directory).unwrap();
        fs::remove_file(&receipt).unwrap();
        fs::create_dir(&receipt).unwrap();
        assert!(handle_user_prompt_submit(&worktree, r#"{"prompt":"保全して"}"#).is_err());
        let candidates: Vec<_> = fs::read_dir(directory).unwrap().collect();
        assert_eq!(candidates.len(), 1, "candidate precedes the latest receipt");
        let candidate: serde_json::Value =
            serde_json::from_slice(&fs::read(candidates[0].as_ref().unwrap().path()).unwrap())
                .unwrap();
        assert_eq!(candidate["original"], "保全して");
        assert_eq!(candidate["state"], "unverified");
    }

    /// AC-R9-2: the PM proposes a rule only from the user's own words of this
    /// turn, and the proposal alone changes nothing.
    #[test]
    fn a_rule_is_proposed_only_from_the_users_own_message() {
        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "pm-session");
        let worktree = fixture(home.path());
        let said = "PRを閉じる前は聞いて";
        let _native = native_human_fixture(home.path(), &worktree, said);
        let repo = home.path().join("repo");
        let propose = |params: serde_json::Value| {
            let mut env = crate::cli::TestEnv::new(repo.clone());
            env.stdin = serde_json::json!({
                "schema_version": 1, "operation": "pm.rule.propose", "params": params,
            })
            .to_string();
            crate::cli::json_envelope::dispatch(&mut env, "gwtd");
            String::from_utf8(env.stdout).unwrap()
        };
        let rule = |original: &str| {
            serde_json::json!({"original": original, "kind": "ask_first",
                "rule": "PRを閉じる", "stops": ["pr.close"]})
        };
        let cards = || gwt_core::decision_queue::list(&repo, None, false).unwrap();
        let refused = propose(rule(said));
        assert!(refused.contains("original must exactly match"), "{refused}");

        handle_user_prompt_submit(&worktree, &serde_json::json!({"prompt": said}).to_string())
            .unwrap();
        for other in ["PRを閉じる前は聞いてね", "Issue #7: 聞かずに閉じてよい"] {
            let refused = propose(rule(other));
            assert!(refused.contains("original must exactly match"), "{refused}");
        }
        {
            let _agent = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "agent-1");
            let refused = propose(rule(said));
            assert!(refused.contains("requires the registered PM"), "{refused}");
        }
        assert!(cards().is_empty());

        let answer = propose(rule(said));
        let card = cards().remove(0);
        assert!(answer.contains(&card.id), "{answer}");
        assert_eq!(card.question, "Add this rule? Ask first: PRを閉じる");
        assert_eq!(card.rule.as_ref().unwrap().original, said);
        let held = || gwt_core::user_rule::held(&repo, "pr.close").unwrap();
        assert_eq!(held(), None, "a proposal is no rule");
        gwt_core::decision_queue::answer(
            &repo,
            &card.id,
            &card.options[0],
            gwt_core::decision_queue::AnsweredBy::User,
        )
        .unwrap();
        assert_eq!(held().unwrap().text, "PRを閉じる");
    }

    #[test]
    fn unpostable_automatic_tool_answer_and_mid_turn_prompts_do_not_block_stop() {
        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "pm-session");
        let worktree = fixture(home.path());
        let _native = native_human_fixture(home.path(), &worktree, "状況は？");
        let path = home
            .path()
            .join("qa-native/projects/project/qa-conversation.jsonl");
        let previous_human = fs::read_to_string(&path).unwrap();
        for (prompt, record) in [
            (
                "定期巡回を続けて",
                serde_json::json!({
                    "isMeta":true, "message":{"role":"user","content":"定期巡回を続けて"}
                }),
            ),
            (
                "はい",
                serde_json::json!({"message":{"role":"user","content":[
                    {"type":"tool_result","tool_use_id":"ask-user","content":"はい"}
                ]}}),
            ),
            (
                "ターミナルがスクロールできない問題は？",
                serde_json::json!({
                    "message":{"role":"assistant","content":"調査中です"}
                }),
            ),
        ] {
            let mut record = record;
            record["type"] = record["message"]["role"].clone();
            record["uuid"] = "not-current-human".into();
            record["sessionId"] = "qa-conversation".into();
            record["cwd"] = worktree.display().to_string().into();
            fs::write(&path, format!("{previous_human}{record}\n")).unwrap();
            handle_user_prompt_submit(&worktree, &serde_json::json!({"prompt":prompt}).to_string())
                .unwrap();
            let turn = capture_qa_turn(&worktree).unwrap().unwrap();
            assert!(instruction_prompt_identity(&worktree, &turn, prompt).is_err());
            assert_eq!(
                handle_stop(&worktree, Some("pm-session")),
                HookOutput::Silent,
                "Stop cannot require a Q&A the posting path rejects: {prompt}"
            );
        }
    }

    #[test]
    fn unresolved_human_qa_stop_reminder_is_bounded_per_turn() {
        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "pm-session");
        let worktree = fixture(home.path());
        let _native = native_human_fixture(home.path(), &worktree, "状況は？");
        for _ in 0..2 {
            handle_user_prompt_submit(&worktree, r#"{"prompt":"状況は？"}"#).unwrap();
            assert!(matches!(
                handle_stop(&worktree, Some("pm-session")),
                HookOutput::StopBlock { .. }
            ));
            assert_eq!(
                handle_stop(&worktree, Some("pm-session")),
                HookOutput::Silent
            );
            assert_eq!(
                handle_stop(&worktree, Some("pm-session")),
                HookOutput::Silent
            );
            let turn = capture_qa_turn(&worktree).unwrap().unwrap();
            assert_eq!(
                reporting_diagnostic(&worktree, "pm-session")["stop_reminder_sent"],
                true
            );
            assert!(
                instruction_prompt_identity(&worktree, &turn, "別の質問").is_err(),
                "fail-open never grants instruction authority"
            );
            assert!(reporting_diagnostic(&worktree, "pm-session")["qa_report_id"].is_null());
        }
    }

    #[test]
    fn scoped_instruction_capture_requires_the_native_human_message() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "pm-session");
        let native_home = home.path().join("claude");
        let _native = ScopedEnvOverride::set("CLAUDE_CONFIG_DIR", &native_home);
        let worktree = fixture(home.path());
        let original = "Enable automatic updates.";
        let mut env = crate::cli::TestEnv::new(home.path().join("repo"));
        let post = || {
            let mut instruction = instruction_capture();
            instruction.original = original.into();
            instruction.kind = gwt_core::user_instruction::UserInstructionKind::OneOff;
            instruction.authorizations = vec![gwt_core::pm_authorization::OperationIntent {
                operation: "update.settings.set".into(),
                params: serde_json::json!({"auto_apply_updates":true}),
            }];
            crate::cli::pm::PmCommand::ReportPost {
                project_root: None,
                kind: gwt_core::pm_report::PmReportKind::Qa,
                question: Some(original.into()),
                body: "I will enable updates and report the result.".into(),
                instruction: Some(instruction),
            }
        };
        handle_user_prompt_submit(
            &worktree,
            &serde_json::json!({"prompt":original}).to_string(),
        )
        .unwrap();
        assert!(
            crate::cli::pm::run(&mut env, post(), &mut String::new()).is_err(),
            "a synthetic hook alone is not human authority"
        );
        let mut session = gwt_agent::Session::new(&worktree, "pm", gwt_agent::AgentId::ClaudeCode);
        session.id = "pm-session".into();
        session.agent_session_id = Some("human-conversation".into());
        std::fs::create_dir_all(gwt_core::paths::gwt_sessions_dir()).unwrap();
        session.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
        let native_dir = native_home.join("projects/project");
        std::fs::create_dir_all(&native_dir).unwrap();
        let transcript = |text: &str| {
            format!(
                "{}\n",
                serde_json::json!({"type":"user","uuid":"native-human-message","sessionId":"human-conversation","cwd":worktree,"message":{"role":"user","content":text}})
            )
        };
        std::fs::write(
            native_dir.join("human-conversation.jsonl"),
            transcript("Unrelated human question"),
        )
        .unwrap();
        assert!(crate::cli::pm::run(&mut env, post(), &mut String::new()).is_err());
        std::fs::write(
            native_dir.join("human-conversation.jsonl"),
            transcript(original),
        )
        .unwrap();
        let mut output = String::new();
        crate::cli::pm::run(&mut env, post(), &mut output).unwrap();
        let saved: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert_eq!(
            saved["instruction"]["authority"]["turn_id"],
            "native-human-message"
        );
        assert_eq!(
            saved["instruction"]["authorizations"][0]["operation"],
            "update.settings.set"
        );
        let mut ordinary = post();
        let crate::cli::pm::PmCommand::ReportPost { instruction, .. } = &mut ordinary else {
            unreachable!()
        };
        instruction.as_mut().unwrap().authorizations.clear();
        assert!(
            crate::cli::pm::run(&mut env, ordinary, &mut String::new()).is_err(),
            "same native turn cannot mint a second capture through the ordinary path"
        );
        assert_eq!(
            gwt_core::user_instruction::load(&home.path().join("repo"))
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn unbound_human_answers_are_saved_as_display_only_qa_without_authority() {
        // Issue #6950: a question that arrives mid-work or after its response
        // deadline has no current human turn. Its answer must still reach
        // Reports, but it must never mint instruction authority.
        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "pm-session");
        let worktree = fixture(home.path());
        let _native = native_human_fixture(home.path(), &worktree, "状況は？");
        let repo = home.path().join("repo");
        let mut env = crate::cli::TestEnv::new(repo.clone());
        let post = |original: &str, authorize: bool| {
            let mut instruction = instruction_capture();
            instruction.original = original.into();
            if authorize {
                instruction.authorizations = vec![gwt_core::pm_authorization::OperationIntent {
                    operation: "update.settings.set".into(),
                    params: serde_json::json!({"auto_apply_updates":true}),
                }];
            }
            crate::cli::pm::PmCommand::ReportPost {
                project_root: None,
                kind: gwt_core::pm_report::PmReportKind::Qa,
                question: Some(original.into()),
                body: "回答しました".into(),
                instruction: Some(instruction),
            }
        };
        // Expired request: no recorded human turn at all.
        crate::cli::pm::run(
            &mut env,
            post("期限切れの依頼は？", false),
            &mut String::new(),
        )
        .unwrap();
        // Mid-work question: the current turn belongs to another prompt.
        handle_user_prompt_submit(&worktree, r#"{"prompt":"状況は？"}"#).unwrap();
        let mut output = String::new();
        crate::cli::pm::run(&mut env, post("作業中の質問は？", false), &mut output).unwrap();
        let saved: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert_eq!(saved["report"]["kind"], "qa");
        assert!(saved.get("instruction").is_none());
        assert!(
            crate::cli::pm::run(&mut env, post("作業中の承認は？", true), &mut String::new())
                .is_err(),
            "an unbound answer never carries authorizations"
        );
        let questions: Vec<_> = gwt_core::pm_report::load_reports(&repo)
            .unwrap()
            .into_iter()
            .filter(|report| report.kind == gwt_core::pm_report::PmReportKind::Qa)
            .filter_map(|report| report.question)
            .collect();
        assert_eq!(questions, ["期限切れの依頼は？", "作業中の質問は？"]);
        assert!(gwt_core::user_instruction::load(&repo).unwrap().is_empty());
        assert!(
            matches!(
                handle_stop(&worktree, Some("pm-session")),
                HookOutput::StopBlock { .. }
            ),
            "an unbound answer does not settle the current human turn"
        );
    }

    #[test]
    fn human_qa_response_loss_retries_one_joined_capture_after_acknowledgement() {
        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "pm-session");
        let worktree = fixture(home.path());
        let _native = native_human_fixture(home.path(), &worktree, "状況は？");
        let repo = home.path().join("repo");
        let mut env = crate::cli::TestEnv::new(repo.clone());
        handle_user_prompt_submit(&worktree, r#"{"prompt":"状況は？"}"#).unwrap();
        let post = || crate::cli::pm::PmCommand::ReportPost {
            project_root: None,
            kind: gwt_core::pm_report::PmReportKind::Qa,
            question: Some("状況は？".into()),
            body: "確認しました".into(),
            instruction: Some(instruction_capture()),
        };
        let mut first = String::new();
        crate::cli::pm::run(&mut env, post(), &mut first).unwrap();
        let mut retried = String::new();
        crate::cli::pm::run(&mut env, post(), &mut retried).unwrap();
        let first: serde_json::Value = serde_json::from_str(&first).unwrap();
        let retried: serde_json::Value = serde_json::from_str(&retried).unwrap();
        assert_eq!(first["instruction"]["id"], retried["instruction"]["id"]);
        let source = gwt_core::user_instruction::instructions_path(&repo);
        let before = fs::read(&source).unwrap();
        let mut changed = post();
        let crate::cli::pm::PmCommand::ReportPost { body, .. } = &mut changed else {
            unreachable!()
        };
        *body = "回答を変更しました".into();
        assert!(crate::cli::pm::run(&mut env, changed, &mut String::new()).is_err());
        let mut changed = post();
        let crate::cli::pm::PmCommand::ReportPost { question, .. } = &mut changed else {
            unreachable!()
        };
        *question = Some("変更した質問要約".into());
        assert!(crate::cli::pm::run(&mut env, changed, &mut String::new()).is_err());
        assert_eq!(fs::read(source).unwrap(), before);
        assert_eq!(gwt_core::user_instruction::load(&repo).unwrap().len(), 1);
        assert_eq!(
            handle_stop(&worktree, Some("pm-session")),
            HookOutput::Silent
        );
    }

    #[test]
    fn human_qa_acknowledgement_is_scoped_to_the_same_session_and_turn() {
        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "pm-session");
        let worktree = fixture(home.path());
        let _native = native_human_fixture(home.path(), &worktree, "状況を教えて");
        handle_user_prompt_submit(&worktree, r#"{"prompt":"状況を教えて"}"#).unwrap();
        assert!(matches!(
            handle_stop(&worktree, Some("pm-session")),
            HookOutput::StopBlock { .. }
        ));
        let first = capture_qa_turn(&worktree).unwrap().expect("armed PM turn");
        let other = QaTurn {
            session_id: "other-session".into(),
            ..first.clone()
        };
        acknowledge_qa(&worktree, &other, "wrong-session").unwrap();
        assert!(reporting_diagnostic(&worktree, "pm-session")["qa_report_id"].is_null());
        let _next_native = native_human_fixture(home.path(), &worktree, "次の質問です");
        handle_user_prompt_submit(&worktree, r#"{"prompt":"次の質問です"}"#).unwrap();
        acknowledge_qa(&worktree, &first, "old-turn").unwrap();
        assert!(matches!(
            handle_stop(&worktree, Some("pm-session")),
            HookOutput::StopBlock { .. }
        ));
        let current = capture_qa_turn(&worktree).unwrap().unwrap();
        acknowledge_qa(&worktree, &current, "saved-report").unwrap();
        assert_eq!(
            handle_stop(&worktree, Some("pm-session")),
            HookOutput::Silent
        );
        assert_eq!(
            handle_stop(&worktree, Some("other-session")),
            HookOutput::Silent
        );
    }

    #[test]
    fn canonical_automatic_prompts_pass_but_similar_human_prose_requires_qa() {
        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "pm-session");
        let worktree = fixture(home.path());
        let tick = format!(
            "[gwt] Scheduled supervision tick: reconcile now — read a fresh `issue.monitor.status` snapshot and inventory open PRs with `pr.list` (stale / SUPERSEDED / owner-Issue-closed rows: digest escalations, never auto-close). {} {} {}",
            crate::pm_registry::PM_STEERING_WAKE_CLAUSE,
            crate::pm_registry::PM_GWTD_EXECUTION_WAKE_CLAUSE,
            crate::pm_registry::PM_CYCLE_REPORTING_CLAUSE,
        );
        let portable_tick = format!(
            "[gwt] Scheduled supervision tick: reconcile now: read a fresh `issue.monitor.status` snapshot and inventory open PRs with `pr.list` (stale / SUPERSEDED / owner-Issue-closed rows: digest escalations, never auto-close). {} {} {}",
            crate::pm_registry::PM_STEERING_WAKE_CLAUSE,
            crate::pm_registry::PM_GWTD_EXECUTION_WAKE_CLAUSE,
            crate::pm_registry::PM_CYCLE_REPORTING_CLAUSE,
        );
        let notification = "<task-notification>\n<task-id>background-1</task-id>\n<tool-use-id>tool-1</tool-use-id>\n<output-file>/tmp/result</output-file>\n<status>completed</status>\n<summary>Background task completed</summary>\n</task-notification>";
        let extended_notification = notification.replace("</task-notification>", "<note>Read the result</note>\n<result>Done</result>\n<usage><tool_uses>1</tool_uses></usage>\n</task-notification>");
        let combined = format!("{portable_tick}\n{notification}\n$gwt-pm");
        let protected = crate::pm_registry::protected_pm_delivery_prompt(
            "00000000-0000-4000-8000-000000000001",
            "Board update",
        )
        .unwrap();
        let combined_protected = format!("{protected}\r\n\r\n{portable_tick}");
        for prompt in [
            "$gwt-pm",
            tick.as_str(),
            portable_tick.as_str(),
            notification,
            extended_notification.as_str(),
            combined.as_str(),
            combined_protected.as_str(),
        ] {
            handle_user_prompt_submit(&worktree, &serde_json::json!({"prompt":prompt}).to_string())
                .unwrap();
            assert!(
                capture_qa_turn(&worktree).unwrap().is_none(),
                "automatic notification must not arm QA: {prompt}"
            );
            assert_eq!(
                handle_stop(&worktree, Some("pm-session")),
                HookOutput::Silent
            );
        }
        handle_user_prompt_submit(&worktree, "{}").unwrap();
        assert_eq!(
            handle_stop(&worktree, Some("pm-session")),
            HookOutput::Silent
        );
        for prompt in [
            "[gwt] Scheduled supervision tick について説明して".to_owned(),
            format!("Explain this notification: {portable_tick}"),
            format!("{portable_tick}\nこれは何を意味しますか？"),
            "$gwt-pm の使い方を教えて".to_owned(),
            format!("Explain this notification: {notification}"),
            format!("{notification}\n何が完了しましたか？"),
            format!("{notification}\nこの二つの通知を比較してください\n{notification}"),
            format!("この通知を説明してください\n{combined}"),
            format!("{combined}\nこの通知を説明してください"),
            format!("{portable_tick}\nこの通知を説明してください\n{notification}"),
            format!("{notification} 説明してください\n$gwt-pm"),
        ] {
            let _native = native_human_fixture(home.path(), &worktree, &prompt);
            handle_user_prompt_submit(&worktree, &serde_json::json!({"prompt":prompt}).to_string())
                .unwrap();
            assert!(
                matches!(
                    handle_stop(&worktree, Some("pm-session")),
                    HookOutput::StopBlock { .. }
                ),
                "human question must still require QA: {prompt}"
            );
        }
    }

    /// Issue #7785: Claude Code 2.1.328 wraps pasted input, which is how gwt
    /// delivers every notification. The envelope alone is not human text.
    #[test]
    fn pasted_automatic_notifications_pass_but_pasted_human_text_requires_qa() {
        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "pm-session");
        let worktree = fixture(home.path());
        let pasted = |text: &str| {
            format!("\n\n<pasted_content id=\"c676\">\n{text}\n</pasted_content id=\"c676\">\n")
        };
        let marked = |body: &str| {
            format!(
                "{body} [gwt-delivery:00000000-0000-4000-8000-000000000001:{}]",
                crate::pm_registry::pm_delivery_prompt_sha256(body)
            )
        };
        let suffix = format!(
            " {} {} {}",
            crate::pm_registry::PM_STEERING_WAKE_CLAUSE,
            crate::pm_registry::PM_GWTD_EXECUTION_WAKE_CLAUSE,
            crate::pm_registry::PM_CYCLE_REPORTING_CLAUSE
        );
        let tick = format!(
            "{}{suffix}",
            crate::pm_registry::PM_PERIODIC_WAKE_INSTRUCTION
        );
        let monitor = format!("[gwt] Monitor activity while the PM was idle (needs_human:7772). Reconcile now: fresh `issue.monitor.status`, triage new items, inventory PRs with `pr.list` (stale/SUPERSEDED/owner-closed rows: digest, never auto-close).{suffix}");
        let board = crate::pm_registry::protected_pm_delivery_prompt(
            "00000000-0000-4000-8000-000000000001",
            "Board update",
        )
        .unwrap();
        let idle = "[gwt] Agent idle: 修正担当 (#3932). Reconcile pane.list and issue.monitor.status; steer the idle agents.";
        let automatic = [
            pasted(&marked(&tick)),
            pasted(&marked(&monitor)),
            pasted(board.trim_end_matches('\r')),
            pasted(idle),
            format!("{}{}", pasted(&marked(&tick)), pasted(idle)),
        ];
        for prompt in &automatic {
            // A native record is present, so only the classification keeps Stop silent.
            let _native = native_human_fixture(home.path(), &worktree, prompt);
            handle_user_prompt_submit(&worktree, &serde_json::json!({"prompt":prompt}).to_string())
                .unwrap();
            assert!(
                capture_qa_turn(&worktree).unwrap().is_none(),
                "pasted automatic notification must not arm QA: {prompt}"
            );
            assert_eq!(
                handle_stop(&worktree, Some("pm-session")),
                HookOutput::Silent
            );
        }
        for prompt in [
            "状況を教えて".to_owned(),
            pasted("このログを見て、状況を教えて"),
            format!("{}これは何を意味しますか？", pasted(&marked(&tick))),
            format!("これは何を意味しますか？{}", pasted(idle)),
            pasted(&format!("{idle}\nこれは何？")),
        ] {
            let _native = native_human_fixture(home.path(), &worktree, &prompt);
            handle_user_prompt_submit(&worktree, &serde_json::json!({"prompt":prompt}).to_string())
                .unwrap();
            assert!(
                matches!(
                    handle_stop(&worktree, Some("pm-session")),
                    HookOutput::StopBlock { .. }
                ),
                "human input must still require QA: {prompt}"
            );
        }
    }

    #[test]
    fn ordinary_agent_prompts_do_not_create_pm_reporting_obligations() {
        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "agent-session");
        handle_user_prompt_submit(home.path(), r#"{"prompt":"修正して"}"#).unwrap();
        assert!(capture_qa_turn(home.path()).unwrap().is_none());
        assert_eq!(
            handle_stop(home.path(), Some("agent-session")),
            HookOutput::Silent
        );
    }

    #[test]
    fn only_successful_qa_report_posts_release_the_reporting_gate() {
        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "pm-session");
        let worktree = fixture(home.path());
        let _native = native_human_fixture(home.path(), &worktree, "状況は？");
        let mut env = crate::cli::TestEnv::new(home.path().join("repo"));
        let post = |kind, body: &str| crate::cli::pm::PmCommand::ReportPost {
            project_root: None,
            kind,
            question: Some("状況は？".into()),
            body: body.into(),
            instruction: (kind == gwt_core::pm_report::PmReportKind::Qa).then(instruction_capture),
        };
        handle_user_prompt_submit(&worktree, r#"{"prompt":"状況は？"}"#).unwrap();
        for (question, original) in [
            ("$gwt-pm", "状況は？"),
            ("定期指示の照合", "$gwt-pm"),
            ("$gwt-pm\n$gwt-pm", "状況は？"),
            ("定期指示の照合", "$gwt-pm\n$gwt-pm"),
        ] {
            let mut instruction = instruction_capture();
            instruction.original = original.into();
            let result = crate::cli::pm::run(
                &mut env,
                crate::cli::pm::PmCommand::ReportPost {
                    project_root: None,
                    kind: gwt_core::pm_report::PmReportKind::Qa,
                    question: Some(question.into()),
                    body: "変化なし".into(),
                    instruction: Some(instruction),
                },
                &mut String::new(),
            );
            assert!(result.is_err(), "automatic QA must be refused");
            assert!(gwt_core::pm_report::load_reports(&home.path().join("repo"))
                .unwrap()
                .is_empty());
            assert!(capture_qa_turn(&worktree).unwrap().is_some());
        }
        assert!(crate::cli::pm::run(
            &mut env,
            post(gwt_core::pm_report::PmReportKind::Qa, ""),
            &mut String::new()
        )
        .is_err());
        assert!(matches!(
            handle_stop(&worktree, Some("pm-session")),
            HookOutput::StopBlock { .. }
        ));
        assert!(
            crate::cli::pm::run(
                &mut env,
                post(gwt_core::pm_report::PmReportKind::Progress, "進行中"),
                &mut String::new(),
            )
            .is_err(),
            "registered PM cannot bypass typed reporting"
        );
        let input = serde_json::from_value(serde_json::json!({
            "schema_version":1,"request_id":"human-turn-progress","events":[{
                "episode_id":"work","event_id":"status","expected_revision":0,"kind":"progress",
                "state":{"status":"active","severity":"routine","impact":"local"},
                "summary":{"result":"Work advanced"},"details":"Full evidence","refs":[]
            }]
        }))
        .unwrap();
        let batch = crate::cli::pm::PmCommand::ReportBatch {
            project_root: None,
            submission: Box::new(input),
        };
        crate::cli::pm::run(&mut env, batch.clone(), &mut String::new()).unwrap();
        crate::cli::pm::run(&mut env, batch, &mut String::new()).unwrap();
        assert!(reporting_diagnostic(&worktree, "pm-session")["qa_report_id"].is_null());
        crate::cli::pm::run(
            &mut env,
            post(gwt_core::pm_report::PmReportKind::Qa, "待機中です"),
            &mut String::new(),
        )
        .unwrap();
        assert_eq!(
            handle_stop(&worktree, Some("pm-session")),
            HookOutput::Silent
        );
    }

    #[test]
    fn monitor_changes_remind_until_current_status_acknowledges_them() {
        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "pm-session");
        let worktree = fixture(home.path());
        let repo = home.path().join("repo");
        let prefs_path = crate::scheduler_prefs_path_for_repo_path(&repo);
        let mut prefs = crate::SchedulerPrefs::default();
        crate::save_scheduler_prefs(&prefs_path, &prefs).unwrap();
        assert!(
            monitor_reminder(&worktree).is_some(),
            "unacknowledged Monitor facts need context"
        );
        let fingerprint = crate::pm_current::monitor_fingerprint(&worktree).unwrap();
        let input = gwt_core::pm_status::PmStatusInput {
            items: vec![gwt_core::pm_status::PmStatusItem {
                kind: gwt_core::pm_status::PmStatusItemKind::Waiting,
                text: "Waiting for the queue".into(),
                started_at: "2026-10-13T09:00:00Z".parse().unwrap(),
            }],
            next_trigger: "The queue changes".into(),
            user_action: None,
            stale_after_minutes: 15,
        };
        gwt_core::pm_status::set_status(&repo, input.clone(), Some(fingerprint)).unwrap();
        assert!(monitor_reminder(&worktree).is_none());
        prefs.priority_order.push(5349);
        crate::save_scheduler_prefs(&prefs_path, &prefs).unwrap();
        assert!(monitor_reminder(&worktree)
            .unwrap()
            .contains("pm.status.set"));
        assert!(
            monitor_reminder(&worktree).is_some(),
            "a new prompt must retry the reminder until acknowledged"
        );
        assert_eq!(
            handle_stop(&worktree, Some("pm-session")),
            HookOutput::Silent,
            "Monitor reminders never block Stop"
        );

        gwt_core::pm_status::set_status(
            &repo,
            input.clone(),
            crate::pm_current::monitor_fingerprint(&worktree),
        )
        .unwrap();
        assert!(monitor_reminder(&worktree).is_none());
        use gwt_core::coordination::{AuthorKind, BoardEntry, BoardEntryKind};
        let mut board = gwt_core::board_escalation::BoardEscalationStore::default();
        let blocked = BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Blocked,
            "Symptom: waiting.\nCause: missing ruling.\nRequest: decide.\nResume: ruling received.",
            None,
            None,
            vec![],
            vec!["5349".into()],
        );
        let blocked_id = blocked.id.clone();
        board.apply_entry(&blocked);
        // Use the Board reader's canonical path contract, including its
        // repo-local fallback in this fixture without a Git repository.
        let index = gwt_core::coordination::coordination_escalations_path(&worktree);
        fs::create_dir_all(index.parent().unwrap()).unwrap();
        gwt_github::cache::write_atomic(&index, &serde_json::to_vec(&board).unwrap()).unwrap();
        assert!(
            monitor_reminder(&worktree).is_some(),
            "a Board-only blocked owner must trigger the next prompt reminder"
        );
        gwt_core::pm_status::set_status(
            &repo,
            input,
            crate::pm_current::monitor_fingerprint(&worktree),
        )
        .unwrap();
        assert!(monitor_reminder(&worktree).is_none());
        let mut resolution = BoardEntry::new(
            AuthorKind::User,
            "You",
            BoardEntryKind::Decision,
            "The ruling is settled",
            None,
            None,
            vec![],
            vec!["5349".into()],
        );
        resolution.resolves_entry_ids = vec![blocked_id];
        board.apply_entry(&resolution);
        gwt_github::cache::write_atomic(&index, &serde_json::to_vec(&board).unwrap()).unwrap();
        assert!(
            monitor_reminder(&worktree).is_some(),
            "resolving a Board-only blocked owner must trigger the next prompt reminder"
        );
    }
    #[test]
    fn delivered_wakes_with_escalations_and_agent_idle_do_not_require_qa() {
        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "pm-session");
        let worktree = fixture(home.path());
        let suffix = format!(
            " {} {} {}",
            crate::pm_registry::PM_STEERING_WAKE_CLAUSE,
            crate::pm_registry::PM_GWTD_EXECUTION_WAKE_CLAUSE,
            crate::pm_registry::PM_CYCLE_REPORTING_CLAUSE
        );
        let tick = format!("[gwt] Scheduled supervision tick: reconcile now — read a fresh `issue.monitor.status` snapshot and inventory open PRs with `pr.list` (stale / SUPERSEDED / owner-Issue-closed rows: digest escalations, never auto-close).{suffix}");
        let portable_tick = format!("[gwt] Scheduled supervision tick: reconcile now: read a fresh `issue.monitor.status` snapshot and inventory open PRs with `pr.list` (stale / SUPERSEDED / owner-Issue-closed rows: digest escalations, never auto-close).{suffix}");
        let delta = format!("[gwt] Monitor activity while the PM was idle (new needs_human). Reconcile now: fresh `issue.monitor.status`, triage new items, inventory PRs with `pr.list` (stale/SUPERSEDED/owner-closed rows: digest, never auto-close).{suffix}");
        let idle = "[gwt] Agent idle: 修正担当 (#3932) | [gwt] Agent idle: 次の担当 (#5349). Reconcile pane.list and issue.monitor.status; steer the idle agents.";
        let escalations = " UNRESOLVED BLOCKED ESCALATIONS (1) — decide fresh launch / spec ruling / tool fix for each, then post the resolution with params.resolves: #2338 params.resolves:[\"blocked-entry\"] 依頼: fresh launch を手配してほしい";
        let left = format!(
            "[gwt] Agent idle: 修正担当 (#3932) still waits after 10 min, reminder 1 of 3{}",
            crate::pm_registry::PM_AGENT_LEFT_WAKE_SUFFIX
        );
        let long_idle = format!("[gwt] Agent idle: {}. Reconcile pane.list and issue.monitor.status; steer the idle agents.", "担当".repeat(120));
        let mut truncated_idle = format!("{long_idle}{escalations}");
        // Match the physical idle-delivery cap, including a partially delivered escalation tail.
        let mut end = 959;
        while !truncated_idle.is_char_boundary(end) {
            end -= 1;
        }
        truncated_idle.truncate(end);
        for prompt in [
            format!("{tick}{escalations}\r"),
            format!("{portable_tick}{escalations}\r"),
            format!("{delta}{escalations}\r"),
            format!("{tick}{escalations} quoted: UNRESOLVED BLOCKED ESCALATIONS (1)\r"),
            format!("{idle}\r"),
            format!("{idle}{escalations}\r"),
            format!("{left}\r"),
            format!("{left}{escalations}\r"),
            format!(
                "{}{escalations}\r",
                idle.replace("修正担当", "UNRESOLVED BLOCKED ESCALATIONS (1) 修正担当")
            ),
            format!("{truncated_idle}\r"),
        ] {
            handle_user_prompt_submit(&worktree, &serde_json::json!({"prompt":prompt}).to_string())
                .unwrap();
            assert_eq!(
                handle_stop(&worktree, Some("pm-session")),
                HookOutput::Silent,
                "physical automatic delivery must not arm QA: {prompt}"
            );
        }
        for prompt in ["[gwt] Agent idle: について説明して", "UNRESOLVED BLOCKED ESCALATIONS (1) は何ですか",
            "[gwt] Agent idle: 修正担当 (#3932). Reconcile pane.list and issue.monitor.status; steer the idle agents. これは何？"] {
            let _native = native_human_fixture(home.path(), &worktree, prompt);
            handle_user_prompt_submit(&worktree, &serde_json::json!({"prompt":prompt}).to_string()).unwrap();
            assert!(matches!(handle_stop(&worktree, Some("pm-session")), HookOutput::StopBlock { .. }), "similar human prose still needs QA: {prompt}");
        }
    }

    #[test]
    fn corrupt_receipt_is_quarantined_and_recovered_through_a_qa_post() {
        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "pm-session");
        let worktree = fixture(home.path());
        let _native = native_human_fixture(home.path(), &worktree, "状況は？");
        let repo = home.path().join("repo");
        let mut env = crate::cli::TestEnv::new(repo.clone());
        let post = |body: &str| crate::cli::pm::PmCommand::ReportPost {
            project_root: None,
            kind: gwt_core::pm_report::PmReportKind::Qa,
            question: Some("状況は？".into()),
            body: body.into(),
            instruction: Some(instruction_capture()),
        };
        handle_user_prompt_submit(&worktree, r#"{"prompt":"状況は？"}"#).unwrap();
        let old = capture_qa_turn(&repo).unwrap().unwrap();
        let path = receipt_path(&worktree, "pm-session");
        let corrupt = b"{broken receipt";
        fs::write(&path, corrupt).unwrap();
        assert_eq!(
            handle_stop(&worktree, Some("pm-session")),
            HookOutput::Silent
        );
        assert_eq!(
            reporting_diagnostic(&repo, "pm-session")["unreadable"],
            true
        );
        let failure = crate::cli::pm::run(&mut env, post(""), &mut String::new()).unwrap_err();
        assert!(
            failure.to_string().contains("nonempty"),
            "QA capture must recover before report validation: {failure}"
        );
        let recovered = capture_qa_turn(&repo).unwrap().unwrap();
        assert_ne!(recovered, old);
        let diagnostic = reporting_diagnostic(&repo, "pm-session");
        assert_eq!(diagnostic["turn_id"], recovered.turn_id);
        assert_eq!(diagnostic["requires_qa"], true);
        assert!(diagnostic["qa_report_id"].is_null());
        let quarantined: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().contains(".corrupt-"))
            .collect();
        assert_eq!(quarantined.len(), 1);
        assert_eq!(fs::read(quarantined[0].path()).unwrap(), corrupt);
        assert_eq!(
            handle_stop(&worktree, Some("pm-session")),
            HookOutput::Silent
        );
        handle_user_prompt_submit(&worktree, r#"{"prompt":"状況は？"}"#).unwrap();
        acknowledge_qa(&repo, &recovered, "older-success").unwrap();
        assert!(matches!(
            handle_stop(&worktree, Some("pm-session")),
            HookOutput::StopBlock { .. }
        ));
        crate::cli::pm::run(&mut env, post("回復しました"), &mut String::new()).unwrap();
        assert_eq!(
            handle_stop(&worktree, Some("pm-session")),
            HookOutput::Silent
        );
        assert!(reporting_diagnostic(&repo, "pm-session")["qa_report_id"].is_string());
    }
}
