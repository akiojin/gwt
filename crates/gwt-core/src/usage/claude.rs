//! Claude Code usage readers (SPEC-2970 FR-004/FR-005/FR-006/FR-017).
//!
//! Two sources, asymmetric:
//! - account-level: undocumented `GET /api/oauth/usage` with the OAuth token
//!   from `~/.claude/.credentials.json` (or macOS Keychain). Opt-in only.
//! - per-session: local transcript JSONL under
//!   `~/.claude/projects/<encoded-cwd>/<session-id>.jsonl`. No network / no
//!   credentials, so always available.

use std::borrow::Borrow;
use std::fs;
use std::path::{Path, PathBuf};

use crate::timestamp::UtcTimestamp;
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::incremental::{sort_newest_first, ListedFile};
use super::model_context;
use super::types::{
    ExtraUsage, ProviderUsage, SessionUsage, UsageProvider, UsageState, UsageWindow, WindowKind,
};

const OAUTH_USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";

/// Account windows parsed from the `/api/oauth/usage` response body.
#[derive(Debug, Clone, PartialEq)]
pub struct ClaudeAccount {
    pub windows: Vec<UsageWindow>,
    pub extra_usage: Option<ExtraUsage>,
    pub limit_reached: bool,
}

/// OAuth credentials resolved from disk or Keychain.
#[derive(Debug, Clone, PartialEq)]
pub struct ClaudeCreds {
    pub access_token: String,
    pub account_id: Option<String>,
    pub subscription_type: Option<String>,
    pub account_label: Option<String>,
}

fn claude_window(obj: &Value, kind: WindowKind, _now: UtcTimestamp) -> Option<UsageWindow> {
    if obj.is_null() {
        return None;
    }
    let util = obj.get("utilization").and_then(Value::as_f64)? as f32;
    let reset = obj
        .get("resets_at")
        .and_then(Value::as_str)
        .and_then(UtcTimestamp::parse_rfc3339);
    Some(UsageWindow::new(kind, util, reset))
}

/// Parse the `/api/oauth/usage` JSON body into account windows. Missing/`null`
/// sub-windows (e.g. `seven_day_opus`) are skipped.
pub fn parse_oauth_usage(body: &str, now: UtcTimestamp) -> Option<ClaudeAccount> {
    let v: Value = serde_json::from_str(body).ok()?;
    let mut windows = Vec::new();
    for (key, kind) in [
        ("five_hour", WindowKind::FiveHour),
        ("seven_day", WindowKind::Weekly),
        ("seven_day_opus", WindowKind::OpusWeekly),
        ("seven_day_sonnet", WindowKind::SonnetWeekly),
        ("seven_day_overage_included", WindowKind::FableWeekly),
    ] {
        if let Some(obj) = v.get(key) {
            if let Some(w) = claude_window(obj, kind, now) {
                windows.push(w);
            }
        }
    }
    // Older CLI schemas expose model_scoped; the live endpoint exposes raw
    // weekly_scoped limits. Prefer a named window when both are present.
    if !windows.iter().any(|w| w.kind == WindowKind::FableWeekly) {
        let live = v
            .get("limits")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find(|limit| {
                limit.get("kind").and_then(Value::as_str) == Some("weekly_scoped")
                    && limit
                        .pointer("/scope/model/display_name")
                        .and_then(Value::as_str)
                        .is_some_and(|name| name.eq_ignore_ascii_case("Fable"))
                    && limit.pointer("/scope/surface").is_none_or(Value::is_null)
            })
            .and_then(|limit| {
                let normalized = serde_json::json!({
                    "utilization": limit.get("percent"),
                    "resets_at": limit.get("resets_at"),
                });
                claude_window(&normalized, WindowKind::FableWeekly, now)
            });
        let fable = live.or_else(|| {
            v.get("model_scoped")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .find(|limit| {
                    limit
                        .get("display_name")
                        .and_then(Value::as_str)
                        .is_some_and(|name| name.eq_ignore_ascii_case("Fable"))
                })
                .and_then(|limit| claude_window(limit, WindowKind::FableWeekly, now))
        });
        if let Some(fable) = fable {
            windows.push(fable);
        }
    }
    let extra_usage = match v.get("extra_usage") {
        None | Some(Value::Null) => None,
        Some(extra) => {
            let mut extra = serde_json::from_value::<ExtraUsage>(extra.clone()).ok()?;
            extra.utilization = extra.utilization.map(super::types::clamp_percent);
            Some(extra)
        }
    };
    if windows.is_empty() && extra_usage.is_none() {
        return None;
    }
    let limit_reached = windows.iter().any(|w| {
        matches!(w.kind, WindowKind::FiveHour | WindowKind::Weekly) && w.used_percent >= 100.0
    });
    Some(ClaudeAccount {
        windows,
        extra_usage,
        limit_reached,
    })
}

/// Parse OAuth credentials JSON (`{ claudeAiOauth: { accessToken, ... } }`).
pub fn parse_creds_json(body: &str) -> Option<ClaudeCreds> {
    let v: Value = serde_json::from_str(body).ok()?;
    let oauth = v.get("claudeAiOauth").unwrap_or(&v);
    let access_token = oauth
        .get("accessToken")
        .and_then(Value::as_str)?
        .to_string();
    if access_token.is_empty() {
        return None;
    }
    let subscription_type = oauth
        .get("subscriptionType")
        .and_then(Value::as_str)
        .map(str::to_string);
    let account_label = ["email", "name"].into_iter().find_map(|key| {
        oauth
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    });
    Some(ClaudeCreds {
        account_id: Some(stable_account_identity(&v).unwrap_or_else(|| {
            format!(
                "{:x}",
                Sha256::digest(format!("claude:credential:{access_token}"))
            )
        })),
        access_token,
        subscription_type,
        account_label,
    })
}

fn stable_account_identity(value: &Value) -> Option<String> {
    let account = value
        .get("oauthAccount")
        .or_else(|| value.get("claudeAiOauth"))
        .unwrap_or(value);
    let id = ["accountUuid", "accountId", "account_id"]
        .into_iter()
        .find_map(|key| {
            account
                .get(key)
                .and_then(Value::as_str)
                .filter(|value| !value.trim().is_empty())
        })?;
    let organization = account
        .get("organizationUuid")
        .and_then(Value::as_str)
        .unwrap_or("");
    Some(format!(
        "{:x}",
        Sha256::digest(format!("claude:account:{id}:{organization}"))
    ))
}

fn creds_from_file(home: &Path) -> Option<ClaudeCreds> {
    let text = fs::read_to_string(home.join(".credentials.json")).ok()?;
    parse_creds_json(&text)
}

/// The Keychain item Claude Code keeps its OAuth credentials in. With
/// `CLAUDE_CONFIG_DIR` set, Claude Code suffixes the item with the first 8 hex
/// digits of the directory's SHA-256, so every credential home has its own
/// item (Issue #7841). `None` is the default home's item.
pub fn claude_keychain_service(config_dir: Option<&Path>) -> String {
    match config_dir {
        None => "Claude Code-credentials".to_string(),
        Some(dir) => {
            let digest = format!("{:x}", Sha256::digest(dir.to_string_lossy().as_bytes()));
            format!("Claude Code-credentials-{}", &digest[..8])
        }
    }
}

#[cfg(target_os = "macos")]
fn creds_from_keychain(service: &str) -> Option<ClaudeCreds> {
    let out = crate::process::hidden_command("security")
        .args(["find-generic-password", "-s", service, "-w"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8(out.stdout).ok()?;
    parse_creds_json(text.trim())
}

#[cfg(not(target_os = "macos"))]
fn creds_from_keychain(_service: &str) -> Option<ClaudeCreds> {
    None
}

/// When Claude Code last wrote the sign-in of `home` (`config_dir` as for
/// [`claude_keychain_service`]). Only the date is read, never the sign-in.
/// `None` when this computer does not tell it.
pub fn sign_in_written_at(home: &Path, config_dir: Option<&Path>) -> Option<UtcTimestamp> {
    let file = creds_from_file(home)
        .and_then(|_| fs::metadata(home.join(".credentials.json")).ok())
        .and_then(|file| file.modified().ok())
        .map(UtcTimestamp::from);
    file.max(keychain_item_written_at(&claude_keychain_service(
        config_dir,
    )))
}

/// Without `-w`, `security` prints the attributes alone and asks for nothing.
#[cfg(target_os = "macos")]
fn keychain_item_written_at(service: &str) -> Option<UtcTimestamp> {
    let out = crate::process::hidden_command("security")
        .args(["find-generic-password", "-s", service])
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| keychain_modification_date(&String::from_utf8_lossy(&out.stdout)))?
}

#[cfg(not(target_os = "macos"))]
fn keychain_item_written_at(_service: &str) -> Option<UtcTimestamp> {
    None
}

/// The date in `"mdat"<timedate>=0x…  "20261227030455Z\000"`.
#[cfg(any(target_os = "macos", test))]
fn keychain_modification_date(attributes: &str) -> Option<UtcTimestamp> {
    let line = attributes
        .lines()
        .find(|line| line.trim_start().starts_with("\"mdat\""))?;
    let digits = line.rsplit('"').nth(1)?.split('Z').next()?;
    if digits.len() != 14 || !digits.bytes().all(|digit| digit.is_ascii_digit()) {
        return None;
    }
    let part = |range: std::ops::Range<usize>| &digits[range];
    UtcTimestamp::parse_rfc3339(&format!(
        "{}-{}-{}T{}:{}:{}Z",
        part(0..4),
        part(4..6),
        part(6..8),
        part(8..10),
        part(10..12),
        part(12..14)
    ))
}

/// Resolve Claude OAuth credentials. On macOS the Keychain holds the live
/// (refreshed) token while `~/.claude/.credentials.json` can be stale and
/// expired — yielding 401s — so the Keychain is preferred and the file is the
/// fallback. On other platforms the Keychain reader is a no-op and the file is
/// authoritative.
pub fn resolve_claude_creds(home: &Path) -> Option<ClaudeCreds> {
    resolve_claude_creds_in(home, None)
}

/// Resolve the credentials of the account whose `CLAUDE_CONFIG_DIR` is
/// `config_dir` (Issue #7841). Only that home's own Keychain item and file are
/// read, so another account's token is never used for it.
pub fn resolve_claude_config_dir_creds(config_dir: &Path) -> Option<ClaudeCreds> {
    resolve_claude_creds_in(config_dir, Some(config_dir))
}

fn resolve_claude_creds_in(home: &Path, config_dir: Option<&Path>) -> Option<ClaudeCreds> {
    let mut creds = creds_from_keychain(&claude_keychain_service(config_dir))
        .or_else(|| creds_from_file(home))?;
    if let Some(identity) = read_profile_account_identity(home) {
        creds.account_id = Some(identity);
    }
    Some(creds)
}

/// The opaque fingerprint of the account signed in to `home`, read only from
/// Claude's profile metadata. Tokens are never read, so a token refresh keeps
/// the value while a sign-in as another account changes it. `None` means the
/// identity cannot be confirmed.
pub fn read_profile_account_identity(home: &Path) -> Option<String> {
    stable_account_identity(&read_profile(home)?)
}

/// The email address of the account signed in to `home`, to show the person
/// which one it is. Read from the same metadata; tokens are never read.
pub fn read_profile_account_email(home: &Path) -> Option<String> {
    read_profile(home)?["oauthAccount"]["emailAddress"]
        .as_str()
        .map(str::trim)
        .filter(|email| !email.is_empty())
        .map(str::to_owned)
}

fn read_profile(home: &Path) -> Option<Value> {
    // Claude stores account metadata separately from refreshed OAuth tokens.
    let profile = if home.file_name().is_some_and(|name| name == ".claude") {
        home.with_extension("json")
    } else {
        home.join(".claude.json")
    };
    fs::read_to_string(profile)
        .ok()
        .and_then(|body| serde_json::from_str(&body).ok())
}

/// Resolve only local credentials/metadata, exposing an opaque fingerprint.
pub fn read_auth_account_identity(home: &Path) -> Option<String> {
    resolve_claude_creds(home)?.account_id
}

/// Build the `User-Agent` from the installed `claude --version`
/// (`"2.1.159 (Claude Code)"` → `claude-code/2.1.159`).
pub fn claude_user_agent() -> Result<String, String> {
    let request = crate::process::ProcessPlanRequest::new("claude").arg("--version");
    let mut command =
        crate::process::resolved_command(request).map_err(|error| error.to_string())?;
    let output = command.output().map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(format!("claude --version exited with {}", output.status));
    }
    let raw = String::from_utf8(output.stdout).map_err(|error| error.to_string())?;
    claude_user_agent_from_version_text(&raw)
}

fn claude_user_agent_from_version_text(raw: &str) -> Result<String, String> {
    let token = raw
        .split_whitespace()
        .next()
        .ok_or_else(|| "claude --version returned empty output".to_string())?;
    let token = token.strip_prefix('v').unwrap_or(token);
    let version = semver::Version::parse(token)
        .map_err(|_| format!("claude --version returned invalid semver: {token}"))?;
    Ok(format!("claude-code/{version}"))
}

/// Map a non-success HTTP status to a degraded [`UsageState`].
pub fn map_status_to_state(status: u16) -> UsageState {
    let reason = match status {
        401 | 403 => "auth expired".to_string(),
        429 => "rate limited (429)".to_string(),
        other => format!("http {other}"),
    };
    UsageState::Unavailable { reason }
}

/// How long the endpoint may take to answer. Every row of the usage waits for
/// this one, and so does the notice that a limit is over.
const ANSWER_LIMIT: std::time::Duration = std::time::Duration::from_secs(15);

/// Fetch account usage from the undocumented OAuth usage endpoint.
pub async fn fetch_claude_account(
    creds: &ClaudeCreds,
    user_agent: &str,
    now: UtcTimestamp,
) -> ProviderUsage {
    fetch_claude_account_from(OAUTH_USAGE_URL, ANSWER_LIMIT, creds, user_agent, now).await
}

async fn fetch_claude_account_from(
    url: &str,
    answer_limit: std::time::Duration,
    creds: &ClaudeCreds,
    user_agent: &str,
    now: UtcTimestamp,
) -> ProviderUsage {
    let plan = creds.subscription_type.clone();
    let account_label = creds.account_label.clone();
    let account_id = creds.account_id.clone();
    let client = reqwest::Client::new();
    let resp = client
        .get(url)
        .timeout(answer_limit)
        .header(
            reqwest::header::AUTHORIZATION,
            format!("Bearer {}", creds.access_token),
        )
        .header("anthropic-beta", "oauth-2025-04-20")
        .header(reqwest::header::USER_AGENT, user_agent)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .send()
        .await;

    match resp {
        Ok(r) if r.status().is_success() => {
            let body = r.text().await.unwrap_or_default();
            match parse_oauth_usage(&body, now) {
                Some(acc) => ProviderUsage {
                    provider: UsageProvider::ClaudeCode,
                    pool_account_id: None,
                    last_limit: None,
                    account_id,
                    account_label,
                    plan,
                    extra_usage: acc.extra_usage,
                    credits: None,
                    windows: acc.windows,
                    limit_reached: acc.limit_reached,
                    state: UsageState::Ok,
                    fetched_at: Some(now),
                },
                None => ProviderUsage {
                    provider: UsageProvider::ClaudeCode,
                    pool_account_id: None,
                    last_limit: None,
                    account_id,
                    account_label,
                    plan,
                    extra_usage: None,
                    credits: None,
                    windows: Vec::new(),
                    limit_reached: false,
                    state: UsageState::Unavailable {
                        reason: "unparseable usage".to_string(),
                    },
                    fetched_at: Some(now),
                },
            }
        }
        Ok(r) => ProviderUsage {
            provider: UsageProvider::ClaudeCode,
            pool_account_id: None,
            last_limit: None,
            account_id,
            account_label,
            plan,
            extra_usage: None,
            credits: None,
            windows: Vec::new(),
            limit_reached: false,
            state: map_status_to_state(r.status().as_u16()),
            fetched_at: Some(now),
        },
        Err(_) => ProviderUsage {
            provider: UsageProvider::ClaudeCode,
            pool_account_id: None,
            last_limit: None,
            account_id,
            account_label,
            plan,
            extra_usage: None,
            credits: None,
            windows: Vec::new(),
            limit_reached: false,
            state: UsageState::Unavailable {
                reason: "request failed".to_string(),
            },
            fetched_at: Some(now),
        },
    }
}

/// How many answers back a transcript line may still belong to. The lines of
/// one answer are written close together; a subagent's answers and tool results
/// can come between them.
const RECENT_ANSWERS: usize = 32;

/// Which answer an `assistant` line reports, as a hash of its message and
/// request ids. Claude Code writes one line per content block and repeats the
/// answer's usage on each, so the lines share one count.
pub(super) fn answer_key(line: &Value) -> Option<u64> {
    let id = line
        .get("message")?
        .get("id")?
        .as_str()
        .filter(|id| !id.is_empty())?;
    let request = line.get("requestId").and_then(Value::as_str);
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    std::hash::Hash::hash(&(id, request), &mut hasher);
    Some(std::hash::Hasher::finish(&hasher))
}

/// What was last counted for each of the most recent answers.
pub(super) struct RecentAnswers<T>(std::collections::VecDeque<(u64, T)>);

impl<T> Default for RecentAnswers<T> {
    fn default() -> Self {
        Self(std::collections::VecDeque::new())
    }
}

impl<T> RecentAnswers<T> {
    /// Remember `value` for the answer and return what it replaces. A line
    /// that names no answer replaces nothing.
    pub(super) fn replace(&mut self, answer: Option<u64>, value: T) -> Option<T> {
        let answer = answer?;
        if let Some((_, counted)) = self.0.iter_mut().rev().find(|(key, _)| *key == answer) {
            return Some(std::mem::replace(counted, value));
        }
        if self.0.len() == RECENT_ANSWERS {
            self.0.pop_front();
        }
        self.0.push_back((answer, value));
        None
    }

    pub(super) fn get(&self, answer: u64) -> Option<&T> {
        self.0
            .iter()
            .rev()
            .find(|(key, _)| *key == answer)
            .map(|(_, value)| value)
    }
}

/// Parse per-session usage from Claude transcript JSONL text.
pub fn parse_claude_transcript(session_id: &str, jsonl: &str) -> SessionUsage {
    let records = jsonl
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .filter_map(|line| serde_json::from_str::<Value>(line).ok());
    usage_of_records(session_id, records)
}

/// The same, from lines that were parsed already.
pub(super) fn usage_of_records<R: Borrow<Value>>(
    session_id: &str,
    records: impl IntoIterator<Item = R>,
) -> SessionUsage {
    let mut answers = RecentAnswers::default();
    let mut input = 0u64;
    let mut output = 0u64;
    let mut cache_create = 0u64;
    let mut cache_read = 0u64;
    let mut measured_cache_create = Some(0u64);
    let mut measured_cache_read = Some(0u64);
    let mut model: Option<String> = None;
    let mut context_used: Option<u64> = None;
    let mut saw_assistant = false;

    for obj in records {
        let obj = obj.borrow();
        if obj.get("type").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        let Some(msg) = obj.get("message") else {
            continue;
        };
        // Claude Code writes its own notices as `<synthetic>`, and a subagent
        // may run on another model than the session.
        let subagent = obj.get("isSidechain").and_then(Value::as_bool) == Some(true);
        if let Some(m) = msg
            .get("model")
            .and_then(Value::as_str)
            .filter(|m| !subagent && !m.starts_with('<'))
        {
            model = Some(m.to_string());
        }
        let Some(usage) = msg.get("usage") else {
            continue;
        };
        let Some(inp) = usage.get("input_tokens").and_then(Value::as_u64) else {
            continue;
        };
        let Some(outp) = usage.get("output_tokens").and_then(Value::as_u64) else {
            continue;
        };
        saw_assistant = true;
        let cc = usage
            .get("cache_creation_input_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let cr = usage
            .get("cache_read_input_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        // A later line of the same answer replaces its earlier counts.
        let counted = (inp, outp, cc, cr);
        let previous = answers.replace(answer_key(obj), counted);
        let (old_inp, old_outp, old_cc, old_cr) = previous.unwrap_or_default();
        input = input.saturating_sub(old_inp) + inp;
        output = output.saturating_sub(old_outp) + outp;
        cache_create = cache_create.saturating_sub(old_cc) + cc;
        cache_read = cache_read.saturating_sub(old_cr) + cr;
        measured_cache_create = measured_cache_create
            .zip(
                usage
                    .get("cache_creation_input_tokens")
                    .and_then(Value::as_u64),
            )
            .map(|(sum, tokens)| sum.saturating_sub(old_cc) + tokens);
        measured_cache_read = measured_cache_read
            .zip(usage.get("cache_read_input_tokens").and_then(Value::as_u64))
            .map(|(sum, tokens)| sum.saturating_sub(old_cr) + tokens);
        // The latest assistant turn's prompt footprint approximates the
        // current context occupancy.
        context_used = Some(inp + cc + cr);
    }

    let total_tokens = input + output + cache_create + cache_read;
    let context_limit = model.as_deref().and_then(model_context::context_limit);
    let context_left_pct = SessionUsage::context_left_from(context_used, context_limit);

    SessionUsage {
        session_id: session_id.to_string(),
        provider: UsageProvider::ClaudeCode,
        model,
        substituted_for: None,
        input_tokens: input,
        output_tokens: output,
        total_tokens,
        cache_read_tokens: saw_assistant.then_some(measured_cache_read).flatten(),
        cache_creation_tokens: saw_assistant.then_some(measured_cache_create).flatten(),
        reported_context_left_pct: None,
        provider_session_id: Some(session_id.to_owned()),
        project_path: None,
        agent_member_id: None,
        active: true,
        telemetry: None,
        context_used_tokens: context_used,
        context_limit_tokens: context_limit,
        context_left_pct,
        limit_reached: false,
        eligible: true,
        state: if saw_assistant {
            UsageState::Ok
        } else {
            UsageState::NoData
        },
    }
}

/// Resolve the Claude home directory. Honors `CLAUDE_CONFIG_DIR` (Claude
/// Code's own override) before falling back to `~/.claude`, mirroring how
/// [`super::codex::codex_home`] honors `CODEX_HOME`.
pub fn claude_home() -> Option<PathBuf> {
    if let Ok(dir) = crate::env::var("CLAUDE_CONFIG_DIR") {
        if !dir.is_empty() {
            return Some(PathBuf::from(dir));
        }
    }
    crate::paths::home_dir().map(|h| h.join(".claude"))
}

/// Locate the transcript file for a session id under `~/.claude/projects/*`.
pub fn transcript_for_session(home: &Path, session_id: &str) -> Option<PathBuf> {
    let projects = home.join("projects");
    let entries = fs::read_dir(projects).ok()?;
    for entry in entries.flatten() {
        if entry.path().is_dir() {
            let candidate = entry.path().join(format!("{session_id}.jsonl"));
            if candidate.exists() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Transcript paths under `~/.claude/projects/*` modified at/after `cutoff`,
/// newest first, capped at `limit`. Used by daily/weekly consumption.
pub fn transcripts_modified_since(
    home: &Path,
    cutoff: std::time::SystemTime,
    limit: usize,
) -> Vec<PathBuf> {
    let mut all = listed_transcripts(home);
    all.retain(|file| file.modified >= cutoff);
    all.into_iter().take(limit).map(|file| file.path).collect()
}

/// Every transcript under `~/.claude/projects/*`, newest first.
pub(super) fn listed_transcripts(home: &Path) -> Vec<ListedFile> {
    transcripts_listed_by(home, &mut ListedFile::of)
}

/// Every transcript as `list` answers for it, newest first.
pub(super) fn transcripts_listed_by(
    home: &Path,
    list: &mut impl FnMut(PathBuf, &fs::DirEntry) -> Option<ListedFile>,
) -> Vec<ListedFile> {
    let projects = home.join("projects");
    let mut all = Vec::new();
    if let Ok(dirs) = fs::read_dir(&projects) {
        for dir in dirs.flatten() {
            if !dir.path().is_dir() {
                continue;
            }
            let Ok(files) = fs::read_dir(dir.path()) else {
                continue;
            };
            for file in files.flatten() {
                let path = file.path();
                if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                    continue;
                }
                all.extend(list(path, &file));
            }
        }
    }
    sort_newest_first(&mut all);
    all
}

/// The transcripts of the subagents that a conversation started.
pub(super) fn subagent_transcripts(transcript: &Path) -> Vec<ListedFile> {
    let Ok(files) = fs::read_dir(transcript.with_extension("").join("subagents")) else {
        return Vec::new();
    };
    let mut all: Vec<_> = files
        .flatten()
        .filter(|file| file.path().extension().is_some_and(|end| end == "jsonl"))
        .filter_map(|file| ListedFile::of(file.path(), &file))
        .collect();
    sort_newest_first(&mut all);
    all
}

/// Read per-session usage for a Claude session id from its transcript.
pub fn read_claude_session(home: &Path, session_id: &str) -> Option<SessionUsage> {
    let path = transcript_for_session(home, session_id)?;
    let text = fs::read_to_string(&path).ok()?;
    Some(parse_claude_transcript(session_id, &text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_keychain_item_tells_when_it_was_written() {
        let attributes = "keychain: \"/Users/a/Library/Keychains/login.keychain-db\"\nclass: \"genp\"\nattributes:\n    \"cdat\"<timedate>=0x32303236303130313030303030305A00  \"20260101000000Z\\000\"\n    \"mdat\"<timedate>=0x32303236313232373033303435355A00  \"20261227030455Z\\000\"\n    \"svce\"<blob>=\"Claude Code-credentials\"\n";
        assert_eq!(
            keychain_modification_date(attributes),
            UtcTimestamp::parse_rfc3339("2026-12-27T03:04:55Z")
        );
        assert_eq!(
            keychain_modification_date("\"mdat\"<timedate>=<NULL>"),
            None
        );
        assert_eq!(keychain_modification_date(""), None);
    }

    #[test]
    fn only_a_file_with_a_sign_in_tells_when_it_was_written() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(sign_in_written_at(home.path(), Some(home.path())), None);
        let file = home.path().join(".credentials.json");
        fs::write(&file, "{}").unwrap();
        assert_eq!(sign_in_written_at(home.path(), Some(home.path())), None);
        fs::write(&file, r#"{"claudeAiOauth":{"accessToken":"token"}}"#).unwrap();
        assert!(sign_in_written_at(home.path(), Some(home.path())).is_some());
    }

    // Issue #7841 T-301: an added account's home has a Keychain item of its
    // own, never the default home's.
    #[test]
    fn each_credential_home_has_its_own_keychain_item() {
        assert_eq!(claude_keychain_service(None), "Claude Code-credentials");
        assert_eq!(
            claude_keychain_service(Some(Path::new("/Users/me/.gwt/accounts/claude/claude-2"))),
            "Claude Code-credentials-d8bb6d14"
        );
    }

    /// provider-usage-and-rate-limits FR-006: a server that takes the request
    /// and never answers holds up no other row.
    #[tokio::test]
    async fn an_endpoint_that_never_answers_is_given_up() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let creds = ClaudeCreds {
            access_token: "fixture".into(),
            subscription_type: None,
            account_id: None,
            account_label: None,
        };
        let limit = std::time::Duration::from_millis(200);
        // Without the limit this read never ends.
        let row = fetch_claude_account_from(&url, limit, &creds, "gwt", UtcTimestamp::now()).await;
        assert!(matches!(row.state, UsageState::Unavailable { .. }));
    }

    #[test]
    fn a_config_dir_without_its_own_credentials_has_none() {
        let dir = tempfile::tempdir().unwrap();
        assert!(resolve_claude_config_dir_creds(dir.path()).is_none());
        fs::write(
            dir.path().join(".credentials.json"),
            r#"{"claudeAiOauth":{"accessToken":"token-2","subscriptionType":"max"}}"#,
        )
        .unwrap();
        let creds = resolve_claude_config_dir_creds(dir.path()).expect("own credentials");
        assert_eq!(creds.access_token, "token-2");
    }

    #[test]
    fn parses_live_fable_weekly_limit() {
        let acc = parse_oauth_usage(
            include_str!("fixtures/claude-oauth-usage-2026-10-22.json"),
            now(),
        )
        .unwrap();
        let fable = acc
            .windows
            .iter()
            .find(|w| w.kind.as_str() == "fable_weekly")
            .expect("live weekly_scoped Fable limit must be retained");
        assert_eq!(fable.used_percent, 0.0);
        assert_eq!(
            fable.resets_at.unwrap().to_rfc3339(),
            "2026-10-23T09:00:00+00:00"
        );
        assert_eq!(acc.windows.len(), 3);
    }

    #[test]
    fn parses_live_disabled_credits_and_enabled_credits_only() {
        let live = parse_oauth_usage(
            include_str!("fixtures/claude-oauth-usage-2026-10-22.json"),
            now(),
        )
        .unwrap();
        let disabled = live
            .extra_usage
            .expect("disabled credits retain their actual state");
        assert!(!disabled.is_enabled);
        assert_eq!(disabled.monthly_limit, None);
        assert_eq!(disabled.utilization, None);
        let enabled = parse_oauth_usage(
            r#"{"extra_usage":{"is_enabled":true,
            "monthly_limit":100,"used_credits":25,"utilization":25,"currency":"USD"}}"#,
            now(),
        )
        .expect("credits-only response is usable")
        .extra_usage
        .unwrap();
        assert!(enabled.is_enabled);
        assert_eq!(enabled.monthly_limit, Some(100.0));
        assert_eq!(enabled.used_credits, Some(25.0));
        assert_eq!(enabled.utilization, Some(25.0));
        assert_eq!(enabled.currency.as_deref(), Some("USD"));
        let absent = parse_oauth_usage(
            r#"{"five_hour":{"utilization":10},"extra_usage":null}"#,
            now(),
        )
        .unwrap();
        assert_eq!(absent.extra_usage, None);
    }

    #[test]
    fn live_fable_limit_takes_priority_over_legacy_model_scoped() {
        let body = r#"{
            "model_scoped":[{"display_name":"Fable","utilization":20}],
            "limits":[{"kind":"weekly_scoped","percent":100,
                "scope":{"model":{"display_name":"Fable"},"surface":null}}]
        }"#;
        let acc = parse_oauth_usage(body, now()).unwrap();
        assert_eq!(acc.windows.len(), 1);
        assert_eq!(acc.windows[0].used_percent, 100.0);
        assert!(!acc.limit_reached);
    }

    #[test]
    fn malformed_credits_reject_the_response_to_preserve_last_good() {
        let body = r#"{"five_hour":{"utilization":10},
            "extra_usage":{"is_enabled":true,"used_credits":"invalid"}}"#;
        assert!(parse_oauth_usage(body, now()).is_none());
    }

    #[test]
    fn parses_fable_legacy_and_model_scoped_without_duplicates() {
        let body = r#"{
            "seven_day_overage_included": {"utilization": 40, "resets_at": "2026-10-23T09:00:00Z"},
            "model_scoped": [{"display_name": "Fable", "utilization": 40, "resets_at": "2026-10-23T09:00:00Z"}]
        }"#;
        let acc = parse_oauth_usage(body, now()).expect("Fable-only response is usable");
        assert_eq!(acc.windows.len(), 1);
        assert_eq!(acc.windows[0].kind.as_str(), "fable_weekly");
        assert_eq!(acc.windows[0].used_percent, 40.0);
        let model_only = r#"{"model_scoped":[{"display_name":"Fable", "utilization":55}]}"#;
        assert_eq!(
            parse_oauth_usage(model_only, now()).unwrap().windows[0].used_percent,
            55.0
        );
    }

    #[test]
    fn user_agent_requires_a_valid_claude_semver() {
        assert_eq!(
            claude_user_agent_from_version_text("2.1.159 (Claude Code)"),
            Ok("claude-code/2.1.159".to_string())
        );
        assert!(claude_user_agent_from_version_text("").is_err());
        assert!(claude_user_agent_from_version_text(
            "echo Native binary not installed. Run the package postinstall."
        )
        .is_err());
    }

    // Verbatim shape returned by the live `/api/oauth/usage` endpoint
    // (2026-06-02): RFC3339 `+00:00` offsets, many null sub-windows, and a
    // sonnet window whose `resets_at` is null.
    #[test]
    fn parses_live_endpoint_shape() {
        let body = r#"{"five_hour":{"utilization":28.0,"resets_at":"2026-06-02T05:00:00.497878+00:00"},"seven_day":{"utilization":6.0,"resets_at":"2026-06-03T21:00:00.497905+00:00"},"seven_day_oauth_apps":null,"seven_day_opus":null,"seven_day_sonnet":{"utilization":0.0,"resets_at":null},"seven_day_cowork":null,"tangelo":null,"extra_usage":{"is_enabled":false}}"#;
        let acc = parse_oauth_usage(body, now()).unwrap();
        // five_hour + seven_day + seven_day_sonnet (opus is null → skipped).
        assert_eq!(acc.windows.len(), 3);
        let five = acc
            .windows
            .iter()
            .find(|w| w.kind == WindowKind::FiveHour)
            .unwrap();
        assert_eq!(five.used_percent, 28.0);
        assert!(five.resets_at.is_some());
        let week = acc
            .windows
            .iter()
            .find(|w| w.kind == WindowKind::Weekly)
            .unwrap();
        assert_eq!(week.used_percent, 6.0);
        let sonnet = acc
            .windows
            .iter()
            .find(|w| w.kind == WindowKind::SonnetWeekly)
            .unwrap();
        assert_eq!(sonnet.used_percent, 0.0);
        assert!(sonnet.resets_at.is_none());
        assert!(!acc.limit_reached);
    }

    fn now() -> UtcTimestamp {
        UtcTimestamp::from_timestamp(1_780_000_000, 0).unwrap()
    }

    #[test]
    fn parses_all_windows_with_iso_reset() {
        let body = r#"{
            "five_hour": {"utilization": 48, "resets_at": "2026-06-02T16:10:00Z"},
            "seven_day": {"utilization": 18, "resets_at": "2026-06-05T09:00:00Z"},
            "seven_day_opus": {"utilization": 31, "resets_at": "2026-06-05T09:00:00Z"},
            "seven_day_sonnet": null
        }"#;
        let acc = parse_oauth_usage(body, now()).unwrap();
        assert_eq!(acc.windows.len(), 3);
        assert_eq!(acc.windows[0].kind, WindowKind::FiveHour);
        assert_eq!(acc.windows[0].used_percent, 48.0);
        assert!(acc.windows[0].resets_at.is_some());
        assert_eq!(acc.windows[2].kind, WindowKind::OpusWeekly);
        assert!(!acc.limit_reached);
    }

    #[test]
    fn limit_reached_when_window_full() {
        for key in ["five_hour", "seven_day"] {
            let body = serde_json::json!({key: {"utilization": 100}});
            let acc = parse_oauth_usage(&body.to_string(), now()).unwrap();
            assert!(acc.limit_reached, "shared window {key} is full");
        }
    }

    #[test]
    fn full_model_windows_do_not_limit_the_account() {
        let body = r#"{
            "five_hour": {"utilization": 29},
            "seven_day": {"utilization": 96},
            "seven_day_opus": {"utilization": 100},
            "seven_day_sonnet": {"utilization": 100},
            "seven_day_overage_included": {"utilization": 100}
        }"#;
        let acc = parse_oauth_usage(body, now()).unwrap();
        assert_eq!(acc.windows.len(), 5);
        assert!(!acc.limit_reached);
    }

    #[test]
    fn empty_or_bad_body_is_none() {
        assert!(parse_oauth_usage("{}", now()).is_none());
        assert!(parse_oauth_usage("not json", now()).is_none());
    }

    #[test]
    fn creds_parsed_from_oauth_shape() {
        let body = r#"{"claudeAiOauth":{"accessToken":"tok123","refreshToken":"r","expiresAt":1,"subscriptionType":"max","email":"claude@example.com"}}"#;
        let c = parse_creds_json(body).unwrap();
        assert_eq!(c.access_token, "tok123");
        assert_eq!(c.subscription_type.as_deref(), Some("max"));
        assert_eq!(c.account_label.as_deref(), Some("claude@example.com"));
    }

    #[test]
    fn creds_account_label_falls_back_to_name() {
        let body = r#"{"claudeAiOauth":{"accessToken":"tok123","name":"Claude User"}}"#;
        let c = parse_creds_json(body).unwrap();
        assert_eq!(c.account_label.as_deref(), Some("Claude User"));
    }

    #[test]
    fn creds_empty_token_rejected() {
        assert!(parse_creds_json(r#"{"claudeAiOauth":{"accessToken":""}}"#).is_none());
        assert!(parse_creds_json("{}").is_none());
    }

    #[test]
    fn stable_account_identity_survives_credential_refresh() {
        let identity = |id: &str, token: &str| {
            parse_creds_json(
                &serde_json::json!({"claudeAiOauth":{"accountId":id,"accessToken":token}})
                    .to_string(),
            )
            .unwrap()
            .account_id
            .unwrap()
        };
        assert_eq!(
            identity("account-a", "old-token"),
            identity("account-a", "new-token")
        );
        assert_ne!(
            identity("account-a", "new-token"),
            identity("account-b", "new-token")
        );
        assert_eq!(identity("account-a", "new-token").len(), 64);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn local_profile_identity_survives_token_only_refresh() {
        let home = tempfile::tempdir().unwrap();
        fs::write(
            home.path().join(".claude.json"),
            r#"{"oauthAccount":{"accountUuid":"account-a","organizationUuid":"org-a"}}"#,
        )
        .unwrap();
        fs::write(
            home.path().join(".credentials.json"),
            r#"{"claudeAiOauth":{"accessToken":"old-token"}}"#,
        )
        .unwrap();
        let first = read_auth_account_identity(home.path()).unwrap();
        fs::write(
            home.path().join(".credentials.json"),
            r#"{"claudeAiOauth":{"accessToken":"new-token"}}"#,
        )
        .unwrap();
        assert_eq!(read_auth_account_identity(home.path()), Some(first));
    }

    #[test]
    fn status_mapping() {
        assert_eq!(
            map_status_to_state(429),
            UsageState::Unavailable {
                reason: "rate limited (429)".into()
            }
        );
        assert_eq!(
            map_status_to_state(401),
            UsageState::Unavailable {
                reason: "auth expired".into()
            }
        );
        assert_eq!(
            map_status_to_state(500),
            UsageState::Unavailable {
                reason: "http 500".into()
            }
        );
    }

    /// Issue #9052: the row names the model of the session's own turns.
    #[test]
    fn a_notice_or_a_subagent_does_not_change_the_model() {
        let line = |model: &str, sidechain: bool| {
            serde_json::json!({"type": "assistant", "isSidechain": sidechain,
                "message": {"model": model, "usage": {"input_tokens": 1, "output_tokens": 1}}})
            .to_string()
        };
        let jsonl = [
            line("claude-fable-5-2", false),
            line("claude-sonnet-5-6", true),
            line("<synthetic>", false),
        ]
        .join("\n");
        let usage = parse_claude_transcript("s", &jsonl);
        assert_eq!(usage.model.as_deref(), Some("claude-fable-5-2"));
        assert_eq!(usage.output_tokens, 3);
    }

    #[test]
    fn transcript_aggregates_usage_and_context() {
        let jsonl = concat!(
            r#"{"type":"user","message":{"role":"user"}}"#,
            "\n",
            r#"{"type":"assistant","message":{"model":"claude-opus-4-7","usage":{"input_tokens":100,"output_tokens":20,"cache_creation_input_tokens":30,"cache_read_input_tokens":10}}}"#,
            "\n",
            r#"{"type":"assistant","message":{"model":"claude-opus-4-7","usage":{"input_tokens":5,"output_tokens":40,"cache_creation_input_tokens":0,"cache_read_input_tokens":140}}}"#,
            "\n",
        );
        let s = parse_claude_transcript("sid", jsonl);
        assert_eq!(s.input_tokens, 105);
        assert_eq!(s.output_tokens, 60);
        assert_eq!(s.total_tokens, 105 + 60 + 30 + 150);
        assert_eq!(s.model.as_deref(), Some("claude-opus-4-7"));
        // last turn context = 5 + 0 + 140
        assert_eq!(s.context_used_tokens, Some(145));
        assert_eq!(s.context_limit_tokens, Some(1_000_000));
        assert!(s.context_left_pct.is_some());
        assert_eq!(s.state, UsageState::Ok);
        let wire = serde_json::to_value(&s).unwrap();
        assert_eq!(wire["cache_read_tokens"], 150);
        assert_eq!(wire["cache_creation_tokens"], 30);
        assert!(wire["reported_context_left_pct"].is_null());
    }

    #[test]
    fn transcript_without_assistant_is_nodata() {
        let s = parse_claude_transcript("sid", r#"{"type":"user","message":{}}"#);
        assert_eq!(s.state, UsageState::NoData);
        assert_eq!(s.total_tokens, 0);
    }

    #[test]
    fn transcript_path_resolution() {
        let dir = tempfile::tempdir().unwrap();
        let proj = dir.path().join("projects/-Users-akiojin-x");
        fs::create_dir_all(&proj).unwrap();
        let file = proj.join("sid-123.jsonl");
        fs::write(&file, r#"{"type":"assistant","message":{"model":"claude-opus-4-7","usage":{"input_tokens":1,"output_tokens":1}}}"#).unwrap();
        let found = transcript_for_session(dir.path(), "sid-123").unwrap();
        assert_eq!(found, file);
        let s = read_claude_session(dir.path(), "sid-123").unwrap();
        assert_eq!(s.input_tokens, 1);
    }

    #[test]
    fn transcript_for_session_none_when_absent() {
        let dir = tempfile::tempdir().unwrap();
        // No `projects/` dir at all → None (read_dir fails).
        assert!(transcript_for_session(dir.path(), "missing").is_none());
        // `projects/` exists but holds no matching transcript → None.
        fs::create_dir_all(dir.path().join("projects/x")).unwrap();
        assert!(transcript_for_session(dir.path(), "missing").is_none());
        assert!(read_claude_session(dir.path(), "missing").is_none());
    }

    #[test]
    fn transcripts_modified_since_orders_newest_first_and_caps() {
        let dir = tempfile::tempdir().unwrap();
        let p1 = dir.path().join("projects/a");
        let p2 = dir.path().join("projects/b");
        fs::create_dir_all(&p1).unwrap();
        fs::create_dir_all(&p2).unwrap();
        // Written newest-first with explicit mtimes: only the mtime, not the
        // write order, decides the result order.
        fs::write(p2.join("new.jsonl"), "{}").unwrap();
        fs::write(p1.join("old.jsonl"), "{}").unwrap();
        let base =
            std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_780_000_000);
        for (path, mtime) in [
            (
                p2.join("new.jsonl"),
                base + std::time::Duration::from_secs(60),
            ),
            (p1.join("old.jsonl"), base),
        ] {
            fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_times(fs::FileTimes::new().set_modified(mtime))
                .unwrap();
        }
        // Non-jsonl files are ignored.
        fs::write(p1.join("note.txt"), "x").unwrap();
        let cutoff = std::time::SystemTime::UNIX_EPOCH;
        let found = transcripts_modified_since(dir.path(), cutoff, 10);
        assert_eq!(found.len(), 2);
        assert!(found[0].ends_with("new.jsonl"));
        // `limit` caps the result and keeps the newest.
        let one = transcripts_modified_since(dir.path(), cutoff, 1);
        assert_eq!(one.len(), 1);
        assert!(one[0].ends_with("new.jsonl"));
        // A cutoff in the far future excludes everything.
        let far = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
        assert!(transcripts_modified_since(dir.path(), far, 10).is_empty());
    }

    #[test]
    fn creds_from_file_reads_credentials_json() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join(".credentials.json"),
            r#"{"claudeAiOauth":{"accessToken":"abc","subscriptionType":"pro"}}"#,
        )
        .unwrap();
        let c = creds_from_file(dir.path()).unwrap();
        assert_eq!(c.access_token, "abc");
        assert_eq!(c.subscription_type.as_deref(), Some("pro"));
        // Missing file → None.
        let empty = tempfile::tempdir().unwrap();
        assert!(creds_from_file(empty.path()).is_none());
    }

    #[test]
    fn parse_creds_json_accepts_unwrapped_shape() {
        // No `claudeAiOauth` wrapper → falls back to the top-level object.
        let c = parse_creds_json(r#"{"accessToken":"flat","subscriptionType":"team"}"#).unwrap();
        assert_eq!(c.access_token, "flat");
        assert_eq!(c.subscription_type.as_deref(), Some("team"));
    }

    #[test]
    fn parse_oauth_usage_skips_window_missing_utilization() {
        // `five_hour` is present but has no `utilization` → skipped; only the
        // valid `seven_day` window survives.
        let body =
            r#"{"five_hour":{"resets_at":"2026-06-02T16:10:00Z"},"seven_day":{"utilization":12}}"#;
        let acc = parse_oauth_usage(body, now()).unwrap();
        assert_eq!(acc.windows.len(), 1);
        assert_eq!(acc.windows[0].kind, WindowKind::Weekly);
    }
}
