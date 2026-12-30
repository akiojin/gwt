//! Claude Code usage readers (SPEC-2970 FR-004/FR-005/FR-006/FR-017).
//!
//! Two sources, asymmetric:
//! - account-level: what Claude Code itself answers to `/usage`. gwt never
//!   touches the sign-in for it. Opt-in only.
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
use super::types::{ExtraUsage, SessionUsage, UsageProvider, UsageState, UsageWindow, WindowKind};

/// How gwt asks Claude Code for the limits of the plan it is signed in to.
/// `/usage` starts no model, `--safe-mode` keeps the person's hooks, plugins
/// and MCP servers out of it, and no conversation is kept.
pub const USAGE_QUESTION: &[&str] = &[
    "--print",
    "--safe-mode",
    "--strict-mcp-config",
    "--no-session-persistence",
    "--output-format",
    "stream-json",
    "--verbose",
    "/usage",
];

/// The first Claude Code that answers `/usage` with numbers (`usage_report`).
pub const TELLS_USAGE_SINCE: semver::Version = semver::Version::new(2, 1, 273);

/// Account windows from the `usage_report` of Claude Code.
#[derive(Debug, Clone, PartialEq)]
pub struct ClaudeAccount {
    pub windows: Vec<UsageWindow>,
    pub extra_usage: Option<ExtraUsage>,
    pub limit_reached: bool,
}

/// What Claude Code answered to [`USAGE_QUESTION`].
#[derive(Debug, Clone, PartialEq)]
pub enum UsageAnswer {
    Plan(ClaudeAccount),
    /// Signed in to a plan, but Claude Code has no fresh numbers right now.
    NotNow,
    /// Not signed in to a plan: signed out, or paid for by use.
    NoPlan,
}

/// Read the answer out of Claude Code's `stream-json` output. `None` when it
/// holds none.
pub fn parse_usage_answer(output: &str) -> Option<UsageAnswer> {
    let message = output
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .rfind(|message| message["type"] == "assistant")?;
    let Some(report) = message.get("usage_report").filter(|it| it.is_object()) else {
        return Some(UsageAnswer::NoPlan);
    };
    Some(plan_limits(&report["rate_limits"]).map_or(UsageAnswer::NotNow, UsageAnswer::Plan))
}

/// The rows as the provider sent them. Claude Code leaves them out when it
/// could not get new ones, so what is here is never an old reading.
fn plan_limits(limits: &Value) -> Option<ClaudeAccount> {
    let mut windows: Vec<UsageWindow> = Vec::new();
    for limit in limits["limits"].as_array()? {
        let Some(kind) = limit_kind(limit) else {
            continue;
        };
        let Some(percent) = limit["percent"].as_f64() else {
            continue;
        };
        if windows.iter().all(|window| window.kind != kind) {
            let resets_at = limit["resets_at"]
                .as_str()
                .and_then(UtcTimestamp::parse_rfc3339);
            windows.push(UsageWindow::new(kind, percent as f32, resets_at));
        }
    }
    // Credits in a shape gwt does not know take nothing from the limits.
    // That covers one that does not say whether paid use is on: not off.
    let extra_usage = serde_json::from_value::<Option<ExtraUsage>>(limits["extra_usage"].clone())
        .ok()
        .flatten()
        .filter(|_| limits["extra_usage"]["is_enabled"].is_boolean())
        .map(|extra| ExtraUsage {
            utilization: extra.utilization.map(super::types::clamp_percent),
            ..extra
        });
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

/// A limit of one surface, or of a model gwt does not tell apart, is left out.
fn limit_kind(limit: &Value) -> Option<WindowKind> {
    match limit["kind"].as_str()? {
        "session" => Some(WindowKind::FiveHour),
        "weekly_all" => Some(WindowKind::Weekly),
        "weekly_scoped" if limit["scope"]["surface"].is_null() => {
            let model = limit["scope"]["model"]["display_name"].as_str()?;
            match model.to_ascii_lowercase().as_str() {
                "fable" => Some(WindowKind::FableWeekly),
                "opus" => Some(WindowKind::OpusWeekly),
                "sonnet" => Some(WindowKind::SonnetWeekly),
                _ => None,
            }
        }
        _ => None,
    }
}

fn stable_account_identity(value: &Value) -> Option<String> {
    let account = value.get("oauthAccount").unwrap_or(value);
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

/// Whether the file Claude Code keeps a sign-in in holds one. Only the answer
/// leaves this function, never the sign-in.
fn file_holds_a_sign_in(home: &Path) -> bool {
    fs::read(home.join(".credentials.json"))
        .ok()
        .and_then(|text| serde_json::from_slice::<Value>(&text).ok())
        .is_some_and(|file| {
            file["claudeAiOauth"]["accessToken"]
                .as_str()
                .is_some_and(|token| !token.is_empty())
        })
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

/// When Claude Code last wrote the sign-in of `home` (`config_dir` as for
/// [`claude_keychain_service`]). Only the date is read, never the sign-in.
/// `None` when this computer does not tell it.
pub fn sign_in_written_at(home: &Path, config_dir: Option<&Path>) -> Option<UtcTimestamp> {
    let file = file_holds_a_sign_in(home)
        .then(|| fs::metadata(home.join(".credentials.json")).ok())
        .flatten()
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

/// The version of the installed Claude Code (`"2.1.159 (Claude Code)"`).
pub fn claude_version() -> Result<semver::Version, String> {
    let request = crate::process::ProcessPlanRequest::new("claude").arg("--version");
    let mut command =
        crate::process::resolved_command(request).map_err(|error| error.to_string())?;
    let output = command.output().map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(format!("claude --version exited with {}", output.status));
    }
    let raw = String::from_utf8(output.stdout).map_err(|error| error.to_string())?;
    version_from_text(&raw)
}

fn version_from_text(raw: &str) -> Result<semver::Version, String> {
    let token = raw
        .split_whitespace()
        .next()
        .ok_or_else(|| "claude --version returned empty output".to_string())?;
    let token = token.strip_prefix('v').unwrap_or(token);
    semver::Version::parse(token)
        .map_err(|_| format!("claude --version returned invalid semver: {token}"))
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

    /// Claude Code's output for `/usage`, with these limits.
    fn said(rate_limits: Value) -> String {
        [
            serde_json::json!({"type": "system", "subtype": "init", "tools": []}),
            serde_json::json!({"type": "assistant",
                "message": {"model": "<synthetic>", "content": [{"type": "text", "text": "…"}]},
                "usage_report": {"session": {"total_cost_usd": 0}, "rate_limits": rate_limits}}),
            serde_json::json!({"type": "result", "is_error": false, "total_cost_usd": 0}),
        ]
        .map(|line| line.to_string())
        .join("\n")
    }

    fn plan(rate_limits: Value) -> ClaudeAccount {
        match parse_usage_answer(&said(rate_limits)) {
            Some(UsageAnswer::Plan(account)) => account,
            other => panic!("no limits in {other:?}"),
        }
    }

    // FR-004, FR-029: every limit of the plan, a model's own week included.
    #[test]
    fn the_answer_holds_every_limit_of_the_plan() {
        let account = plan(serde_json::json!({"limits": [
            {"kind": "session", "group": "session", "percent": 23,
                "resets_at": "2026-12-29T14:00:00.497878+00:00", "scope": null,
                "severity": "normal", "is_active": true},
            {"kind": "weekly_all", "group": "weekly", "percent": 41,
                "resets_at": "2027-01-02T00:00:00Z", "scope": null},
            {"kind": "weekly_scoped", "group": "weekly", "percent": 100,
                "resets_at": "2027-01-02T00:00:00Z",
                "scope": {"model": {"display_name": "Fable"}, "surface": null}},
            {"kind": "weekly_scoped", "group": "weekly", "percent": 7, "resets_at": null,
                "scope": {"model": {"display_name": "Opus"}, "surface": null}},
            {"kind": "weekly_scoped", "group": "weekly", "percent": 90, "resets_at": null,
                "scope": {"model": null, "surface": {"display_name": "Cowork"}}},
            {"kind": "a_later_one", "group": "weekly", "percent": 90, "resets_at": null},
        ]}));
        let read: Vec<_> = account
            .windows
            .iter()
            .map(|window| (window.kind, window.used_percent))
            .collect();
        assert_eq!(
            read,
            [
                (WindowKind::FiveHour, 23.0),
                (WindowKind::Weekly, 41.0),
                (WindowKind::FableWeekly, 100.0),
                (WindowKind::OpusWeekly, 7.0),
            ]
        );
        assert_eq!(
            account.windows[2].resets_at,
            UtcTimestamp::parse_rfc3339("2027-01-02T00:00:00Z")
        );
        assert!(account.windows[0].resets_at.is_some());
        // FR-6638-1: a model's own week does not stop the whole account.
        assert!(!account.limit_reached);
    }

    #[test]
    fn a_full_shared_limit_stops_the_account() {
        for kind in ["session", "weekly_all"] {
            let account = plan(serde_json::json!({"limits": [{"kind": kind, "percent": 100}]}));
            assert!(account.limit_reached, "{kind}");
        }
    }

    #[test]
    fn credits_are_kept_as_reported() {
        let account = plan(serde_json::json!({"limits": [], "extra_usage": {
            "is_enabled": true, "monthly_limit": 100, "used_credits": 25,
            "utilization": 25, "currency": "USD"}}));
        let credits = account.extra_usage.expect("credits alone are an answer");
        assert!(credits.is_enabled);
        assert_eq!(credits.monthly_limit, Some(100.0));
        assert_eq!(credits.used_credits, Some(25.0));
        assert_eq!(credits.currency.as_deref(), Some("USD"));

        // What cannot be read of them leaves the limits as they are.
        let account = plan(
            serde_json::json!({"limits": [{"kind": "session", "percent": 10}],
            "extra_usage": {"is_enabled": true, "used_credits": "invalid"}}),
        );
        assert_eq!((account.windows.len(), account.extra_usage), (1, None));
        // Not said is not off.
        let account = plan(
            serde_json::json!({"limits": [{"kind": "session", "percent": 10}],
            "extra_usage": {"used_credits": 25, "currency": "USD"}}),
        );
        assert_eq!((account.windows.len(), account.extra_usage), (1, None));
    }

    // FR-027: none of these may replace the last good reading.
    #[test]
    fn an_answer_without_new_limits_is_not_a_reading() {
        for limits in [
            Value::Null,
            // Claude Code only had the numbers of an earlier answer.
            serde_json::json!({"limits": null, "extra_usage": null}),
            serde_json::json!({"limits": []}),
            serde_json::json!({"limits": [{"kind": "session"}]}),
            serde_json::json!({"extra_usage": {"is_enabled": true, "used_credits": "invalid"}}),
        ] {
            assert_eq!(
                parse_usage_answer(&said(limits.clone())),
                Some(UsageAnswer::NotNow),
                "{limits}"
            );
        }
    }

    #[test]
    fn without_a_plan_the_answer_has_no_report() {
        let text = r#"{"type":"assistant","message":{"content":[]}}"#;
        assert_eq!(parse_usage_answer(text), Some(UsageAnswer::NoPlan));
        assert_eq!(parse_usage_answer(""), None);
        assert_eq!(parse_usage_answer("not json"), None);
    }

    #[test]
    fn the_version_of_claude_code_is_read_from_its_words() {
        assert_eq!(
            version_from_text("2.1.273 (Claude Code)"),
            Ok(TELLS_USAGE_SINCE)
        );
        assert!(version_from_text("2.1.272 (Claude Code)").unwrap() < TELLS_USAGE_SINCE);
        assert!(version_from_text("").is_err());
        assert!(version_from_text(
            "echo Native binary not installed. Run the package postinstall."
        )
        .is_err());
    }

    #[test]
    fn the_account_is_told_apart_by_its_profile_alone() {
        let home = tempfile::tempdir().unwrap();
        let identity = |account: &str| {
            fs::write(
                home.path().join(".claude.json"),
                serde_json::json!({"oauthAccount": {
                    "accountUuid": account, "organizationUuid": "org-a"}})
                .to_string(),
            )
            .unwrap();
            read_profile_account_identity(home.path()).unwrap()
        };
        let first = identity("account-a");
        assert_eq!(first.len(), 64);
        assert_eq!(identity("account-a"), first);
        assert_ne!(identity("account-b"), first);
        fs::remove_file(home.path().join(".claude.json")).unwrap();
        assert_eq!(read_profile_account_identity(home.path()), None);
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
}
