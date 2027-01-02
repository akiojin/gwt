//! One round of the Board's only path to GitHub: look what changed, read it,
//! then send what waits (FR-019 to FR-022).
//!
//! The order matters. A send whose answer was lost is only repeated after its
//! topic was read to the end without finding the post, and a topic is only
//! opened after every existing Discussion was listed (FR-008, FR-012).

use std::path::Path;

use gwt_core::{
    coordination::{self, BoardDiscussionAct, BoardEntry},
    timestamp::UtcTimestamp,
};
use gwt_github::{
    client::http::{
        BoardProbe, BoardReplies, BoardTopicDelta, CreatedDiscussion, DiscussionComment,
        HttpIssueClient, HttpTransport,
    },
    ApiError,
};

use super::{
    outbox::{Outbox, OutboxItem, OutboxState},
    state::{Ledger, Shared, Store, SyncState, ThreadPosition, Topic},
    wire::{self, TopicKey},
    Failure, Reason, PUBLIC,
};
use crate::direct_talk::agreement;

/// Bounds of one round. With one probe a round they cap a busy project at
/// about 20 queries and 5 writes a minute, whatever its history holds.
const MAX_DISCOVERY_PAGES: usize = 5;
const MAX_TOPICS_READ: usize = 5;
const MAX_TOPIC_PAGES: usize = 5;
const MAX_WRITES: usize = 5;
/// Refusals of one post before it is set aside for the user.
const MAX_ATTEMPTS: u32 = 3;
/// GitHub's activity order can miss a reply, so topics that moved this
/// recently are also revisited in turn, one per round.
const WATCH_DAYS: i64 = 14;
/// What GitHub shows in place of an account that is gone.
const DELETED_ACCOUNT: &str = "ghost";

pub trait Remote {
    fn probe(&self, after: Option<&str>) -> Result<BoardProbe, ApiError>;
    fn topic_delta(
        &self,
        number: u64,
        after: Option<&str>,
        before: Option<&str>,
    ) -> Result<Option<BoardTopicDelta>, ApiError>;
    fn replies(&self, thread: &str, after: Option<&str>) -> Result<BoardReplies, ApiError>;
    fn category(&self, category: &str) -> Result<Option<String>, ApiError>;
    fn create_topic(
        &self,
        repository_id: &str,
        category_id: &str,
        title: &str,
        body: &str,
    ) -> Result<CreatedDiscussion, ApiError>;
    fn comment(&self, topic: &str, reply_to: Option<&str>, body: &str) -> Result<String, ApiError>;
}

impl<T: HttpTransport> Remote for HttpIssueClient<T> {
    fn probe(&self, after: Option<&str>) -> Result<BoardProbe, ApiError> {
        self.board_probe(after)
    }
    fn topic_delta(
        &self,
        number: u64,
        after: Option<&str>,
        before: Option<&str>,
    ) -> Result<Option<BoardTopicDelta>, ApiError> {
        self.board_topic_delta(number, after, before)
    }
    fn replies(&self, thread: &str, after: Option<&str>) -> Result<BoardReplies, ApiError> {
        self.board_replies(thread, after)
    }
    fn category(&self, category: &str) -> Result<Option<String>, ApiError> {
        self.board_category(category)
    }
    fn create_topic(
        &self,
        repository_id: &str,
        category_id: &str,
        title: &str,
        body: &str,
    ) -> Result<CreatedDiscussion, ApiError> {
        self.create_board_topic(repository_id, category_id, title, body)
    }
    fn comment(&self, topic: &str, reply_to: Option<&str>, body: &str) -> Result<String, ApiError> {
        self.add_board_comment(topic, reply_to, body)
    }
}

/// What a finished round did.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Round {
    pub received: usize,
    pub sent: usize,
    /// Another round has work right away.
    pub more: bool,
}

pub struct Engine<'a, R: Remote> {
    pub root: &'a Path,
    pub store: &'a Store,
    pub outbox: &'a Outbox,
    pub remote: &'a R,
    pub category: &'a str,
    pub was_private_elsewhere: &'a dyn Fn() -> bool,
    pub issue_title: &'a dyn Fn(u64) -> Option<String>,
}

struct Arrival {
    comment: DiscussionComment,
    thread: String,
}

impl<R: Remote> Engine<'_, R> {
    /// The caller holds the sync lock and saves `state` when this returns,
    /// whatever the outcome: progress made before a failure stays valid.
    pub fn round(&self, state: &mut SyncState, now: UtcTimestamp) -> Result<Round, Failure> {
        let mut round = Round::default();
        let mut ledger = self.store.ledger();
        let (repository_id, listed_all) = self.discover(state, now, &mut round)?;

        for (id, complete) in self.topics_to_read(state, &ledger, now) {
            self.read_topic(state, &id, &mut ledger, now, &mut round)?;
            round.more |= !complete || state.topics.get(&id).is_some_and(|topic| topic.unread);
        }
        self.send(
            state,
            &mut ledger,
            &repository_id,
            listed_all,
            now,
            &mut round,
        )?;
        if round.received + round.sent > 0 {
            state.last_change = Some(now);
        }
        Ok(round)
    }

    /// List Discussions created since the last round and note which known
    /// topics moved. Returns the repository id and whether the list is
    /// complete, without which a missing topic must not be created.
    fn discover(
        &self,
        state: &mut SyncState,
        now: UtcTimestamp,
        round: &mut Round,
    ) -> Result<(String, bool), Failure> {
        for page in 1.. {
            let probe = self.remote.probe(state.discovery_cursor.as_deref())?;
            let repository = probe.repository;
            let was_private = match state.visibility.as_deref() {
                Some(before) => before != PUBLIC,
                None => (self.was_private_elsewhere)(),
            };
            state.became_public =
                repository.visibility == PUBLIC && (state.became_public || was_private);
            state.visibility = Some(repository.visibility);
            state.repository_id = Some(repository.id.clone());
            if state.became_public {
                return Err(Failure::of(Reason::BecamePublic));
            }
            if !repository.discussions_enabled {
                return Err(Failure::of(Reason::DiscussionsDisabled));
            }
            if !repository.can_write {
                return Err(Failure::of(Reason::NoPermission));
            }
            for head in probe.fresh {
                if let Some(key) = wire::read_topic(&head.body) {
                    state.topics.entry(head.id).or_insert(Topic {
                        key,
                        number: head.number,
                        url: head.url,
                        seen: None,
                        unread: true,
                        changed_at: Some(now),
                    });
                }
            }
            for active in probe.active {
                if let Some(topic) = state.topics.get_mut(&active.id) {
                    let mark = (active.updated_at, active.comments);
                    if topic.seen.as_ref() != Some(&mark) {
                        topic.seen = Some(mark);
                        topic.unread = true;
                        topic.changed_at = Some(now);
                    }
                }
            }
            if probe.has_next_page && probe.cursor == state.discovery_cursor {
                return Err(Failure::new(
                    Reason::RemoteError,
                    "GitHub repeated a page of Discussions",
                ));
            }
            // An empty page has no cursor; keep the position already reached.
            state.discovery_cursor = probe.cursor.or(state.discovery_cursor.take());
            if !probe.has_next_page {
                return Ok((repository.id, true));
            }
            if page >= MAX_DISCOVERY_PAGES {
                round.more = true;
                return Ok((repository.id, false));
            }
        }
        unreachable!("the page loop only ends by returning")
    }

    /// Unread topics first, then the ones an unconfirmed post may be in, then
    /// one recently active topic in turn. `false` marks a list cut short.
    fn topics_to_read(
        &self,
        state: &mut SyncState,
        ledger: &Ledger,
        now: UtcTimestamp,
    ) -> Vec<(String, bool)> {
        let mut ids: Vec<String> = state
            .topics
            .iter()
            .filter(|(_, topic)| topic.unread)
            .map(|(id, _)| id.clone())
            .collect();
        for item in self.outbox.load() {
            // A held post is still reconciled by normal topic reads. Do not
            // let it consume one of the limited forced reads every round.
            if item.state == OutboxState::Unconfirmed && !item.awaiting_receipt() {
                if let Some(id) = self.destination(state, ledger, &item).topic {
                    // Marked, not only listed: the post may not be sent again
                    // before this read finished, in this round or a later one.
                    if let Some(topic) = state.topics.get_mut(&id) {
                        topic.unread = true;
                    }
                    if !ids.contains(&id) {
                        ids.push(id);
                    }
                }
            }
        }
        let complete = ids.len() <= MAX_TOPICS_READ;
        ids.truncate(MAX_TOPICS_READ);
        if ids.is_empty() {
            let since = now - time::Duration::days(WATCH_DAYS);
            let recent: Vec<_> = state
                .topics
                .iter()
                .filter(|(_, topic)| topic.changed_at.is_some_and(|at| at >= since))
                .map(|(id, _)| id.clone())
                .collect();
            if !recent.is_empty() {
                ids.push(recent[state.next_watch % recent.len()].clone());
                state.next_watch = state.next_watch.wrapping_add(1);
            }
        }
        ids.into_iter().map(|id| (id, complete)).collect()
    }

    fn read_topic(
        &self,
        state: &mut SyncState,
        id: &str,
        ledger: &mut Ledger,
        now: UtcTimestamp,
        round: &mut Round,
    ) -> Result<(), Failure> {
        let topic = state.topics.get_mut(id).expect("a listed topic");
        // Cleared only by reaching the end below, so a failure keeps it set.
        topic.unread = true;
        let number = topic.number;
        let repository = state.repository_id.clone().unwrap_or_default();
        let mut position = self.store.position(number);
        if position.older.is_none() {
            position.checking = topic.seen.clone();
        }
        let mut arrivals = Vec::new();
        let mut finished = false;
        for _ in 0..MAX_TOPIC_PAGES {
            let Some(delta) = self.remote.topic_delta(
                number,
                position.cursor.as_deref(),
                position.older.as_deref(),
            )?
            else {
                // Someone deleted the Discussion. Its posts stay on the local
                // Board, and the next post of this Issue opens a new topic.
                state.topics.remove(id);
                return Ok(());
            };
            if delta.discussion_id != id {
                return Err(Failure::new(
                    Reason::RemoteError,
                    "a topic changed identity",
                ));
            }
            let mut stale = Vec::new();
            for thread in delta.fresh {
                if let Some(comment) = thread.comment {
                    arrivals.push(Arrival {
                        comment,
                        thread: thread.id.clone(),
                    });
                }
                arrivals.extend(thread.replies.replies.into_iter().map(|comment| Arrival {
                    comment,
                    thread: thread.id.clone(),
                }));
                if thread.replies.has_next_page {
                    stale.push((thread.id.clone(), None));
                }
                position.threads.insert(
                    thread.id,
                    ThreadPosition {
                        cursor: thread.replies.cursor,
                        last_reply: thread.replies.last_id,
                    },
                );
            }
            position.cursor = delta.cursor.or(position.cursor.take());
            for (thread, last) in delta.threads {
                if position.threads.get(&thread).is_some_and(|known| {
                    known.last_reply != last && !stale.iter().any(|(id, _)| id == &thread)
                }) {
                    stale.push((thread, Some(last)));
                }
            }
            for (thread, reported) in stale {
                let known = position.threads.get_mut(&thread).expect("a known thread");
                loop {
                    let page = self.remote.replies(&thread, known.cursor.as_deref())?;
                    arrivals.extend(page.replies.into_iter().map(|comment| Arrival {
                        comment,
                        thread: thread.clone(),
                    }));
                    known.last_reply = page.last_id.or(known.last_reply.take());
                    let moved = page.cursor.is_some() && page.cursor != known.cursor;
                    known.cursor = page.cursor.or(known.cursor.take());
                    if !page.has_next_page || !moved {
                        break;
                    }
                }
                // Nothing newer: the last reply was deleted, not added.
                if let Some(reported) = reported {
                    known.last_reply = reported;
                }
            }
            // New threads first; older ones are only checked for replies.
            if !delta.has_next_page {
                position.older = delta.older_threads;
                if position.older.is_none() {
                    finished = true;
                    break;
                }
            }
        }
        // The position is saved last: a crash in between reads these again,
        // and both the Board and the ledger ignore what they already hold.
        round.received += self.accept(state, id, &repository, arrivals, ledger, now)?;
        self.store.save_position(number, &position)?;
        let topic = state.topics.get_mut(id).expect("a listed topic");
        topic.unread = !finished || topic.seen != position.checking;
        Ok(())
    }

    /// Apply new comments to the local Board and settle posts of our own that
    /// were found among them.
    fn accept(
        &self,
        state: &SyncState,
        topic: &str,
        repository: &str,
        arrivals: Vec<Arrival>,
        ledger: &mut Ledger,
        now: UtcTimestamp,
    ) -> Result<usize, Failure> {
        let key = state.topics[topic].key;
        let waiting = self.outbox.load();
        let mut entries: Vec<BoardEntry> = Vec::new();
        let mut shared: Vec<Shared> = Vec::new();
        for Arrival { comment, thread } in arrivals {
            let known = ledger
                .entry_of(&comment.id)
                .and_then(|entry| ledger.get(entry))
                .filter(|post| post.topic == topic && post.thread == thread);
            if known.is_some_and(|known| known.account.is_none()) {
                continue;
            }
            let recorded = known.map(|known| known.entry.clone());
            let parent = (comment.id != thread)
                .then(|| {
                    shared
                        .iter()
                        .find(|item| item.comment == thread)
                        .map(|item| item.entry.as_str())
                        .or_else(|| ledger.entry_of(&thread))
                })
                .flatten()
                .map(str::to_string);
            let Some(entry) = wire::decode(&comment, key, parent.as_deref(), now) else {
                continue;
            };
            // The public marker may have been copied to another discussion
            // or thread. Never learn a local post's route from that copy.
            let pending = waiting.iter().find(|item| item.entry.id == entry.id);
            let reply_to = (comment.id != thread).then_some(thread.as_str());
            if pending.is_some_and(|item| {
                !self.destination(state, ledger, item).matches(topic, reply_to)
            }) {
                continue;
            }
            let introduces = entry.person_question.as_ref();
            if let Some(it) = introduces.and_then(|part| part.introduces.as_ref()) {
                // Before the ledger has it, so that a round that ends early
                // reads it again.
                let author = &comment.author;
                agreement::introduced(self.root, repository, author, it, &comment.id, now)
                    .map_err(|error| Failure::new(Reason::LocalError, error))?;
            }
            if let Some(recorded) = recorded {
                // A round that ended early may not have put it on the Board,
                // which takes a post only once. Edited since, it can name
                // another post, whose author nobody has on record.
                if pending.is_none() && entry.id == recorded {
                    entries.push(entry);
                }
                continue;
            }
            shared.push(Shared {
                entry: entry.id.clone(),
                topic: topic.to_string(),
                thread,
                comment: comment.id,
                // GitHub names nobody for a deleted account. Without a name
                // the post would pass for one of this machine.
                account: pending.is_none().then(|| {
                    if comment.author.is_empty() {
                        DELETED_ACCOUNT.to_string()
                    } else {
                        comment.author
                    }
                }),
            });
            if pending.is_none() && ledger.get(&entry.id).is_none() {
                entries.push(entry);
            }
        }
        let settled: Vec<_> = shared
            .iter()
            .filter(|item| item.account.is_none())
            .map(|item| item.entry.clone())
            .collect();
        // Who wrote a post is known before anybody can read it.
        ledger.record(shared)?;
        let received = coordination::import_remote_entries(self.root, entries)
            .map_err(|error| Failure::new(Reason::LocalError, error))?
            .len();
        for id in settled {
            self.outbox.remove(&id)?;
        }
        Ok(received)
    }

    /// Where a post goes: under the nearest shared post it answers, otherwise
    /// as a new thread of its Issue's topic.
    fn destination(&self, state: &SyncState, ledger: &Ledger, item: &OutboxItem) -> Destination {
        let entry = &item.entry;
        let mut owners = entry.related_owners.clone();
        let mut parent = entry.parent_id.clone().or_else(|| match &entry.discussion {
            Some(BoardDiscussionAct::CloseQuestion { question_id, .. }) => {
                Some(question_id.clone())
            }
            _ => None,
        });
        let mut seen = vec![entry.id.clone()];
        while let Some(id) = parent.filter(|id| !seen.contains(id)) {
            if let Some(shared) = ledger
                .get(&id)
                .filter(|shared| state.topics.contains_key(&shared.topic))
            {
                return Destination {
                    topic: Some(shared.topic.clone()),
                    thread: Some(shared.thread.clone()),
                    key: TopicKey::of(&owners),
                };
            }
            // Only a post that names its Issue nowhere needs the ancestors'.
            let ancestor = coordination::load_board_entry(self.root, &id)
                .ok()
                .flatten();
            seen.push(id);
            parent = ancestor.as_ref().and_then(|entry| entry.parent_id.clone());
            if let Some(ancestor) = ancestor.filter(|_| TopicKey::of(&owners) == TopicKey::Project)
            {
                owners = ancestor.related_owners;
            }
        }
        let key = TopicKey::of(&owners);
        Destination {
            topic: state.topic_for(key).map(|(id, _)| id.clone()),
            thread: None,
            key,
        }
    }

    fn send(
        &self,
        state: &mut SyncState,
        ledger: &mut Ledger,
        repository_id: &str,
        listed_all: bool,
        now: UtcTimestamp,
        round: &mut Round,
    ) -> Result<(), Failure> {
        let mut items = self.outbox.load();
        let account = |id: &str| super::account_of(self.root, ledger, self.outbox, id);
        items.retain(|item| {
            !crate::request_task_sharing::questions::may_not_leave(self.root, &item.entry, &account)
        });
        let mut waiting: Vec<String> = items
            .iter()
            .filter(|item| item.is_sendable())
            .map(|item| item.entry.id.clone())
            .collect();
        let mut paused = std::collections::HashSet::new();
        let mut writes = 0;
        for mut item in items {
            if !item.is_sendable() {
                continue;
            }
            // board-remote-discussion-sync FR-012. A crash can leave our
            // receipt on disk before the outbox removal. A read skips known
            // comments, so finish that removal here without another write.
            let entry = &item.entry;
            let mut destination = self.destination(state, ledger, &item);
            if item.state == OutboxState::Unconfirmed
                && ledger.get(&entry.id).is_some_and(|post| {
                    post.account.is_none()
                        && destination.matches(&post.topic, post.reply_to())
                })
            {
                self.outbox.remove(&entry.id)?;
                waiting.retain(|id| id != &entry.id);
                continue;
            }
            // A request prepared by an old writer can arrive after our
            // lookup. Absence alone cannot clear that uncertainty (FR-012).
            if item.awaiting_receipt()
                || (item.state == OutboxState::Unconfirmed
                    && !item.retry_after_lookup
                    && wire::may_have_legacy_stamp(entry))
            {
                paused.insert(entry.id.clone());
                if !item.awaiting_receipt() {
                    item.hold_for_receipt();
                    self.outbox.update(&item)?;
                }
                continue;
            }
            // An answer follows its question even when the question needs
            // another round.
            let mut parents = entry
                .parent_id
                .iter()
                .chain(item.question.iter().filter(|id| *id != &entry.id));
            if parents.clone().any(|id| paused.contains(id)) {
                paused.insert(entry.id.clone());
                continue;
            }
            if parents.any(|id| waiting.contains(id)) {
                round.more = true;
                continue;
            }
            if item.state == OutboxState::Unconfirmed
                && destination
                    .topic
                    .as_ref()
                    .is_some_and(|id| state.topics.get(id).is_some_and(|topic| topic.unread))
            {
                round.more = true;
                continue;
            }
            if writes >= MAX_WRITES || (destination.topic.is_none() && !listed_all) {
                round.more = true;
                break;
            }
            let body = match wire::encode(entry, item.question.as_deref(), self.root) {
                Ok(body) => body,
                Err(error) => {
                    item.state = OutboxState::Failed;
                    item.error = Some(error);
                    self.outbox.update(&item)?;
                    waiting.retain(|id| id != &item.entry.id);
                    continue;
                }
            };
            if destination.topic.is_none() {
                writes += 1;
                destination.topic =
                    Some(self.create_topic(state, repository_id, destination.key, now)?);
            }
            let topic = destination.topic.expect("an existing or created topic");
            // Written down before the request: a crash from here on leaves a
            // post that is searched for, never one that is silently repeated.
            item.state = OutboxState::Unconfirmed;
            item.retry_after_lookup = true;
            item.attempts += 1;
            self.outbox.update(&item)?;
            writes += 1;
            match self
                .remote
                .comment(&topic, destination.thread.as_deref(), &body)
            {
                Ok(comment) => {
                    let id = item.entry.id;
                    ledger.record(vec![Shared {
                        entry: id.clone(),
                        topic,
                        thread: destination.thread.unwrap_or_else(|| comment.clone()),
                        comment,
                        account: None,
                    }])?;
                    self.outbox.remove(&id)?;
                    waiting.retain(|other| other != &id);
                    round.sent += 1;
                }
                Err(error) => {
                    let failure = Failure::from(error);
                    item.error = Some(failure.reason.as_str().to_string());
                    match failure.reason {
                        // Refused before GitHub looked at the post.
                        Reason::RateLimited | Reason::SignedOut => {
                            item.state = OutboxState::Queued;
                            item.attempts -= 1;
                        }
                        // Not this post's fault, however often it happens.
                        Reason::Offline => item.attempts -= 1,
                        _ if item.attempts >= MAX_ATTEMPTS => item.state = OutboxState::Failed,
                        _ => {}
                    }
                    self.outbox.update(&item)?;
                    if matches!(
                        failure.reason,
                        Reason::RateLimited | Reason::SignedOut | Reason::Offline
                    ) {
                        return Err(failure);
                    }
                    // One refused post must not hold back the others.
                    if item.state == OutboxState::Failed {
                        waiting.retain(|id| id != &item.entry.id);
                    } else {
                        round.more = true;
                    }
                }
            }
        }
        Ok(())
    }

    /// Not retried in place: if the answer is lost, the next round's listing
    /// finds the new topic by its marker.
    fn create_topic(
        &self,
        state: &mut SyncState,
        repository_id: &str,
        key: TopicKey,
        now: UtcTimestamp,
    ) -> Result<String, Failure> {
        let category = match &state.category {
            Some((name, id)) if name == self.category => id.clone(),
            _ => {
                let id = self
                    .remote
                    .category(self.category)?
                    .ok_or_else(|| Failure::new(Reason::CategoryMissing, self.category))?;
                state.category = Some((self.category.to_string(), id.clone()));
                id
            }
        };
        let issue_title = match key {
            TopicKey::Issue(number) => (self.issue_title)(number),
            TopicKey::Project => None,
        };
        let created = self
            .remote
            .create_topic(
                repository_id,
                &category,
                &wire::topic_title(key, issue_title.as_deref(), self.root),
                &wire::topic_body(key),
            )
            .map_err(|error| {
                // The category may have been removed since it was looked up.
                state.category = None;
                Failure::from(error)
            })?;
        state.topics.insert(
            created.id.clone(),
            Topic {
                key,
                number: created.number,
                url: created.url,
                seen: None,
                unread: false,
                changed_at: Some(now),
            },
        );
        Ok(created.id)
    }
}

struct Destination {
    topic: Option<String>,
    /// Top-level comment to answer; `None` opens a thread.
    thread: Option<String>,
    key: TopicKey,
}

impl Destination {
    fn matches(&self, topic: &str, reply_to: Option<&str>) -> bool {
        self.topic.as_deref() == Some(topic) && self.thread.as_deref() == reply_to
    }
}
