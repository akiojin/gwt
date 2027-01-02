//! Read-only, text-only projection of a PM's native conversation.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    time::SystemTime,
};

use gwt_agent::{AgentId, Session};
use gwt_core::timestamp::UtcTimestamp;
use gwt_core::usage::{detect_provider_limit_notice, UsageProvider};
use gwt_skills::pm_guidance::REPORTS_ONLY_RESPONSE;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PmConversationAvailability {
    Ready,
    Waiting,
    Unsupported,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PmConversationRole {
    User,
    Assistant,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PmConversationMessage {
    pub id: String,
    pub role: PmConversationRole,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_key: Option<String>,
    /// Who wrote it, when the role does not say. Home alone fills it in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<PmConversationAuthor>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PmConversationAuthor {
    /// The owner's words, passed on by the overall PM.
    OverallPm,
    /// What gwt wrote to an agent to start its work.
    Gwt,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PmConversationSnapshot {
    pub conversation_id: Option<String>,
    pub availability: PmConversationAvailability,
    #[serde(serialize_with = "serialize_messages")]
    pub messages: Vec<PmConversationMessage>,
    pub detail: Option<String>,
}

/// A bounded Home page and the preceding page, when a cursor was requested.
#[derive(Debug, Clone, Serialize)]
pub struct HomeConversationPage {
    #[serde(flatten)]
    pub latest: PmConversationSnapshot,
    #[serde(serialize_with = "serialize_messages")]
    pub older_messages: Vec<PmConversationMessage>,
    pub has_older: bool,
    /// The folded work between the messages of both pages. Only an agent's
    /// Session has any; a PM's conversation is words alone.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub work: Vec<SessionWork>,
    /// The question of an agent that waits for its answer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asking: Option<SessionAsking>,
}

impl HomeConversationPage {
    /// Every message the page has, oldest first.
    pub(crate) fn messages_mut(&mut self) -> impl Iterator<Item = &mut PmConversationMessage> {
        self.older_messages
            .iter_mut()
            .chain(self.latest.messages.iter_mut())
    }
}

// The transcript stays text-only. Project and both Home pages share the
// same wire projection, with typed Markdown only for assistant replies.
fn serialize_messages<S: serde::Serializer>(
    messages: &[PmConversationMessage],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    use crate::board_remote::markdown_tree::{markdown_to_tree, MarkdownBlock};

    #[derive(Serialize)]
    struct WireMessage<'a> {
        #[serde(flatten)]
        message: &'a PmConversationMessage,
        #[serde(skip_serializing_if = "Option::is_none")]
        text_tree: Option<Vec<MarkdownBlock>>,
    }

    serializer.collect_seq(
        messages.iter().map(|message| WireMessage {
            message,
            text_tree: (message.role == PmConversationRole::Assistant)
                .then(|| markdown_to_tree(&message.text)),
        }),
    )
}

pub(crate) mod broken_off;
mod claude;
mod codex;
mod failure_text;
pub(crate) mod recorded;
mod session;
pub use session::{
    SessionAsking, SessionQuestion, SessionQuestionOption, SessionStep, SessionStepKind,
    SessionStepName, SessionStepState, SessionWork, SessionWorkPage,
};

const MAX_RECORD_BYTES: u64 = 4 * 1024 * 1024;
const MAX_MESSAGES: usize = 200;
const MAX_TEXT_BYTES: usize = 2 * 1024 * 1024;

impl PmConversationSnapshot {
    fn empty(
        id: Option<&str>,
        availability: PmConversationAvailability,
        detail: Option<&str>,
    ) -> Self {
        Self {
            conversation_id: id.map(str::to_owned),
            availability,
            messages: Vec::new(),
            detail: detail.map(str::to_owned),
        }
    }
}

/// Reuses one PM's last native source and exposes bounded conversation pages.
#[derive(Default)]
pub struct PmConversationReader {
    cached: Option<CachedConversation>,
    /// Also reads the work between the words.
    with_work: bool,
    #[cfg(test)]
    processed_bytes: u64,
}

#[derive(Clone, PartialEq, Eq)]
struct ConversationKey {
    agent: AgentId,
    id: String,
    cwd: PathBuf,
    home: Option<PathBuf>,
}

impl ConversationKey {
    /// `with_work`: for an agent's Session. A PM on Grok Build keeps its
    /// terminal view, because its requests are taken in from the hooks.
    fn from_session(session: &Session, with_work: bool) -> Result<Self, PmConversationSnapshot> {
        let id = session.exact_resume_session_id();
        let supported = matches!(session.agent_id, AgentId::ClaudeCode | AgentId::Codex)
            || (with_work && session.agent_id == AgentId::GrokBuild)
            || (recorded::is_recorded(&session.agent_id)
                && recorded::directory(&session.worktree_path).is_some());
        if !supported || session.runtime_target != gwt_agent::LaunchRuntimeTarget::Host {
            return Err(PmConversationSnapshot::empty(
                id,
                PmConversationAvailability::Unsupported,
                Some("This session uses the terminal view."),
            ));
        }
        let Some(id) = id else {
            return Err(PmConversationSnapshot::empty(
                None,
                PmConversationAvailability::Waiting,
                None,
            ));
        };
        // Locators accept path fragments or filename matches. Only native IDs
        // can select a store; no client-supplied path crosses this boundary.
        if !recorded::is_plain_id(id) {
            return Err(PmConversationSnapshot::empty(
                Some(id),
                PmConversationAvailability::Unavailable,
                Some("Conversation identity is invalid."),
            ));
        }
        let home = match session.agent_id {
            AgentId::ClaudeCode => crate::account_homes::claude_session_home(session),
            AgentId::Codex => session
                .codex_auth_root
                .as_ref()
                .map(|root| root.path.clone())
                .or_else(gwt_core::usage::codex::codex_home),
            AgentId::GrokBuild => crate::account_homes::grok_session_home(session),
            _ => recorded::directory(&session.worktree_path),
        };
        Ok(Self {
            agent: session.agent_id.clone(),
            id: id.to_owned(),
            cwd: session.worktree_path.clone(),
            home,
        })
    }

    fn locate(&self) -> Option<PathBuf> {
        let home = self.home.as_deref()?;
        match self.agent {
            AgentId::ClaudeCode => gwt_core::usage::claude::transcript_for_session(home, &self.id),
            AgentId::Codex => gwt_core::usage::codex::rollout_for_session(home, &self.id),
            // Its summary names the worktree; the records name only the id.
            AgentId::GrokBuild => {
                use gwt_core::usage::grok::{
                    resumable_session_summary, GrokSessionStoreAvailability::Present,
                };
                match resumable_session_summary(home, &self.id, &self.cwd) {
                    Ok(Present(summary)) => Some(summary.with_file_name("updates.jsonl")),
                    _ => None,
                }
            }
            _ => Some(recorded::file(home, &self.id)).filter(|path| path.is_file()),
        }
    }

    fn unavailable(&self, detail: &'static str) -> PmConversationSnapshot {
        PmConversationSnapshot::empty(
            Some(&self.id),
            PmConversationAvailability::Unavailable,
            Some(detail),
        )
    }

    fn waiting(&self) -> PmConversationSnapshot {
        PmConversationSnapshot::empty(
            Some(&self.id),
            PmConversationAvailability::Waiting,
            Some("Waiting for the conversation store."),
        )
    }
}

#[derive(Clone, PartialEq, Eq)]
struct SourceStamp {
    len: u64,
    modified: Option<SystemTime>,
    created: Option<SystemTime>,
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
    /// Volume serial number and NTFS file index. Timestamps alone cannot
    /// distinguish a same-length replacement made within one clock tick.
    #[cfg(windows)]
    identity: Option<(u32, u64)>,
}

impl SourceStamp {
    fn from_file(
        #[cfg_attr(not(windows), allow(unused_variables))] file: &std::fs::File,
        metadata: &std::fs::Metadata,
    ) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Self {
            len: metadata.len(),
            modified: metadata.modified().ok(),
            created: metadata.created().ok(),
            #[cfg(unix)]
            device: metadata.dev(),
            #[cfg(unix)]
            inode: metadata.ino(),
            #[cfg(windows)]
            identity: windows_file_identity(file),
        }
    }

    fn replaced(&self, previous: &Self) -> bool {
        if self.created != previous.created {
            return true;
        }
        #[cfg(unix)]
        if self.device != previous.device || self.inode != previous.inode {
            return true;
        }
        #[cfg(windows)]
        if self.identity != previous.identity {
            return true;
        }
        false
    }
}

#[cfg(windows)]
fn windows_file_identity(file: &std::fs::File) -> Option<(u32, u64)> {
    use std::os::windows::io::AsRawHandle;

    #[repr(C)]
    #[derive(Default)]
    struct WindowsFileTime {
        low_date_time: u32,
        high_date_time: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct WindowsByHandleFileInformation {
        file_attributes: u32,
        creation_time: WindowsFileTime,
        last_access_time: WindowsFileTime,
        last_write_time: WindowsFileTime,
        volume_serial_number: u32,
        file_size_high: u32,
        file_size_low: u32,
        number_of_links: u32,
        file_index_high: u32,
        file_index_low: u32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandle(
            file: *mut std::ffi::c_void,
            information: *mut WindowsByHandleFileInformation,
        ) -> i32;
    }

    let mut information = WindowsByHandleFileInformation::default();
    // SAFETY: `file` owns a valid Windows handle for the duration of the call,
    // and `information` is writable storage matching the Win32 structure.
    let succeeded =
        unsafe { GetFileInformationByHandle(file.as_raw_handle().cast(), &mut information) };
    (succeeded != 0).then(|| {
        (
            information.volume_serial_number,
            (u64::from(information.file_index_high) << 32) | u64::from(information.file_index_low),
        )
    })
}

struct CachedConversation {
    key: ConversationKey,
    path: PathBuf,
    stamp: SourceStamp,
    offset: u64,
    snapshot: PmConversationSnapshot,
    heard: Heard,
    identity_seen: bool,
    skipped_records: bool,
    /// See [`PmConversationReader::was_broken_off`].
    broken_off: Option<bool>,
    work: Option<session::WorkLog>,
}

/// What was read so far, next to the messages themselves.
#[derive(Default)]
struct Heard {
    /// Where each message is.
    indices: HashMap<String, usize>,
    /// Where the words are that a PM said while it worked. The mark in the
    /// tool's own record tells them apart, never the words themselves
    /// (pm-conversation-home FR-073).
    meanwhile: HashSet<usize>,
    /// Where the failures are that Codex tells of apart from its messages. The
    /// chat shows them. To every other reader the turn still has no answer.
    failures: HashSet<usize>,
    /// Where the tool refused at a usage limit. gwt tells of the limit and its
    /// end by itself, so the chat does not (FR-075). Who takes the work over
    /// still reads why the one before ended.
    limits: HashSet<usize>,
    /// Where the newest turn begins: behind the last thing that was given to
    /// the PM. That is the words of a person, of gwt or of the tool, also those
    /// that no reader is shown.
    turn: usize,
}

/// Shown with a conversation that has a record gwt could not read, so that
/// what is missing is not taken for silence.
const SKIPPED_RECORDS_DETAIL: &str =
    "Some conversation records are too large or damaged, so they are not shown.";

/// What a reader of a conversation is shown.
#[derive(Clone, Copy)]
enum Shows {
    /// What the chat of a PM shows.
    Chat,
    /// For who looks for an answer: a turn that failed has none.
    Answers,
    /// For who takes the work over, also why the one before ended.
    Everything,
}

impl CachedConversation {
    fn page(&self, limit: usize, before: Option<&str>, shows: Shows) -> HomeConversationPage {
        if !self.identity_seen {
            return unavailable_page(
                self.key
                    .unavailable("Conversation identity has not been verified."),
            );
        }
        let all = &self.snapshot.messages;
        let messages: Vec<_> = all
            .iter()
            .enumerate()
            .filter(|(at, _)| {
                let heard = &self.heard;
                !match shows {
                    Shows::Chat => heard.meanwhile.contains(at) || heard.limits.contains(at),
                    Shows::Answers => heard.failures.contains(at),
                    Shows::Everything => false,
                }
            })
            .map(|(_, message)| message)
            .collect();
        let copied = |part: &[&PmConversationMessage]| part.iter().copied().cloned().collect();
        let latest = page_start(&messages, limit);
        let end = before.and_then(|id| messages.iter().position(|message| message.id == id));
        let start = end.map_or(latest, |end| page_start(&messages[..end], limit));
        let mut snapshot = PmConversationSnapshot {
            conversation_id: self.snapshot.conversation_id.clone(),
            availability: PmConversationAvailability::Ready,
            messages: copied(&messages[latest..]),
            detail: None,
        };
        if latest > 0 {
            snapshot.detail = Some("Showing the most recent conversation messages.".to_owned());
        }
        if self.skipped_records {
            snapshot.detail = Some(SKIPPED_RECORDS_DETAIL.to_owned());
        }
        HomeConversationPage {
            latest: snapshot,
            // A reader with work hears of no words said meanwhile, of no failure
            // and of no limit, so every place here is also a place among `all`.
            work: self.work.as_ref().map_or_else(Vec::new, |work| {
                debug_assert_eq!(messages.len(), all.len());
                work.entries(
                    all,
                    &[start..end.unwrap_or(start), latest..messages.len()],
                )
            }),
            asking: self.work.as_ref().and_then(|work| work.asking().cloned()),
            older_messages: end.map_or_else(Vec::new, |end| copied(&messages[start..end])),
            has_older: start > 0,
        }
    }
}

fn page_start(messages: &[&PmConversationMessage], limit: usize) -> usize {
    let mut bytes = 0;
    let selected = messages
        .iter()
        .rev()
        .take(limit)
        .enumerate()
        .take_while(|(index, message)| {
            let include = *index == 0 || bytes + message.text.len() <= MAX_TEXT_BYTES;
            bytes += message.text.len();
            include
        })
        .count();
    messages.len() - selected
}

fn unavailable_page(latest: PmConversationSnapshot) -> HomeConversationPage {
    HomeConversationPage {
        latest,
        older_messages: Vec::new(),
        has_older: false,
        work: Vec::new(),
        asking: None,
    }
}

/// The person reads what they wrote, not how the tool wrapped it. Every other
/// reader compares it with what a hook was given.
fn as_the_person_wrote(mut page: HomeConversationPage) -> HomeConversationPage {
    for message in page.messages_mut() {
        if message.role == PmConversationRole::User {
            message.text = as_written(std::mem::take(&mut message.text));
        }
    }
    page
}

impl PmConversationReader {
    /// A reader for agents' Sessions: the words and the folded work.
    pub fn for_sessions() -> Self {
        Self {
            with_work: true,
            ..Self::default()
        }
    }

    /// The steps of one folded entry. None when there is no such entry now.
    pub fn read_work(
        &mut self,
        session: &Session,
        entry: &str,
        before: Option<&str>,
    ) -> Option<SessionWorkPage> {
        use std::io::{Read, Seek, SeekFrom};
        self.read_page(session, 1, None);
        let cached = self.cached.as_ref().filter(|cached| cached.identity_seen)?;
        let mut file = std::fs::File::open(&cached.path).ok()?;
        cached
            .work
            .as_ref()?
            .page(&cached.key.agent, entry, before, |at| {
                let mut record = vec![0; usize::try_from(at.len).ok()?];
                file.seek(SeekFrom::Start(at.offset)).ok()?;
                file.read_exact(&mut record).ok()?;
                serde_json::from_slice(&record).ok()
            })
    }

    /// Whether the last turn of this session was broken off by a person, as far
    /// as its record was read. No hook tells it.
    pub fn was_broken_off(&mut self, session: &Session) -> bool {
        let Some(cached) = &mut self.cached else {
            return false;
        };
        if cached.broken_off.is_none() {
            let broken_off = broken_off::in_record(&cached.path, &session.agent_id);
            cached.broken_off = Some(broken_off);
        }
        cached.broken_off == Some(true)
    }

    /// Call from a worker. Unchanged stores need only metadata; ordinary
    /// append reads begin at the last complete JSONL record, not at byte zero.
    pub fn read_for_session(&mut self, session: &Session) -> PmConversationSnapshot {
        self.read_page(session, MAX_MESSAGES, None).latest
    }

    pub fn read_home_page(
        &mut self,
        session: &Session,
        before: Option<&str>,
    ) -> HomeConversationPage {
        as_the_person_wrote(self.read_page(session, 50, before))
    }

    /// For who goes on with the work of this conversation in another one.
    pub(crate) fn read_for_handover(
        &mut self,
        session: &Session,
        before: Option<&str>,
    ) -> HomeConversationPage {
        as_the_person_wrote(self.page_of(session, 50, before, Shows::Everything))
    }

    /// What ended the newest turn of a PM: its last words after what was given
    /// to it last. None when it said nothing, or only something on the way
    /// (FR-073). The same marks tell that as in the chat.
    pub(crate) fn read_answer_of_the_turn(&mut self, session: &Session) -> Option<String> {
        self.read_page(session, 1, None);
        let cached = self.cached.as_ref().filter(|cached| cached.identity_seen)?;
        // A reader with work hears of no marks and of no turn.
        debug_assert!(cached.work.is_none());
        let heard = &cached.heard;
        let messages = cached.snapshot.messages.iter().enumerate();
        (messages.skip(heard.turn).rev())
            .find(|(at, message)| {
                message.role == PmConversationRole::Assistant
                    && !heard.meanwhile.contains(at)
                    && !heard.failures.contains(at)
                    && !heard.limits.contains(at)
            })
            .map(|(_, message)| message.text.clone())
    }

    /// What the chat of a PM shows: no words it says while it works (FR-073).
    /// Every reader that looks for what happened takes [`Self::read_for_session`].
    pub fn read_chat(&mut self, session: &Session) -> PmConversationSnapshot {
        self.page_of(session, MAX_MESSAGES, None, Shows::Chat)
            .latest
    }

    /// The same for a page of Home, which a phone gets too.
    pub fn read_chat_page(
        &mut self,
        session: &Session,
        before: Option<&str>,
    ) -> HomeConversationPage {
        as_the_person_wrote(self.page_of(session, 50, before, Shows::Chat))
    }

    fn page_of(
        &mut self,
        session: &Session,
        limit: usize,
        before: Option<&str>,
        shows: Shows,
    ) -> HomeConversationPage {
        let read = self.read_page(session, 1, None);
        // A read that failed leaves nothing behind.
        match &self.cached {
            Some(cached) => cached.page(limit, before, shows),
            None => read,
        }
    }

    fn read_page(
        &mut self,
        session: &Session,
        limit: usize,
        before: Option<&str>,
    ) -> HomeConversationPage {
        let key = match ConversationKey::from_session(session, self.with_work) {
            Ok(key) => key,
            Err(snapshot) => {
                self.cached = None;
                return unavailable_page(snapshot);
            }
        };
        if self.cached.as_ref().is_some_and(|cached| cached.key != key) {
            self.cached = None;
        }
        let Some(mut path) = self
            .cached
            .as_ref()
            .map(|cached| cached.path.clone())
            .or_else(|| key.locate())
        else {
            return unavailable_page(key.waiting());
        };
        let mut opened = std::fs::File::open(&path);
        // Native stores may move the exact conversation to a new path. A
        // cached path saves directory scans until that path disappears.
        if opened
            .as_ref()
            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
            && self.cached.is_some()
        {
            self.cached = None;
            let Some(relocated) = key.locate() else {
                return unavailable_page(key.waiting());
            };
            path = relocated;
            opened = std::fs::File::open(&path);
        }
        match opened {
            Ok(file) => self.read_file(key, path, file, limit, before),
            Err(error) => {
                self.cached = None;
                if error.kind() == std::io::ErrorKind::NotFound {
                    unavailable_page(key.waiting())
                } else {
                    unavailable_page(key.unavailable("The conversation store is not readable."))
                }
            }
        }
    }

    fn read_file(
        &mut self,
        key: ConversationKey,
        path: PathBuf,
        mut file: std::fs::File,
        limit: usize,
        before: Option<&str>,
    ) -> HomeConversationPage {
        use std::io::{Read, Seek, SeekFrom};
        let stamp = match file.metadata() {
            Ok(metadata) => SourceStamp::from_file(&file, &metadata),
            Err(_) => {
                self.cached = None;
                return unavailable_page(
                    key.unavailable("The conversation store is not readable."),
                );
            }
        };
        if let Some(cached) = &self.cached {
            if cached.key == key && cached.path == path && cached.stamp == stamp {
                return cached.page(limit, before, Shows::Answers);
            }
            // A shorter file, replacement, or same-length rewrite is a new
            // source generation. Only growth of the same file is an append.
            if cached.key != key
                || cached.path != path
                || stamp.replaced(&cached.stamp)
                || stamp.len <= cached.stamp.len
            {
                self.cached = None;
            }
        }
        let cached = self.cached.get_or_insert_with(|| CachedConversation {
            snapshot: PmConversationSnapshot::empty(
                Some(&key.id),
                PmConversationAvailability::Ready,
                None,
            ),
            key: key.clone(),
            path,
            stamp: stamp.clone(),
            offset: 0,
            heard: Heard::default(),
            identity_seen: false,
            skipped_records: false,
            broken_off: None,
            work: (self.with_work
                && matches!(
                    key.agent,
                    AgentId::ClaudeCode | AgentId::Codex | AgentId::GrokBuild
                ))
            .then(session::WorkLog::default),
        });
        let parsed = file
            .seek(SeekFrom::Start(cached.offset))
            .map_err(|_| "The conversation store is not readable.")
            .and_then(|_| {
                scan_records(
                    std::io::BufReader::new(file.take(stamp.len - cached.offset)),
                    &cached.key,
                    &mut cached.snapshot,
                    &mut cached.identity_seen,
                    &mut cached.heard,
                    &mut cached.skipped_records,
                    cached.work.as_mut().map(|work| (work, cached.offset)),
                )
            });
        match parsed {
            Ok(bytes) => {
                cached.offset += bytes;
                cached.broken_off = None;
                cached.stamp = stamp;
                #[cfg(test)]
                {
                    self.processed_bytes += bytes;
                }
                cached.page(limit, before, Shows::Answers)
            }
            Err(detail) => {
                self.cached = None;
                unavailable_page(key.unavailable(detail))
            }
        }
    }
}

/// One-shot access for callers that do not retain a project reader.
pub fn read_for_session(session: &Session) -> PmConversationSnapshot {
    PmConversationReader::default().read_for_session(session)
}

/// Every message of the conversation, for a caller that must find one exact
/// turn however long ago it was written.
pub(crate) fn read_whole_for_session(session: &Session) -> PmConversationSnapshot {
    let mut reader = PmConversationReader::default();
    let mut snapshot = reader.read_for_session(session);
    if snapshot.availability == PmConversationAvailability::Ready {
        if let Some(cached) = reader.cached.take() {
            // A failure that only the chat tells of is no turn of the record.
            let failures = cached.heard.failures;
            let messages = cached.snapshot.messages.into_iter().enumerate();
            snapshot.messages = messages
                .filter(|(at, _)| !failures.contains(at))
                .map(|(_, message)| message)
                .collect();
        }
    }
    snapshot
}

/// The tracked request behind one native turn. Its source and its intake
/// identity outlive the gwt Session, so a replacement PM names the same turn.
pub(crate) fn native_intake_source(
    project: &Path,
    provider: &str,
    conversation: &str,
    message: &str,
    prompt_sha256: &str,
    original: &str,
) -> Option<gwt_core::pm_request_tasks::IntakeSource> {
    Some(gwt_core::pm_request_tasks::IntakeSource {
        id: native_request_source_id(provider, conversation, message),
        project_key: project.file_name()?.to_str()?.to_owned(),
        original: original.to_owned(),
        authority: gwt_core::user_instruction::InstructionAuthority {
            session_id: serde_json::to_string(&(provider, conversation)).ok()?,
            turn_id: message.to_owned(),
            prompt_sha256: prompt_sha256.to_owned(),
        },
    })
}

pub(crate) fn native_request_source_id(
    provider: &str,
    conversation: &str,
    message: &str,
) -> String {
    let identity = serde_json::to_vec(&(provider, conversation, message))
        .expect("native identity is a serializable string tuple");
    format!("native:{}", gwt_core::pm_authorization::digest(&identity))
}

#[cfg(test)]
fn read_path(agent: &AgentId, path: &Path, id: &str, cwd: &Path) -> PmConversationSnapshot {
    match std::fs::File::open(path) {
        Ok(file) => parse_reader(agent, std::io::BufReader::new(file), id, cwd),
        Err(error) => PmConversationSnapshot::empty(
            Some(id),
            if error.kind() == std::io::ErrorKind::NotFound {
                PmConversationAvailability::Waiting
            } else {
                PmConversationAvailability::Unavailable
            },
            Some("The conversation store is not readable."),
        ),
    }
}

fn same_path(actual: &Path, expected: &Path) -> bool {
    if actual == expected {
        return true;
    }
    // Resident PM instruction discovery runs in its canonical runtime sibling,
    // while Session.worktree_path remains the project's PM checkout. This is
    // an explicit launch contract, not permission to read arbitrary siblings.
    let runtime = crate::pm_registry::pm_runtime_dir_for_pm_worktree(expected);
    if runtime.as_deref() == Some(actual) {
        return true;
    }
    let Ok(actual) = actual.canonicalize() else {
        return false;
    };
    expected
        .canonicalize()
        .is_ok_and(|expected| actual == expected)
        || runtime.is_some_and(|runtime| {
            runtime
                .canonicalize()
                .is_ok_and(|runtime| actual == runtime)
        })
}

#[cfg(test)]
fn parse_native(agent: &AgentId, bytes: &[u8], id: &str, cwd: &Path) -> PmConversationSnapshot {
    parse_reader(agent, std::io::Cursor::new(bytes), id, cwd)
}

#[cfg(test)]
fn parse_reader(
    agent: &AgentId,
    reader: impl std::io::BufRead,
    id: &str,
    cwd: &Path,
) -> PmConversationSnapshot {
    let key = ConversationKey {
        agent: agent.clone(),
        id: id.to_owned(),
        cwd: cwd.to_owned(),
        home: None,
    };
    let mut snapshot =
        PmConversationSnapshot::empty(Some(id), PmConversationAvailability::Ready, None);
    let mut identity_seen = false;
    let mut skipped_records = false;
    match scan_records(
        reader,
        &key,
        &mut snapshot,
        &mut identity_seen,
        &mut Heard::default(),
        &mut skipped_records,
        None,
    ) {
        Ok(_) if identity_seen => {
            snapshot.detail = skipped_records.then(|| SKIPPED_RECORDS_DETAIL.to_owned());
            let start = page_start(&snapshot.messages.iter().collect::<Vec<_>>(), MAX_MESSAGES);
            snapshot.messages.drain(..start);
            snapshot
        }
        Ok(_) => key.unavailable("Conversation identity has not been verified."),
        Err(detail) => key.unavailable(detail),
    }
}

fn scan_records(
    mut reader: impl std::io::BufRead,
    key: &ConversationKey,
    snapshot: &mut PmConversationSnapshot,
    identity_seen: &mut bool,
    heard: &mut Heard,
    skipped_records: &mut bool,
    mut work: Option<(&mut session::WorkLog, u64)>,
) -> Result<u64, &'static str> {
    use std::io::{BufRead, Read};
    let mut complete_bytes = 0;
    let mut buffer = Vec::new();
    loop {
        buffer.clear();
        let count = reader
            .by_ref()
            .take(MAX_RECORD_BYTES + 1)
            .read_until(b'\n', &mut buffer)
            .map_err(|_| "The conversation store is not readable.")?;
        if count == 0 {
            break;
        }
        if count as u64 > MAX_RECORD_BYTES {
            // One record, usually a tool result with a picture in it, must not
            // hide the conversation around it. Read past it in bounded pieces.
            let mut record_bytes = count as u64;
            while buffer.last() != Some(&b'\n') {
                buffer.clear();
                let more = reader
                    .by_ref()
                    .take(MAX_RECORD_BYTES)
                    .read_until(b'\n', &mut buffer)
                    .map_err(|_| "The conversation store is not readable.")?;
                if more == 0 {
                    // Still being written: the next read starts at it again.
                    return Ok(complete_bytes);
                }
                record_bytes += more as u64;
            }
            complete_bytes += record_bytes;
            *skipped_records = true;
            // It may have given something to the PM.
            heard.turn = snapshot.messages.len();
            continue;
        }
        // Keep the byte position before a partial final record. A later append
        // re-reads that record, while all earlier complete records stay cached.
        if buffer.last() != Some(&b'\n') {
            break;
        }
        complete_bytes += count as u64;
        if buffer.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let Ok(value) = serde_json::from_slice::<serde_json::Value>(&buffer) else {
            *skipped_records = true;
            heard.turn = snapshot.messages.len();
            continue;
        };
        if let Some((work, start)) = work.as_mut() {
            let len = count as u64;
            work.take(
                &value,
                key,
                session::RecordAt {
                    offset: *start + complete_bytes - len,
                    len,
                },
                identity_seen,
                &mut snapshot.messages,
                &mut heard.indices,
            );
            continue;
        }
        let (message, meanwhile) = match key.agent {
            AgentId::ClaudeCode => {
                let message = claude::message(&value, &key.id, &key.cwd)?;
                if matches!(value["type"].as_str(), Some("user" | "assistant"))
                    && value["isSidechain"].as_bool() != Some(true)
                    && value["sessionId"].as_str() == Some(&key.id)
                    && value["cwd"]
                        .as_str()
                        .is_some_and(|path| same_path(Path::new(path), &key.cwd))
                {
                    *identity_seen = true;
                }
                (message, claude::goes_on(&value))
            }
            AgentId::Codex => {
                *identity_seen |= codex::validate_identity(&value, &key.id, &key.cwd)?;
                (codex::message(&value)?, codex::goes_on(&value))
            }
            _ => {
                *identity_seen |= value["conversation"] == key.id.as_str();
                // The hooks keep only what ended a turn.
                (recorded::message(&value, &key.id)?, false)
            }
        };
        let given = match key.agent {
            AgentId::ClaudeCode => claude::is_input(&value),
            AgentId::Codex => codex::is_input(&value),
            _ => false,
        };
        // Words that a reader is shown get their place below.
        if given && message.is_none() {
            heard.turn = snapshot.messages.len();
        }
        let failure = match key.agent {
            AgentId::Codex => codex::failure(&value),
            _ => None,
        };
        let failed = failure.is_some();
        let Some(mut message) = message.or(failure) else {
            continue;
        };
        let limit = match key.agent {
            AgentId::ClaudeCode => claude::tells_a_limit(&value, &message.text),
            AgentId::Codex => failed && codex::tells_a_limit(&value),
            _ => false,
        };
        if failed || (key.agent == AgentId::ClaudeCode && claude::is_failure(&value)) {
            message.text = masked_failure(&message.text);
        }
        if message.role == PmConversationRole::User && internal_prompt(&message.text) {
            heard.turn = snapshot.messages.len();
            continue;
        }
        if message.role == PmConversationRole::Assistant
            && message.text.trim() == REPORTS_ONLY_RESPONSE
        {
            continue;
        }
        if message.role == PmConversationRole::User {
            let source_id = native_request_source_id(key.agent.command(), &key.id, &message.id);
            message.source_key = Some(gwt_core::pm_authorization::digest(source_id.as_bytes()));
        }
        let index = heard.indices.get(&message.id).copied();
        let index = index.unwrap_or(snapshot.messages.len());
        if meanwhile && message.role == PmConversationRole::Assistant {
            heard.meanwhile.insert(index);
        } else {
            heard.meanwhile.remove(&index);
        }
        if failed {
            heard.failures.insert(index);
        }
        if limit {
            heard.limits.insert(index);
        } else {
            heard.limits.remove(&index);
        }
        if message.role == PmConversationRole::User {
            heard.turn = heard.turn.max(index + 1);
        }
        if index < snapshot.messages.len() {
            snapshot.messages[index] = message;
        } else {
            heard.indices.insert(message.id.clone(), index);
            snapshot.messages.push(message);
        }
    }
    Ok(complete_bytes)
}

/// Whether gwt gives its own notice of this refusal at a usage limit. It reads
/// the words on the screen as it does here, at the time they were said. What it
/// does not read as a limit stays in the chat: the reason stands nowhere else
/// (pm-conversation-home FR-075). So does a limit on what is spent: only these
/// words say where a person raises it.
fn gwt_tells_of_it(words: &str, record: &serde_json::Value, provider: UsageProvider) -> bool {
    let said_at = record["timestamp"].as_str();
    let said_at = said_at.and_then(UtcTimestamp::parse_rfc3339);
    !words.to_ascii_lowercase().contains("spend limit")
        && detect_provider_limit_notice(words, said_at.unwrap_or_else(UtcTimestamp::now))
            .is_some_and(|notice| notice.provider == Some(provider))
}

/// What a tool says of its own failure, without the credentials, mail addresses
/// and folders of a person that an address or a reply in it can carry. The
/// reason stays (pm-conversation-home FR-074).
pub fn masked_failure(text: &str) -> String {
    static ADDRESS_USER: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let user = ADDRESS_USER.get_or_init(|| {
        regex::Regex::new(r#"(://)[^\s/"'<>]+@"#).expect("the user of an address")
    });
    let text = user.replace_all(text, "${1}[REDACTED]@");
    let text = failure_text::without_folders(&text);
    failure_text::readable(&gwt_core::feedback::mask_shared_text(&text, Path::new("")))
}

/// A message without the marks that Claude Code puts round a pasted one, and
/// without what gwt told the PM in the same turn.
pub(crate) fn as_written(text: String) -> String {
    let plain = crate::overall_pm::conversation::unwrapped(&text);
    let plain = crate::pm_registry::without_pm_deliveries(&plain);
    if plain == text {
        return text;
    }
    plain.trim().to_owned()
}

/// What somebody wrote into a running turn.
pub(crate) struct WrittenIntoATurn {
    pub(crate) text: String,
    pub(crate) written: gwt_core::timestamp::UtcTimestamp,
    /// When the tool put it into the conversation, which a long tool call
    /// delays.
    pub(crate) taken_in: gwt_core::timestamp::UtcTimestamp,
}

/// Read one line of the record of Claude Code or Codex. Only Codex also records
/// here the words that began the turn.
pub(crate) fn written_into_a_turn(line: &str) -> Option<WrittenIntoATurn> {
    use gwt_core::timestamp::UtcTimestamp;

    if !line.contains("\"queued_command\"") && !line.contains("\"input_text\"") {
        return None;
    }
    let mut value: serde_json::Value = serde_json::from_str(line).ok()?;
    // Codex does not always write an id, and nobody asks for it here.
    if value["payload"].is_object() && value["payload"]["id"].as_str().is_none_or(str::is_empty) {
        value["payload"]["id"] = "none".into();
    }
    let waited = &value["attachment"];
    let text = if value["type"] == "attachment" {
        (waited["type"] == "queued_command"
            && waited["humanTurn"] == true
            && waited["origin"]["kind"] == "human"
            && value["isSidechain"] != true)
            .then(|| waited["prompt"].as_str())??
            .to_owned()
    } else {
        codex::message(&value)
            .ok()?
            .filter(|message| message.role == PmConversationRole::User)?
            .text
    };
    let time = |value: &serde_json::Value| UtcTimestamp::parse_rfc3339(value["timestamp"].as_str()?);
    let taken_in = time(&value).or_else(|| time(waited))?;
    Some(WrittenIntoATurn {
        text,
        written: time(waited).unwrap_or(taken_in),
        taken_in,
    })
}

pub(crate) fn internal_prompt(text: &str) -> bool {
    if single_internal_prompt(text) {
        return true;
    }
    let mut remaining = text.trim();
    while !remaining.is_empty() {
        // Issue #7785: a pasted block is what it contains. Text on its
        // closing line, like any other text around it, is human.
        if let Some((pasted, rest)) = crate::pm_registry::split_provider_paste_envelope(remaining) {
            let end = rest.find('\n').unwrap_or(rest.len());
            if !rest[..end].trim().is_empty() || !internal_prompt(pasted) {
                return false;
            }
            remaining = rest[end..].trim_start();
            if remaining.is_empty() {
                return true;
            }
            continue;
        }
        // A notice of the decision queue spans lines.
        if let Some(length) = gwt_core::decision_queue::notice_length(remaining) {
            let rest = &remaining[length..];
            if !rest.is_empty() && !rest.starts_with(['\r', '\n']) {
                return false;
            }
            remaining = rest.trim_start();
            if remaining.is_empty() {
                return true;
            }
            continue;
        }
        // Native providers join text blocks with newlines. Consume only
        // complete notifications; any human text leaves the whole turn human.
        // Task envelopes can span lines; all other generated notifications
        // occupy one line. Include any text on the closing tag's line.
        let body_end = if remaining.starts_with("<task-notification>") {
            let Some(end) = remaining.find("</task-notification>") else {
                return false;
            };
            end + "</task-notification>".len()
        } else {
            0
        };
        let end = remaining[body_end..]
            .find('\n')
            .map_or(remaining.len(), |end| body_end + end);
        if !single_internal_prompt(&remaining[..end]) {
            return false;
        }
        if end == remaining.len() {
            return true;
        }
        remaining = remaining[end..].trim_start();
    }
    false
}

/// What Claude Code (seen on 2.1.358) types to itself once a limit has ended.
/// Nobody said it, so the PM owes no answer to it.
const CLAUDE_GOES_ON: [&str; 1] = ["Your claude.ai usage limit has reset. Continue the task you were working on when the limit was reached; do not repeat work that is already complete."];

/// What gwt wrote to the PM before a round was one read (pm-agent FR-230).
/// Conversations that hold these words stay readable.
mod former {
    pub(super) const EXECUTION_WAKE_CLAUSE: &str =
        "Keep the turn responsive: run gwtd reads directly only within the contract's 5-second outer \
         deadline; start `daemon.subscribe` with `params.timeout_seconds:5` as a background task and \
         do not wait for it.";
    pub(super) const ACTIVITY_WAKE_SUFFIX: &str =
        "). Reconcile now: fresh `issue.monitor.status`, triage new items, inventory PRs with `pr.list` (stale/SUPERSEDED/owner-closed rows: digest, never auto-close).";
    pub(super) const INSTRUCTIONS: [&str; 4] = [
        "[gwt] Scheduled supervision tick: reconcile now — read a fresh `issue.monitor.status` snapshot and inventory open PRs with `pr.list` (stale / SUPERSEDED / owner-Issue-closed rows: digest escalations, never auto-close).",
        "[gwt] Scheduled supervision tick: reconcile now: read a fresh `issue.monitor.status` snapshot and inventory open PRs with `pr.list` (stale / SUPERSEDED / owner-Issue-closed rows: digest escalations, never auto-close).",
        "[gwt] One supervision round; gwt saw no change since the last: read a fresh `issue.monitor.status` snapshot and inventory open PRs with `pr.list` (stale / SUPERSEDED / owner-Issue-closed rows: digest escalations, never auto-close), then stop.",
        "[gwt] Open Issues have not moved for a while: read a fresh `issue.monitor.status` snapshot, find why each one stands still, and take its next step or tell the user the reason and the next step. Do not repeat what you already reported.",
    ];
}

fn single_internal_prompt(text: &str) -> bool {
    use crate::pm_registry::{
        PM_ACTIVITY_WAKE_PREFIX, PM_ACTIVITY_WAKE_SUFFIX, PM_AGAIN_WAKE_INSTRUCTION,
        PM_AGENT_IDLE_WAKE_PREFIX, PM_AGENT_IDLE_WAKE_SUFFIX, PM_AGENT_LEFT_WAKE_SUFFIX,
        PM_CYCLE_REPORTING_CLAUSE, PM_DUE_WAKE_PREFIX, PM_DUE_WAKE_SUFFIX,
        PM_ESCALATION_PROMPT_PREFIX, PM_GWTD_EXECUTION_WAKE_CLAUSE, PM_PERIODIC_WAKE_INSTRUCTION,
        PM_REQUEST_TASK_WAKE_CLAUSE, PM_ROUND_REQUESTS_CLAUSE, PM_STEERING_WAKE_CLAUSE,
        PM_STILL_WAKE_INSTRUCTION,
    };
    let text = text.trim();
    // Provider task completion is delivered as a user-role message, but is
    // not a human question. Match the complete reserved envelope so a human
    // asking about a notification before or after it still requires Q&A.
    if text
        .strip_prefix("<task-notification>")
        .and_then(|body| body.strip_suffix("</task-notification>"))
        .is_some_and(|body| {
            !body.contains("<task-notification>")
                && !body.contains("</task-notification>")
                && ["task-id", "status", "summary"].iter().all(|tag| {
                    body.contains(&format!("<{tag}>")) && body.contains(&format!("</{tag}>"))
                })
        })
    {
        return true;
    }
    if crate::pm_registry::is_pm_bootstrap_prompt(text)
        || crate::pm_registry::parse_protected_pm_delivery_prompt(text).is_some()
        || CLAUDE_GOES_ON.contains(&text)
    {
        return true;
    }
    let suffixes =
        [PM_GWTD_EXECUTION_WAKE_CLAUSE, former::EXECUTION_WAKE_CLAUSE].map(|execution| {
            format!(" {PM_STEERING_WAKE_CLAUSE} {execution} {PM_CYCLE_REPORTING_CLAUSE}")
        });
    let without_suffix = |text: &str| {
        (suffixes.iter()).find_map(|suffix| text.strip_suffix(suffix.as_str()).map(str::len))
    };
    let idle_suffixes = [PM_AGENT_IDLE_WAKE_SUFFIX, PM_AGENT_LEFT_WAKE_SUFFIX];
    let without_idle_suffix = |text: &str| {
        (idle_suffixes.iter()).find_map(|suffix| text.strip_suffix(suffix).map(str::len))
    };
    // Delivery appends these blockers after the canonical wake. Idle deliveries
    // may cut the tail at the PTY byte cap, so the whole decoration is optional.
    let text = text
        .match_indices(PM_ESCALATION_PROMPT_PREFIX)
        .map(|(offset, _)| {
            (
                &text[..offset],
                &text[offset + PM_ESCALATION_PROMPT_PREFIX.len()..],
            )
        })
        .find(|(base, tail)| {
            (without_suffix(base).is_some() || without_idle_suffix(base).is_some())
                && !tail.contains(['\r', '\n'])
                && tail
                    .split_once(')')
                    .is_some_and(|(count, _)| count.parse::<usize>().is_ok_and(|count| count > 0))
        })
        .map_or(text, |(base, _)| base);
    if text
        .strip_prefix(PM_AGENT_IDLE_WAKE_PREFIX)
        .and_then(|labels| without_idle_suffix(labels).map(|end| &labels[..end]))
        .is_some_and(|labels| !labels.trim().is_empty() && !labels.contains(['\r', '\n']))
    {
        return true;
    }
    if let Some(body) = without_suffix(text).map(|end| &text[..end]) {
        let body = [PM_ROUND_REQUESTS_CLAUSE, PM_REQUEST_TASK_WAKE_CLAUSE]
            .iter()
            .find_map(|clause| body.strip_suffix(clause)?.strip_suffix(' '))
            .unwrap_or(body);
        // Keep the exact former texts readable without broadening human matching.
        if [
            PM_PERIODIC_WAKE_INSTRUCTION,
            PM_AGAIN_WAKE_INSTRUCTION,
            PM_STILL_WAKE_INSTRUCTION,
        ]
        .contains(&body)
            || former::INSTRUCTIONS.contains(&body)
        {
            return true;
        }
        let named = |names: &str| !names.is_empty() && !names.contains(['\r', '\n']);
        if let Some(names) = body
            .strip_prefix(PM_DUE_WAKE_PREFIX)
            .and_then(|body| body.strip_suffix(PM_DUE_WAKE_SUFFIX))
        {
            return named(names);
        }
        if let Some(reasons) = body.strip_prefix(PM_ACTIVITY_WAKE_PREFIX).and_then(|body| {
            [PM_ACTIVITY_WAKE_SUFFIX, former::ACTIVITY_WAKE_SUFFIX]
                .iter()
                .find_map(|suffix| body.strip_suffix(suffix))
        }) {
            return named(reasons);
        }
    }
    false
}

#[cfg(test)]
mod chat_tests;
#[cfg(test)]
mod session_tests;
#[cfg(test)]
mod tests;
