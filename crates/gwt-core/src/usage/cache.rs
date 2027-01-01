//! Poll-owned incremental usage summaries; transcript text is never retained.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::OnceLock,
    time::{Duration, Instant, SystemTime},
};

#[cfg(test)]
use time::Duration as SignedDuration;

use crate::timestamp::UtcTimestamp;
use memchr::memmem;
use serde_json::Value;

use super::{
    claude, codex,
    consumption::{self, ConsumptionEvent, EventSpan, ProviderConsumption},
    grok,
    incremental::{JsonlCache, ListedFile, ListingMemory},
    model_context, ProviderUsage, SessionUsage, UsageProvider, UsageState,
};

struct CodexTranscript {
    session: SessionUsage,
    /// What each `token_count` said of the account, oldest first. Those in a
    /// row that say the same count once, as of the last of them.
    accounts: Vec<(Option<codex::CodexAccount>, Option<UtcTimestamp>)>,
    events: Vec<ConsumptionEvent>,
    /// Of `events`, until the next line.
    span: OnceLock<EventSpan>,
    last_event_total: Option<Value>,
    observed_at: Option<UtcTimestamp>,
    incomplete: bool,
}

impl Default for CodexTranscript {
    fn default() -> Self {
        Self {
            session: codex::parse_codex_session("", ""),
            accounts: Vec::new(),
            events: Vec::new(),
            span: OnceLock::new(),
            last_event_total: None,
            observed_at: None,
            incomplete: false,
        }
    }
}

impl CodexTranscript {
    fn span(&self) -> EventSpan {
        *self.span.get_or_init(|| EventSpan::of(&self.events))
    }

    fn apply(&mut self, line: &str) {
        self.span.take();
        // Only a line with one of these keys says anything below, and each
        // start of the host reads every line (Issue #8631).
        let says = |key: &[u8]| memmem::find(line.as_bytes(), key).is_some();
        if !says(b"\"token_count\"") && !says(b"\"model\"") {
            return;
        }
        let Ok(obj) = serde_json::from_str::<Value>(line) else {
            return;
        };
        let payload = obj.get("payload").unwrap_or(&obj);
        let model = obj
            .get("model")
            .and_then(Value::as_str)
            .or_else(|| payload.get("model").and_then(Value::as_str))
            .map(str::to_owned);
        if payload.get("type").and_then(Value::as_str) == Some("token_count") {
            let previous_model = self.session.model.take();
            self.session = codex::parse_codex_session("", line);
            self.session.model = previous_model;
            let observed_at = obj
                .get("timestamp")
                .and_then(Value::as_str)
                .and_then(UtcTimestamp::parse_rfc3339);
            let account = payload
                .get("rate_limits")
                .and_then(|limits| codex::parse_rate_limits_at(limits, observed_at));
            if self
                .accounts
                .last()
                .is_some_and(|(last, _)| codex::says_the_same(last.as_ref(), account.as_ref()))
            {
                self.accounts.pop();
            }
            self.accounts.push((account, observed_at));
            let info = payload.get("info");
            // Cache only the reported window: a later model-only line must
            // not inherit an estimate made for an earlier model.
            self.session.context_limit_tokens = info
                .and_then(|info| info.get("model_context_window"))
                .and_then(Value::as_u64);
            let total = info.and_then(|info| info.get("total_token_usage"));
            let last = info.and_then(|info| info.get("last_token_usage"));
            if total.is_some() || last.is_some() {
                self.observed_at = observed_at.or(self.observed_at);
                let duplicate = total.is_some() && total == self.last_event_total.as_ref();
                if !duplicate {
                    let events = consumption::parse_codex_events(line);
                    self.incomplete |= events.is_empty();
                    if !events.is_empty() {
                        self.last_event_total = total.cloned();
                        self.events.extend(events);
                    }
                }
            }
        }
        if model.is_some() {
            self.session.model = model;
        }
    }
}

struct ClaudeTranscript {
    session: SessionUsage,
    events: Vec<ConsumptionEvent>,
    /// Of `events`, until the next line.
    span: OnceLock<EventSpan>,
    /// The answer behind each of `events`. A continued conversation copies
    /// earlier answers into its own transcript.
    event_answers: Vec<Option<u64>>,
    recent_answers: claude::RecentAnswers<CountedAnswer>,
    observed_at: Option<UtcTimestamp>,
    incomplete: bool,
}

/// What one answer added to the summary, so its next line can replace it.
struct CountedAnswer {
    input: u64,
    output: u64,
    total: u64,
    cache_read: Option<u64>,
    cache_creation: Option<u64>,
    event: Option<usize>,
}

impl Default for ClaudeTranscript {
    fn default() -> Self {
        Self {
            session: claude::parse_claude_transcript("", ""),
            events: Vec::new(),
            span: OnceLock::new(),
            event_answers: Vec::new(),
            recent_answers: claude::RecentAnswers::default(),
            observed_at: None,
            incomplete: false,
        }
    }
}

impl ClaudeTranscript {
    fn span(&self) -> EventSpan {
        *self.span.get_or_init(|| EventSpan::of(&self.events))
    }

    fn apply(&mut self, line: &str) {
        self.span.take();
        // Most of a transcript is prompts and tool results, and each start of
        // the host reads all of it (Issue #8631).
        if memmem::find(line.as_bytes(), b"\"usage\"").is_none() {
            return;
        }
        let Ok(obj) = serde_json::from_str::<Value>(line) else {
            return;
        };
        let next = claude::usage_of_records("", [&obj]);
        if next.state != UsageState::Ok {
            return;
        }
        let answer = claude::answer_key(&obj);
        let counted = answer.and_then(|answer| self.recent_answers.get(answer));
        let session = &mut self.session;
        let first = session.state != UsageState::Ok;
        session.state = UsageState::Ok;
        let replaced =
            |tokens: u64, old: Option<u64>, new: u64| tokens.saturating_sub(old.unwrap_or(0)) + new;
        session.input_tokens = replaced(
            session.input_tokens,
            counted.map(|counted| counted.input),
            next.input_tokens,
        );
        session.output_tokens = replaced(
            session.output_tokens,
            counted.map(|counted| counted.output),
            next.output_tokens,
        );
        session.total_tokens = replaced(
            session.total_tokens,
            counted.map(|counted| counted.total),
            next.total_tokens,
        );
        session.cache_read_tokens = if first {
            next.cache_read_tokens
        } else {
            session
                .cache_read_tokens
                .zip(next.cache_read_tokens)
                .map(|(sum, new)| {
                    replaced(sum, counted.and_then(|counted| counted.cache_read), new)
                })
        };
        session.cache_creation_tokens = if first {
            next.cache_creation_tokens
        } else {
            session
                .cache_creation_tokens
                .zip(next.cache_creation_tokens)
                .map(|(sum, new)| {
                    replaced(sum, counted.and_then(|counted| counted.cache_creation), new)
                })
        };
        if next.model.is_some() {
            session.model = next.model;
        }
        if next.context_used_tokens.is_some() {
            session.context_used_tokens = next.context_used_tokens;
        }
        session.context_limit_tokens = session
            .model
            .as_deref()
            .and_then(model_context::context_limit);
        session.context_left_pct = SessionUsage::context_left_from(
            session.context_used_tokens,
            session.context_limit_tokens,
        );
        let mut index = counted.and_then(|counted| counted.event);
        match consumption::claude_event(&obj) {
            None => self.incomplete = true,
            Some(event) => {
                self.observed_at = Some(event.0);
                match index {
                    Some(index) => self.events[index] = event,
                    None => {
                        index = Some(self.events.len());
                        self.events.push(event);
                        self.event_answers.push(answer);
                    }
                }
            }
        }
        self.recent_answers.replace(
            answer,
            CountedAnswer {
                input: next.input_tokens,
                output: next.output_tokens,
                total: next.total_tokens,
                cache_read: next.cache_read_tokens,
                cache_creation: next.cache_creation_tokens,
                event: index,
            },
        );
    }
}

/// The turns of one Grok conversation, as its own log closes them.
#[derive(Default)]
struct GrokLog {
    turns: Vec<AnswerUsage>,
    /// The use of a turn is not in the log, or not all of it.
    incomplete: bool,
}

impl GrokLog {
    fn apply(&mut self, line: &str) {
        match grok::completed_turn(line) {
            Some(Some((turn, complete))) => {
                self.turns.push(turn);
                self.incomplete |= !complete;
            }
            Some(None) => self.incomplete = true,
            None => {}
        }
    }
}

/// The original ordering selects the newest matching transcript if a session has copies.
struct TranscriptPaths {
    ordered: Vec<ListedFile>,
    by_session: HashMap<String, usize>,
}

impl TranscriptPaths {
    fn list(
        home: &Path,
        provider: UsageProvider,
        memory: &mut ListingMemory,
        open_conversations: &HashSet<String>,
    ) -> Self {
        let conversation = |path: &Path| match provider {
            UsageProvider::Codex => codex::rollout_session_id(path).map(str::to_owned),
            UsageProvider::GrokBuild => path
                .parent()
                .and_then(Path::file_name)
                .and_then(|name| name.to_str())
                .map(str::to_owned),
            _ => path
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.strip_suffix(".jsonl"))
                .map(str::to_owned),
        };
        // A name without an id says nothing, so it is looked at each time.
        // An id of another length is matched as `for_session` does it.
        let open_by_suffix = open_conversations
            .iter()
            .filter(|id| provider == UsageProvider::Codex && id.len() != 36)
            .collect::<Vec<_>>();
        let may_grow = |path: &Path| {
            conversation(path).is_none_or(|id| open_conversations.contains(&id))
                || open_by_suffix
                    .iter()
                    .any(|id| codex::rollout_matches_session(path, id))
        };
        let now = (SystemTime::now(), Instant::now());
        let ordered = memory.list(now, may_grow, |list| match provider {
            UsageProvider::Codex => codex::rollouts_listed_by(home, list),
            UsageProvider::ClaudeCode => claude::transcripts_listed_by(home, list),
            UsageProvider::GrokBuild => grok::logs_listed_by(home, list),
            _ => Vec::new(),
        });
        let mut by_session = HashMap::new();
        for (i, ListedFile { path, .. }) in ordered.iter().enumerate() {
            if let Some(id) = conversation(path) {
                by_session.entry(id).or_insert(i);
            }
        }
        Self {
            ordered,
            by_session,
        }
    }

    fn for_session(&self, provider: UsageProvider, id: &str) -> Option<&ListedFile> {
        // Older and user-supplied Codex ids can have an arbitrary suffix length.
        if provider == UsageProvider::Codex && id.len() != 36 {
            return self
                .ordered
                .iter()
                .find(|file| codex::rollout_matches_session(&file.path, id));
        }
        self.by_session.get(id).map(|&index| &self.ordered[index])
    }
}

/// What one answer of a conversation used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AnswerUsage {
    pub at: UtcTimestamp,
    pub used: consumption::ConsumptionBreakdown,
    /// Tells the answer apart where a copied conversation holds it again.
    pub answer: Option<u64>,
    pub subagent: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversationUsage {
    pub answers: Vec<AnswerUsage>,
    /// The transcript told of every answer what it used.
    pub complete: bool,
}

/// A single poller's summaries, shared by account, session and consumption reads.
/// Directory indexes are rebuilt once per poll so newly created files are visible.
#[derive(Default)]
pub struct UsageCache {
    codex: JsonlCache<CodexTranscript>,
    claude: JsonlCache<ClaudeTranscript>,
    grok: JsonlCache<GrokLog>,
    transcript_paths: HashMap<UsageProvider, HashMap<PathBuf, TranscriptPaths>>,
    listings: HashMap<(UsageProvider, PathBuf), ListingMemory>,
    open_conversations: HashSet<String>,
    active_paths: HashSet<PathBuf>,
    consumption_paths: HashMap<UsageProvider, HashSet<PathBuf>>,
}

impl UsageCache {
    /// The provider conversations of the Sessions that are open now. Theirs are
    /// the transcripts that may grow at any time.
    pub fn note_open_conversations(&mut self, ids: HashSet<String>) {
        self.open_conversations = ids;
    }

    /// Look at every transcript in the next listing.
    pub fn look_at_every_transcript(&mut self) {
        self.listings.clear();
    }

    /// Look at the transcripts of the last day in the next listing. The older
    /// ones are looked at too, but less often.
    pub fn look_at_recent_transcripts(&mut self) {
        for listing in self.listings.values_mut() {
            listing.look_at_recent();
        }
    }

    pub fn begin_poll(&mut self) {
        self.transcript_paths.clear();
        self.active_paths.clear();
    }

    /// Keep current session/account files and the most recent consumption scan.
    /// The latter runs less often, so its offsets survive intervening ticks.
    pub fn end_poll(&mut self) {
        let mut keep = self.active_paths.clone();
        for paths in self.consumption_paths.values() {
            keep.extend(paths.iter().cloned());
        }
        self.codex.retain(|path| keep.contains(path));
        self.claude.retain(|path| keep.contains(path));
        self.grok.retain(|path| keep.contains(path));
    }

    fn paths(&mut self, home: &Path, provider: UsageProvider) -> &TranscriptPaths {
        self.transcript_paths
            .entry(provider)
            .or_default()
            .entry(home.to_owned())
            .or_insert_with(|| {
                let memory = self
                    .listings
                    .entry((provider, home.to_owned()))
                    .or_default();
                TranscriptPaths::list(home, provider, memory, &self.open_conversations)
            })
    }

    pub fn codex_session(&mut self, home: &Path, session_id: &str) -> Option<SessionUsage> {
        let file = self
            .paths(home, UsageProvider::Codex)
            .for_session(UsageProvider::Codex, session_id)?
            .clone();
        self.active_paths.insert(file.path.clone());
        let mut usage = self
            .codex
            .read_listed(&file, CodexTranscript::apply)?
            .session
            .clone();
        usage.session_id = session_id.to_owned();
        usage.provider_session_id = Some(session_id.to_owned());
        // Incremental parsing restores the model from a separate line. Apply
        // the estimate to the returned snapshot, keeping reported windows intact.
        usage.context_limit_tokens = usage.context_limit_tokens.or_else(|| {
            usage
                .model
                .as_deref()
                .and_then(model_context::context_limit)
        });
        usage.context_left_pct =
            SessionUsage::context_left_from(usage.context_used_tokens, usage.context_limit_tokens);
        Some(usage)
    }

    pub fn codex_session_at(
        &mut self,
        home: &Path,
        session_id: &str,
        now: UtcTimestamp,
    ) -> Option<SessionUsage> {
        let mut usage = self.codex_session(home, session_id)?;
        self.project_session_telemetry_at(home, &mut usage, now);
        Some(usage)
    }

    pub fn claude_session(&mut self, home: &Path, session_id: &str) -> Option<SessionUsage> {
        let file = self
            .paths(home, UsageProvider::ClaudeCode)
            .for_session(UsageProvider::ClaudeCode, session_id)?
            .clone();
        self.active_paths.insert(file.path.clone());
        let mut usage = self
            .claude
            .read_listed(&file, ClaudeTranscript::apply)?
            .session
            .clone();
        usage.session_id = session_id.to_owned();
        usage.provider_session_id = Some(session_id.to_owned());
        Some(usage)
    }

    pub fn claude_session_at(
        &mut self,
        home: &Path,
        session_id: &str,
        now: UtcTimestamp,
    ) -> Option<SessionUsage> {
        let mut usage = self.claude_session(home, session_id)?;
        self.project_session_telemetry_at(home, &mut usage, now);
        Some(usage)
    }

    /// Project a previously read conversation at a shared observation boundary.
    /// No filesystem reads may occur after that clock is captured: newly appended
    /// events belong to the next observation, not to a falsely future-dated one.
    pub fn project_session_telemetry_at(
        &self,
        home: &Path,
        usage: &mut SessionUsage,
        now: UtcTimestamp,
    ) {
        let Some(session_id) = usage.provider_session_id.as_deref() else {
            return;
        };
        let path = self
            .transcript_paths
            .get(&usage.provider)
            .and_then(|homes| homes.get(home))
            .and_then(|paths| paths.for_session(usage.provider, session_id))
            .map(|file| &file.path);
        usage.telemetry = match usage.provider {
            UsageProvider::Codex => path
                .and_then(|path| self.codex.cached(path))
                .filter(|summary| usage.state == UsageState::Ok || !summary.events.is_empty())
                .map(|summary| {
                    consumption::session_telemetry(
                        usage.provider,
                        &summary.events,
                        summary.span(),
                        summary.observed_at,
                        summary.incomplete,
                        usage.active,
                        now,
                    )
                }),
            UsageProvider::ClaudeCode => path
                .and_then(|path| self.claude.cached(path))
                .filter(|_| usage.state == UsageState::Ok)
                .map(|summary| {
                    consumption::session_telemetry(
                        usage.provider,
                        &summary.events,
                        summary.span(),
                        summary.observed_at,
                        summary.incomplete,
                        usage.active,
                        now,
                    )
                }),
            _ => None,
        };
    }

    pub fn codex_account_since(
        &mut self,
        home: &Path,
        now: UtcTimestamp,
        authenticated_at: Option<UtcTimestamp>,
    ) -> ProviderUsage {
        self.codex_account_matching(home, now, authenticated_at, None, |_, _| true)
    }

    /// Like [`Self::codex_account_since`], reading only what `ran` says is the
    /// account's: a rollout, and in it what was said at a time. Account homes
    /// share one `sessions/` directory (Issue #7841), and one conversation can
    /// go on from one account to another.
    pub fn codex_account_matching(
        &mut self,
        home: &Path,
        now: UtcTimestamp,
        authenticated_at: Option<UtcTimestamp>,
        answered: Option<(codex::CodexAccount, UtcTimestamp)>,
        ran: impl Fn(&Path, Option<UtcTimestamp>) -> bool,
    ) -> ProviderUsage {
        codex::read_codex_account_with(home, now, authenticated_at, || {
            let paths: Vec<_> = self
                .paths(home, UsageProvider::Codex)
                .ordered
                .iter()
                .filter(|file| ran(&file.path, None))
                .take(8)
                .cloned()
                .collect();
            paths
                .iter()
                .filter_map(|file| {
                    self.active_paths.insert(file.path.clone());
                    let read = self.codex.read_listed(file, CodexTranscript::apply)?;
                    let mut said = read.accounts.iter().rev();
                    let (account, at) =
                        said.find(|(_, at)| at.is_none() || ran(&file.path, *at))?;
                    Some((account.clone()?, *at))
                })
                .chain(answered.map(|(account, at)| (account, Some(at))))
                .collect()
        })
    }

    /// What every answer of one conversation used, in the order they came, or
    /// `None` without a transcript that says so. Those of Claude's subagents are
    /// in files beside the transcript and follow after its own.
    pub fn conversation_answers(
        &mut self,
        home: &Path,
        provider: UsageProvider,
        id: &str,
    ) -> Option<ConversationUsage> {
        if provider == UsageProvider::GrokBuild {
            return grok::conversation_usage(home, id);
        }
        let mut complete = true;
        let file = self
            .paths(home, provider)
            .for_session(provider, id)?
            .clone();
        self.active_paths.insert(file.path.clone());
        let answers = match provider {
            UsageProvider::Codex => {
                let read = self.codex.read_listed(&file, CodexTranscript::apply)?;
                complete = !read.incomplete;
                let own = read.events.iter().map(|(at, used)| AnswerUsage {
                    at: *at,
                    used: *used,
                    answer: None,
                    subagent: false,
                });
                own.collect::<Vec<_>>()
            }
            UsageProvider::ClaudeCode => {
                let mut answers = Vec::new();
                let subagents = claude::subagent_transcripts(&file.path);
                for (file, subagent) in std::iter::once((file, false))
                    .chain(subagents.into_iter().map(|file| (file, true)))
                {
                    self.active_paths.insert(file.path.clone());
                    let read = self.claude.read_listed(&file, ClaudeTranscript::apply)?;
                    complete &= !read.incomplete;
                    answers.extend(read.events.iter().zip(&read.event_answers).map(
                        |((at, used), answer)| AnswerUsage {
                            at: *at,
                            used: *used,
                            answer: *answer,
                            subagent,
                        },
                    ));
                }
                answers
            }
            _ => return None,
        };
        (!answers.is_empty()).then_some(ConversationUsage { answers, complete })
    }

    pub fn codex_consumption(
        &mut self,
        home: &Path,
        week_start: UtcTimestamp,
        now: UtcTimestamp,
    ) -> ProviderConsumption {
        self.consumption(&[home], UsageProvider::Codex, week_start, now)
    }

    /// Over the homes of several accounts. An answer that a copied conversation
    /// has in two of them counts once.
    pub fn claude_consumption(
        &mut self,
        homes: &[&Path],
        week_start: UtcTimestamp,
        now: UtcTimestamp,
    ) -> ProviderConsumption {
        self.consumption(homes, UsageProvider::ClaudeCode, week_start, now)
    }

    /// Over the homes of several accounts, as for Claude.
    pub fn grok_consumption(
        &mut self,
        homes: &[&Path],
        week_start: UtcTimestamp,
        now: UtcTimestamp,
    ) -> ProviderConsumption {
        self.consumption(homes, UsageProvider::GrokBuild, week_start, now)
    }

    fn consumption(
        &mut self,
        homes: &[&Path],
        provider: UsageProvider,
        week_start: UtcTimestamp,
        now: UtcTimestamp,
    ) -> ProviderConsumption {
        let cutoff = SystemTime::now()
            .checked_sub(Duration::from_secs(
                consumption::RANGE_DAYS as u64 * 24 * 60 * 60,
            ))
            .unwrap_or(SystemTime::UNIX_EPOCH);
        let mut paths = Vec::new();
        let mut partial = false;
        for home in homes {
            let listed = self.paths(home, provider).ordered.iter();
            let mut recent = listed.filter(|file| file.modified >= cutoff);
            paths.extend(recent.by_ref().take(consumption::MAX_FILES).cloned());
            partial |= recent.next().is_some();
        }
        if homes.len() > 1 {
            super::incremental::sort_newest_first(&mut paths);
        }
        self.consumption_paths.insert(
            provider,
            paths.iter().map(|file| file.path.clone()).collect(),
        );
        let mut events = Vec::new();
        let mut answers = HashSet::new();
        for file in paths {
            match provider {
                UsageProvider::Codex => {
                    if let Some(summary) = self.codex.read_listed(&file, CodexTranscript::apply) {
                        events.extend_from_slice(&summary.events);
                    }
                }
                UsageProvider::ClaudeCode => {
                    if let Some(summary) = self.claude.read_listed(&file, ClaudeTranscript::apply) {
                        events.extend(
                            summary
                                .events
                                .iter()
                                .zip(&summary.event_answers)
                                .filter(|(_, answer)| {
                                    answer.is_none_or(|answer| answers.insert(answer))
                                })
                                .map(|(event, _)| *event),
                        );
                    }
                }
                UsageProvider::GrokBuild => {
                    if let Some(log) = self.grok.read_listed(&file, GrokLog::apply) {
                        partial |= log.incomplete;
                        let turns = log
                            .turns
                            .iter()
                            .filter(|turn| turn.answer.is_none_or(|answer| answers.insert(answer)));
                        events.extend(turns.map(|turn| (turn.at, turn.used)));
                    }
                }
                _ => {}
            }
        }
        ProviderConsumption {
            partial,
            ..consumption::aggregate(provider, events, week_start, now)
        }
    }

    pub fn bytes_read(&self) -> u64 {
        self.codex.bytes_read() + self.claude.bytes_read() + self.grok.bytes_read()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::{claude, codex, consumption};
    use std::{fs, io::Write};

    /// multi-account-pool-proxy AC-008: what Grok used is added up from its logs.
    #[test]
    fn grok_consumption_adds_up_the_turns_of_every_home_once() {
        let now = UtcTimestamp::now();
        let turn = |id: &str, output: u64| {
            serde_json::json!({"timestamp": now.timestamp(), "params": {"update": {
                "sessionUpdate": "turn_completed", "prompt_id": id,
                "usage": {"inputTokens": 100, "cachedReadTokens": 40, "outputTokens": output}}}})
            .to_string()
                + "\n"
        };
        let (first, second) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let write = |home: &Path, text: String| {
            let session = home.join("sessions/%2Frepo/s-1");
            fs::create_dir_all(&session).unwrap();
            fs::write(session.join("updates.jsonl"), text).unwrap();
            fs::write(session.join("summary.json"), "{}").unwrap();
        };
        write(first.path(), turn("p-1", 7));
        // The other account went on with a copy of the conversation.
        write(second.path(), turn("p-1", 7) + &turn("p-2", 5));
        let mut cache = UsageCache::default();
        let mut read = || {
            cache.begin_poll();
            let homes = [first.path(), second.path()];
            let read = cache.grok_consumption(&homes, now - SignedDuration::days(7), now);
            cache.end_poll();
            read
        };
        let sums = read();
        let today = sums.today;
        assert_eq!((today.input, today.cached, today.output), (120, 80, 12));
        assert_eq!(sums.this_week, today);
        assert!(!sums.partial);
        assert_eq!(read(), sums);

        // A turn whose use the log does not say makes the sums a lower bound.
        let silent = turn("p-3", 1).replace("inputTokens", "unnamed");
        write(first.path(), turn("p-1", 7) + &silent);
        let sums = read();
        assert_eq!((sums.today.output, sums.partial), (12, true));
    }

    /// Issue #8121: Codex ids of another length are found by their suffix.
    #[test]
    fn an_open_codex_conversation_with_an_old_style_id_is_looked_at_on_every_poll() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("sessions/2026/06/02");
        std::fs::create_dir_all(&dir).unwrap();
        let old = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000);
        let write = |id: &str, text: &str| {
            let path = dir.join(format!("rollout-2026-06-02T08-00-00-{id}.jsonl"));
            std::fs::write(&path, text).unwrap();
            let file = std::fs::File::options().write(true).open(path).unwrap();
            file.set_modified(old).unwrap();
        };
        let mut memory = ListingMemory::default();
        let open = HashSet::from(["legacy-session01".to_owned()]);
        let mut lengths = || {
            let provider = UsageProvider::Codex;
            let paths = TranscriptPaths::list(home.path(), provider, &mut memory, &open);
            ["legacy-session01", "legacy-session02"]
                .map(|id| paths.for_session(provider, id).unwrap().len)
        };
        write("legacy-session01", "1");
        write("legacy-session02", "1");
        assert_eq!(lengths(), [1, 1]);
        write("legacy-session01", "22");
        write("legacy-session02", "22");
        assert_eq!(lengths(), [2, 1]);
    }

    #[test]
    fn session_telemetry_keeps_thirty_minutes_and_does_not_mix_transcripts() {
        let home = tempfile::tempdir().unwrap();
        fs::create_dir(home.path().join("sessions")).unwrap();
        let line = |timestamp: &str,
                    (total_input, total_cached, total_output),
                    (input, cached, output)| {
            serde_json::json!({"timestamp": timestamp, "payload": {"type": "token_count", "info": {
                "total_token_usage": {"input_tokens": total_input, "cached_input_tokens": total_cached, "output_tokens": total_output},
                "last_token_usage": {"input_tokens": input, "cached_input_tokens": cached, "output_tokens": output}
            }}}).to_string() + "\n"
        };
        fs::write(
            home.path().join("sessions/rollout-owned.jsonl"),
            line("2026-10-15T12:00:59.999Z", (10, 4, 2), (10, 4, 2))
                + &line("2026-10-15T12:01:00Z", (30, 9, 5), (20, 5, 3))
                + &line("2026-10-15T12:28:00Z", (60, 15, 9), (30, 6, 4))
                + &line("2026-10-15T12:28:00Z", (60, 15, 9), (30, 6, 4)),
        )
        .unwrap();
        fs::write(
            home.path().join("sessions/rollout-other.jsonl"),
            line(
                "2026-10-15T12:29:00Z",
                (9000, 8000, 1000),
                (9000, 8000, 1000),
            ),
        )
        .unwrap();
        let now = UtcTimestamp::parse_rfc3339("2026-10-15T12:30:30Z").unwrap();
        let mut cache = UsageCache::default();
        let usage = cache.codex_session_at(home.path(), "owned", now).unwrap();
        let telemetry = usage.telemetry.unwrap();
        assert_eq!(telemetry.minute_buckets.len(), 30);
        assert_eq!(telemetry.minute_buckets[0].tokens, Some(23));
        assert_eq!(telemetry.minute_buckets[26].tokens, Some(0));
        assert_eq!(telemetry.minute_buckets[27].tokens, Some(34));
        assert_eq!(telemetry.today_tokens, Some(69));
        assert_eq!(telemetry.today_input_tokens, Some(60));
        assert_eq!(telemetry.today_cache_read_tokens, Some(15));
        assert_eq!(telemetry.today_output_tokens, Some(9));
        assert_eq!(
            telemetry.observed_at,
            Some(now - SignedDuration::seconds(150))
        );
        assert_eq!(telemetry.source, "codex_rollout");
        let bytes = cache.bytes_read();
        cache.begin_poll();
        assert!(cache.codex_session_at(home.path(), "owned", now).is_some());
        assert_eq!(cache.bytes_read(), bytes);
    }

    /// Claude Code writes an answer once per content block and repeats its
    /// usage; a continued conversation copies the answers before it.
    #[test]
    fn one_claude_answer_counts_once_however_many_lines_report_it() {
        let home = tempfile::tempdir().unwrap();
        let project = home.path().join("projects/project");
        fs::create_dir_all(&project).unwrap();
        let line = |id: &str, second: u32, output: u64| {
            serde_json::json!({
                "type": "assistant",
                "timestamp": format!("2026-10-15T12:00:{second:02}Z"),
                "requestId": format!("req_{id}"),
                "message": {"id": id, "usage": {
                    "input_tokens": 10, "output_tokens": output,
                    "cache_read_input_tokens": 100, "cache_creation_input_tokens": 5
                }}
            })
            .to_string()
                + "\n"
        };
        let first = line("msg_1", 0, 1) + &line("msg_2", 1, 7) + &line("msg_1", 2, 3);
        fs::write(project.join("one.jsonl"), &first).unwrap();
        let now = UtcTimestamp::parse_rfc3339("2026-10-15T12:30:30Z").unwrap();
        let mut cache = UsageCache::default();
        let read = |cache: &mut UsageCache| {
            cache.begin_poll();
            cache.claude_session_at(home.path(), "one", now).unwrap()
        };
        let usage = read(&mut cache);
        assert_eq!((usage.input_tokens, usage.output_tokens), (20, 10));
        assert_eq!(usage.total_tokens, 240);
        assert_eq!(usage.cache_read_tokens, Some(200));
        assert_eq!(usage.cache_creation_tokens, Some(10));
        assert_eq!(usage.telemetry.unwrap().today_tokens, Some(240));

        // The answer goes on after a poll.
        let last = line("msg_1", 3, 30);
        fs::OpenOptions::new()
            .append(true)
            .open(project.join("one.jsonl"))
            .unwrap()
            .write_all(last.as_bytes())
            .unwrap();
        let usage = read(&mut cache);
        assert_eq!((usage.input_tokens, usage.output_tokens), (20, 37));
        let whole = claude::parse_claude_transcript("one", &(first.clone() + &last));
        assert_eq!(usage.total_tokens, whole.total_tokens);
        assert_eq!(usage.cache_read_tokens, whole.cache_read_tokens);

        fs::write(
            project.join("two.jsonl"),
            first + &last + &line("msg_3", 4, 2),
        )
        .unwrap();
        cache.begin_poll();
        let week_start = now - SignedDuration::days(1);
        let consumption = cache.claude_consumption(&[home.path()], week_start, now);
        assert_eq!(consumption.this_week.input, 30);
        assert_eq!(consumption.this_week.output, 39);
        assert_eq!(consumption.this_week.cached, 315);

        // Another account's home holds a copy of the conversation and one more.
        let other = tempfile::tempdir().unwrap();
        let copied = other.path().join("projects/project");
        fs::create_dir_all(&copied).unwrap();
        fs::copy(project.join("two.jsonl"), copied.join("two.jsonl")).unwrap();
        fs::write(copied.join("three.jsonl"), line("msg_4", 5, 100)).unwrap();
        cache.begin_poll();
        let homes = [home.path(), other.path()];
        let both = cache.claude_consumption(&homes, week_start, now);
        assert_eq!((both.this_week.input, both.this_week.output), (40, 139));
    }

    /// provider-usage-and-rate-limits FR-026: what is left out is said.
    #[test]
    fn consumption_over_the_scan_limit_is_partial() {
        let home = tempfile::tempdir().unwrap();
        let project = home.path().join("projects/project");
        fs::create_dir_all(&project).unwrap();
        let conversation = |number: usize| {
            fs::write(project.join(format!("{number}.jsonl")), "{}\n").unwrap();
        };
        (1..=consumption::MAX_FILES).for_each(conversation);
        let now = UtcTimestamp::now();
        let mut cache = UsageCache::default();
        let mut partial = || {
            cache.begin_poll();
            cache.claude_consumption(&[home.path()], now, now).partial
        };
        assert!(!partial());
        conversation(0);
        assert!(partial());
    }

    #[test]
    fn session_telemetry_distinguishes_unobserved_minutes_from_measured_zero() {
        let home = tempfile::tempdir().unwrap();
        fs::create_dir_all(home.path().join("projects/project")).unwrap();
        let path = home.path().join("projects/project/session.jsonl");
        fs::write(&path, concat!(
            r#"{"timestamp":"2026-10-15T12:29:00Z","type":"assistant","message":{"usage":{"input_tokens":0,"output_tokens":0,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}}"#,
            "\n"
        )).unwrap();
        let now = UtcTimestamp::parse_rfc3339("2026-10-15T12:30:30Z").unwrap();
        let mut cache = UsageCache::default();
        let usage = cache
            .claude_session_at(home.path(), "session", now)
            .unwrap();
        let telemetry = usage.telemetry.unwrap();
        assert_eq!(telemetry.minute_buckets[27].tokens, None);
        assert_eq!(telemetry.minute_buckets[28].tokens, Some(0));
        assert_eq!(telemetry.today_tokens, Some(0));
        assert_eq!(usage.cache_read_tokens, Some(0));
        fs::OpenOptions::new().append(true).open(path).unwrap().write_all(
            b"{\"type\":\"assistant\",\"message\":{\"usage\":{\"input_tokens\":1,\"output_tokens\":1}}}\n"
        ).unwrap();
        cache.begin_poll();
        let usage = cache
            .claude_session_at(home.path(), "session", now)
            .unwrap();
        let telemetry = usage.telemetry.unwrap();
        assert_eq!(telemetry.quality, "partial");
        assert_eq!(telemetry.today_tokens, None);
        assert!(telemetry
            .minute_buckets
            .iter()
            .all(|bucket| bucket.tokens.is_none()));
        assert_eq!(usage.cache_read_tokens, None);
    }

    #[test]
    fn session_index_selects_the_first_rollout_in_poll_order() {
        let home = tempfile::tempdir().unwrap();
        let sessions = home.path().join("sessions");
        fs::create_dir(&sessions).unwrap();
        let id = "01234567-89ab-cdef-0123-456789abcdef";
        for prefix in ["rollout-first", "rollout-second"] {
            fs::write(sessions.join(format!("{prefix}-{id}.jsonl")), "").unwrap();
        }
        let paths = TranscriptPaths::list(
            home.path(),
            UsageProvider::Codex,
            &mut Default::default(),
            &Default::default(),
        );
        assert_eq!(paths.ordered.len(), 2);
        assert_eq!(
            paths.for_session(UsageProvider::Codex, id),
            paths.ordered.first()
        );
    }

    #[test]
    fn cached_and_stateless_session_readers_match_the_exact_rollout_id() {
        let home = tempfile::tempdir().unwrap();
        let sessions = home.path().join("sessions");
        fs::create_dir(&sessions).unwrap();
        let exact = sessions.join("rollout-older-short-id.jsonl");
        let distractor = sessions.join("rollout-newer-short-id-extra.jsonl");
        let text = r#"{"payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":100}}}}"#;
        fs::write(&exact, text).unwrap();
        fs::write(&distractor, text.replace("100", "900")).unwrap();
        for (path, seconds) in [(&exact, 1), (&distractor, 2)] {
            fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_times(
                    fs::FileTimes::new().set_modified(
                        std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(seconds),
                    ),
                )
                .unwrap();
        }
        let expected = Some(codex::parse_codex_session("short-id", text));
        let mut cache = UsageCache::default();
        assert_eq!(cache.codex_session(home.path(), "short-id"), expected);
        assert_eq!(codex::read_codex_session(home.path(), "short-id"), expected);
        fs::remove_file(exact).unwrap();
        cache.begin_poll();
        assert!(cache.codex_session(home.path(), "short-id").is_none());
        assert!(codex::read_codex_session(home.path(), "short-id").is_none());
    }

    /// Issue #8121: a host keeps the transcript of every conversation it ran.
    #[test]
    fn a_poll_opens_only_the_transcripts_that_changed() {
        let home = tempfile::tempdir().unwrap();
        let codex_dir = home.path().join("sessions/2026/10/15");
        let claude_dir = home.path().join("projects/project");
        fs::create_dir_all(&codex_dir).unwrap();
        fs::create_dir_all(&claude_dir).unwrap();
        let codex_file = |id: usize| codex_dir.join(format!("rollout-test-{id:036}.jsonl"));
        let claude_file = |id: usize| claude_dir.join(format!("{id:036}.jsonl"));
        for id in 0..5 {
            fs::write(codex_file(id), "{\"payload\":{\"model\":\"gpt-5\"}}\n").unwrap();
            fs::write(claude_file(id), "{\"type\":\"assistant\"}\n").unwrap();
        }
        let mut cache = UsageCache::default();
        let mut poll = || {
            let before = cache.codex.opened + cache.claude.opened;
            cache.begin_poll();
            for id in 0..5 {
                let id = format!("{id:036}");
                assert!(cache.codex_session(home.path(), &id).is_some());
                assert!(cache.claude_session(home.path(), &id).is_some());
            }
            cache.end_poll();
            cache.codex.opened + cache.claude.opened - before
        };
        assert_eq!(poll(), 10);
        assert_eq!(poll(), 0);
        for file in [codex_file(3), claude_file(4)] {
            let mut file = fs::OpenOptions::new().append(true).open(file).unwrap();
            file.write_all(b"{\"type\":\"later\"}\n").unwrap();
        }
        assert_eq!(poll(), 2);
    }

    #[test]
    fn cached_transcripts_match_full_read_and_only_read_appended_bytes() {
        let temp = tempfile::tempdir().unwrap();
        let codex_home = temp.path().join("codex");
        let claude_home = temp.path().join("claude");
        fs::create_dir_all(codex_home.join("sessions")).unwrap();
        fs::create_dir_all(claude_home.join("projects/project")).unwrap();
        let cx = codex_home.join("sessions/rollout-test-cx.jsonl");
        let cc = claude_home.join("projects/project/cc.jsonl");
        let cx_first = concat!(
            "{\"payload\":{\"model\":\"gpt-5\"}}\n",
            "{\"timestamp\":\"2026-10-15T00:00:00Z\",\"payload\":{\"type\":\"token_count\",\"info\":{\"total_token_usage\":{\"input_tokens\":100,\"output_tokens\":20},\"last_token_usage\":{\"input_tokens\":10,\"output_tokens\":2},\"model_context_window\":1000},\"rate_limits\":{\"primary\":{\"used_percent\":12,\"window_minutes\":300,\"resets_in_seconds\":60}}}}\n"
        );
        let cc_first = "{\"timestamp\":\"2026-10-15T00:00:00Z\",\"type\":\"assistant\",\"message\":{\"model\":\"claude-sonnet-4\",\"usage\":{\"input_tokens\":10,\"output_tokens\":2,\"cache_read_input_tokens\":5}}}\n";
        fs::write(&cx, cx_first).unwrap();
        fs::write(&cc, cc_first).unwrap();
        fs::write(
            codex_home.join("auth.json"),
            r#"{"tokens":{"account_id":"fixture-account"}}"#,
        )
        .unwrap();
        let now = UtcTimestamp::parse_rfc3339("2026-10-15T01:00:00Z").unwrap();
        let boundary = Some(now - SignedDuration::days(1));
        let mut cache = UsageCache::default();
        assert_eq!(
            cache.codex_session(&codex_home, "cx"),
            codex::read_codex_session(&codex_home, "cx")
        );
        assert_eq!(
            cache.claude_session(&claude_home, "cc"),
            claude::read_claude_session(&claude_home, "cc")
        );
        let bytes = cache.bytes_read();
        assert_eq!(
            cache.codex_account_since(&codex_home, now, boundary),
            codex::read_codex_account_since(&codex_home, now, boundary)
        );
        cache.end_poll();
        cache.begin_poll();
        assert_eq!(
            cache.codex_session(&codex_home, "cx"),
            codex::read_codex_session(&codex_home, "cx")
        );
        assert_eq!(
            cache.claude_session(&claude_home, "cc"),
            claude::read_claude_session(&claude_home, "cc")
        );
        assert_eq!(
            cache.bytes_read(),
            bytes,
            "unchanged poll reads no transcript bytes"
        );
        let cx_tail = concat!(
            "{\"payload\":{\"type\":\"token_count\",\"model\":\"gpt-6-astra\",\"info\":{\"total_token_usage\":{\"input_tokens\":200,\"output_tokens\":30}}}}\n",
            "{\"payload\":{\"model\":\"some-future-model\"}}\n",
        );
        let cc_tail = "{\"type\":\"assistant\",\"message\":{\"usage\":{\"input_tokens\":20,\"output_tokens\":3}}}\n";
        fs::OpenOptions::new()
            .append(true)
            .open(&cx)
            .unwrap()
            .write_all(cx_tail.as_bytes())
            .unwrap();
        fs::OpenOptions::new()
            .append(true)
            .open(&cc)
            .unwrap()
            .write_all(cc_tail.as_bytes())
            .unwrap();
        cache.begin_poll();
        assert_eq!(
            cache.codex_session(&codex_home, "cx"),
            codex::read_codex_session(&codex_home, "cx")
        );
        assert_eq!(
            cache.claude_session(&claude_home, "cc"),
            claude::read_claude_session(&claude_home, "cc")
        );
        assert_eq!(
            cache.bytes_read() - bytes,
            (cx_tail.len() + cc_tail.len()) as u64
        );
        assert_eq!(
            cache.codex_account_since(&codex_home, now, boundary),
            codex::read_codex_account_since(&codex_home, now, boundary)
        );
        assert_eq!(
            cache.codex_account_since(&codex_home, now, Some(now)),
            codex::read_codex_account_since(&codex_home, now, Some(now))
        );
        let week = now - SignedDuration::days(7);
        assert_eq!(
            cache.codex_consumption(&codex_home, week, now),
            consumption::read_codex_consumption(&codex_home, week, now)
        );
        assert_eq!(
            cache.claude_consumption(&[&claude_home], week, now),
            consumption::read_claude_consumption(&claude_home, week, now)
        );
        assert_eq!(
            cache.bytes_read() - bytes,
            (cx_tail.len() + cc_tail.len()) as u64,
            "consumption reuses session summaries"
        );
        fs::write(&cc, cc_first).unwrap();
        cache.begin_poll();
        assert_eq!(
            cache.claude_session(&claude_home, "cc"),
            claude::read_claude_session(&claude_home, "cc")
        );
        fs::remove_file(&cx).unwrap();
        cache.begin_poll();
        assert!(cache.codex_session(&codex_home, "cx").is_none());
    }
}
