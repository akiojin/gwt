//! Codex usage readers (SPEC-2970 FR-002/FR-003/FR-008/FR-016).
//!
//! Source of truth is the per-session rollout JSONL under
//! `$CODEX_HOME/sessions/YYYY/MM/DD/rollout-<ts>-<uuid>.jsonl`. Each
//! `token_count` event embeds:
//! - `rate_limits` — account-level pools `primary` / `secondary` (+ optional
//!   `code_review`), each carrying `window_minutes`, with `plan_type` and
//!   `rate_limit_reached_type`. Which pool is 5h vs weekly is decided from
//!   `window_minutes`, not the key (Issue #3860: upstream dropped the 5h
//!   window and `primary` became weekly with `secondary: null`).
//! - `info.total_token_usage` — cumulative per-session tokens.
//! - `info.model_context_window` — the model's context size. When omitted,
//!   `super::model_context` supplies a catalog estimate.
//!
//! Reset instants come as `resets_at` (unix epoch seconds, observed) and we
//! also accept `resets_at` RFC3339 strings and relative `resets_in_seconds`
//! for forward/backward compatibility.

use std::fs;
use std::path::{Path, PathBuf};

use base64::{engine::general_purpose, Engine as _};
use time::Duration;

use crate::timestamp::UtcTimestamp;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::incremental::{sort_newest_first, ListedFile};
use super::state::{apply_staleness, DEFAULT_STALE_AFTER_SECS};
use super::types::{
    CodexCredits, ProviderUsage, SessionUsage, UsageProvider, UsageState, UsageWindow, WindowKind,
};

/// Parsed account-level fields from a `rate_limits` object.
#[derive(Debug, Clone, PartialEq)]
pub struct CodexAccount {
    pub windows: Vec<UsageWindow>,
    pub plan: Option<String>,
    pub credits: Option<CodexCredits>,
    pub limit_reached: bool,
}

/// Whether two readings in a row tell of one state of one account. The end of
/// a window can move by seconds from one answer to the next.
pub(super) fn says_the_same(one: Option<&CodexAccount>, other: Option<&CodexAccount>) -> bool {
    let (one, other) = match (one, other) {
        (Some(one), Some(other)) => (one, other),
        (one, other) => return one.is_none() && other.is_none(),
    };
    let ends_together = |one: Option<UtcTimestamp>, other: Option<UtcTimestamp>| match (one, other)
    {
        (Some(one), Some(other)) => (one - other).abs() < Duration::minutes(5),
        (one, other) => one == other,
    };
    one.plan == other.plan
        && one.limit_reached == other.limit_reached
        && one.windows.len() == other.windows.len()
        && one.windows.iter().zip(&other.windows).all(|(one, other)| {
            one.kind == other.kind
                && one.used_percent == other.used_percent
                && ends_together(one.resets_at, other.resets_at)
        })
}

fn parse_credits(value: &Value) -> Option<CodexCredits> {
    let object = value.as_object()?;
    let balance = object
        .get("balance")
        .and_then(|value| value.as_f64().or_else(|| value.as_str()?.parse().ok()))
        .filter(|balance| balance.is_finite() && *balance >= 0.0);
    let has_credits = object.get("has_credits").and_then(Value::as_bool)?;
    let unlimited = object.get("unlimited").and_then(Value::as_bool);
    // Not said is not off.
    if !has_credits && unlimited.is_none() {
        return None;
    }
    Some(CodexCredits {
        has_credits,
        unlimited: unlimited.unwrap_or(false),
        balance,
    })
}

fn parse_reset(window: &Value, observed_at: Option<UtcTimestamp>) -> Option<UtcTimestamp> {
    if let Some(epoch) = window.get("resets_at").and_then(Value::as_i64) {
        return UtcTimestamp::from_timestamp(epoch, 0);
    }
    if let Some(text) = window.get("resets_at").and_then(Value::as_str) {
        if let Some(dt) = UtcTimestamp::parse_rfc3339(text) {
            return Some(dt);
        }
    }
    if let Some(rel) = window.get("resets_in_seconds").and_then(Value::as_i64) {
        return Some(observed_at? + Duration::seconds(rel));
    }
    None
}

/// Pool keys read from `rate_limits`, in display order.
const POOL_KEYS: [&str; 3] = ["primary", "secondary", "code_review"];

/// Decide a pool's window kind. `code_review` names a distinct sub-limit pool
/// and keeps its kind; the general pools are classified from `window_minutes`
/// alone. A missing or unrecognized length yields `Unknown` — never a guess
/// from the key position.
fn classify_pool(key: &str, window_minutes: Option<u32>) -> WindowKind {
    if key == "code_review" {
        return WindowKind::CodeReviewWeekly;
    }
    window_minutes
        .and_then(WindowKind::from_minutes)
        .unwrap_or(WindowKind::Unknown)
}

fn window_from(key: &str, obj: &Value, observed_at: Option<UtcTimestamp>) -> Option<UsageWindow> {
    let used = obj.get("used_percent").and_then(Value::as_f64)? as f32;
    let window_minutes = obj
        .get("window_minutes")
        .and_then(Value::as_u64)
        .and_then(|m| u32::try_from(m).ok());
    Some(
        UsageWindow::new(
            classify_pool(key, window_minutes),
            used,
            parse_reset(obj, observed_at),
        )
        .with_window_minutes(window_minutes),
    )
}

/// Parse a `rate_limits` JSON object into account windows. Returns `None` when
/// the value is `null` (Codex exec mode) or has no recognized windows.
pub fn parse_rate_limits(rate_limits: &Value, now: UtcTimestamp) -> Option<CodexAccount> {
    parse_rate_limits_at(rate_limits, Some(now))
}

pub(super) fn parse_rate_limits_at(
    rate_limits: &Value,
    observed_at: Option<UtcTimestamp>,
) -> Option<CodexAccount> {
    if rate_limits.is_null() {
        return None;
    }
    let windows: Vec<UsageWindow> = POOL_KEYS
        .iter()
        .filter_map(|key| window_from(key, rate_limits.get(key)?, observed_at))
        .collect();
    if windows.is_empty() {
        return None;
    }
    let plan = rate_limits
        .get("plan_type")
        .and_then(Value::as_str)
        .map(str::to_string);
    let limit_reached = rate_limits
        .get("rate_limit_reached_type")
        .map(|v| !v.is_null())
        .unwrap_or(false);
    Some(CodexAccount {
        windows,
        plan,
        credits: rate_limits.get("credits").and_then(parse_credits),
        limit_reached,
    })
}

/// The account limits in Codex's answer to `account/rateLimits/read`. It says
/// the same as a rollout's `rate_limits`, with other names.
pub fn parse_answered_limits(answer: &Value) -> Option<CodexAccount> {
    let limits = answer.get("rateLimits")?;
    let window = |key: &str| {
        let window = limits.get(key).filter(|window| window.is_object())?;
        Some(json!({
            "used_percent": window["usedPercent"],
            "window_minutes": window["windowDurationMins"],
            "resets_at": window["resetsAt"],
        }))
    };
    parse_rate_limits_at(
        &json!({
            "primary": window("primary"),
            "secondary": window("secondary"),
            "plan_type": limits["planType"],
            "rate_limit_reached_type": limits["rateLimitReachedType"],
            "credits": {
                "has_credits": limits["credits"]["hasCredits"],
                "unlimited": limits["credits"]["unlimited"],
                "balance": limits["credits"]["balance"],
            },
        }),
        None,
    )
}

/// Preserve the source event time: rereading a rollout is not a new observation.
fn last_token_count_event(jsonl: &str) -> Option<(Value, Option<UtcTimestamp>)> {
    let mut last = None;
    for line in jsonl.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(obj) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let payload = obj.get("payload").unwrap_or(&obj);
        if payload.get("type").and_then(Value::as_str) == Some("token_count") {
            let observed_at = obj
                .get("timestamp")
                .and_then(Value::as_str)
                .and_then(UtcTimestamp::parse_rfc3339);
            last = Some((payload.clone(), observed_at));
        }
    }
    last
}

fn last_token_count(jsonl: &str) -> Option<Value> {
    last_token_count_event(jsonl).map(|(payload, _)| payload)
}

/// Extract the last `model`/`cli` model name seen in the rollout (session_meta
/// or token_count payloads).
fn last_model(jsonl: &str) -> Option<String> {
    let mut model = None;
    for line in jsonl.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(obj) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let payload = obj.get("payload").unwrap_or(&obj);
        if let Some(m) = payload.get("model").and_then(Value::as_str) {
            model = Some(m.to_string());
        }
        if let Some(m) = obj.get("model").and_then(Value::as_str) {
            model = Some(m.to_string());
        }
    }
    model
}

/// Parse account usage from full rollout JSONL text.
pub fn parse_codex_account(jsonl: &str, now: UtcTimestamp) -> Option<CodexAccount> {
    let tc = last_token_count(jsonl)?;
    let rl = tc.get("rate_limits")?;
    parse_rate_limits(rl, now)
}

fn decode_base64url(segment: &str) -> Option<Vec<u8>> {
    general_purpose::URL_SAFE_NO_PAD
        .decode(segment)
        .or_else(|_| general_purpose::URL_SAFE.decode(segment))
        .ok()
}

/// Parse a display-only account label from Codex auth JSON. The token itself is
/// never surfaced; only non-empty `email`/`name` claims from the JWT payload are
/// used for UI identification.
pub fn parse_auth_account_label(body: &str) -> Option<String> {
    let v: Value = serde_json::from_str(body).ok()?;
    let token = v
        .get("tokens")
        .and_then(|tokens| tokens.get("id_token"))
        .or_else(|| v.get("id_token"))
        .and_then(Value::as_str)?;
    let payload = token.split('.').nth(1)?;
    let decoded = decode_base64url(payload)?;
    let claims: Value = serde_json::from_slice(&decoded).ok()?;
    ["email", "name"].into_iter().find_map(|key| {
        claims
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    })
}

/// Fingerprint stable account claims when available, otherwise the credential.
/// Credential refresh does not change an identity backed by a stable claim.
pub fn parse_auth_account_identity(body: &str) -> Option<String> {
    let auth: Value = serde_json::from_str(body).ok()?;
    let tokens = auth.get("tokens").unwrap_or(&auth);
    let token = tokens.get("id_token").and_then(Value::as_str);
    let claims: Option<Value> = token
        .and_then(|token| token.split('.').nth(1))
        .and_then(decode_base64url)
        .and_then(|bytes| serde_json::from_slice(&bytes).ok());
    let stable = tokens
        .get("account_id")
        .or_else(|| {
            claims
                .as_ref()?
                .get("https://api.openai.com/auth")?
                .get("chatgpt_account_id")
        })
        .or_else(|| claims.as_ref()?.get("sub"))
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty());
    let (kind, value) = if let Some(stable) = stable {
        ("account", stable)
    } else {
        (
            "credential",
            tokens
                .get("access_token")
                .and_then(Value::as_str)
                .or(token)
                .or_else(|| auth.get("OPENAI_API_KEY").and_then(Value::as_str))
                .filter(|value| !value.is_empty())?,
        )
    };
    Some(format!(
        "{:x}",
        Sha256::digest(format!(
            "codex:{kind}:{value}:{}",
            claims
                .as_ref()
                .and_then(|claims| claims.get("sub"))
                .and_then(Value::as_str)
                .unwrap_or_default()
        ))
    ))
}

/// Read only local auth metadata; never contact the provider or expose tokens.
pub fn read_auth_account_identity(home: &Path) -> Option<String> {
    parse_auth_account_identity(&fs::read_to_string(home.join("auth.json")).ok()?)
}

/// On a stateless read, observations predating the current auth file cannot be
/// safely attributed to its account. A live poller can retain this boundary
/// across token refreshes while the stable account identity stays the same.
pub fn auth_modified_at(home: &Path) -> Option<UtcTimestamp> {
    fs::metadata(home.join("auth.json"))
        .ok()?
        .modified()
        .ok()
        .map(Into::into)
}

/// Parse per-session usage from full rollout JSONL text.
pub fn parse_codex_session(session_id: &str, jsonl: &str) -> SessionUsage {
    let tc = last_token_count(jsonl);
    let info = tc.as_ref().and_then(|t| t.get("info"));
    let total = info.and_then(|i| i.get("total_token_usage"));
    let input = total
        .and_then(|t| t.get("input_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let output = total
        .and_then(|t| t.get("output_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let total_tokens = total
        .and_then(|t| t.get("total_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(input + output);

    let model = last_model(jsonl);
    let context_limit = info
        .and_then(|i| i.get("model_context_window"))
        .and_then(Value::as_u64)
        .or_else(|| {
            model
                .as_deref()
                .and_then(super::model_context::context_limit)
        });
    // Approximate current context occupancy from the last turn's prompt size.
    // `input_tokens` already includes the cached portion, so it must NOT be
    // summed with `cached_input_tokens` (that double-counts and pins ctx to 0%).
    let last = info.and_then(|i| i.get("last_token_usage"));
    let context_used = last.and_then(|l| l.get("input_tokens").and_then(Value::as_u64));
    let context_left_pct = SessionUsage::context_left_from(context_used, context_limit);

    let limit_reached = tc
        .as_ref()
        .and_then(|t| t.get("rate_limits"))
        .and_then(|rl| rl.get("rate_limit_reached_type"))
        .map(|v| !v.is_null())
        .unwrap_or(false);

    let state = if total.is_some_and(|total| {
        total.get("input_tokens").and_then(Value::as_u64).is_some()
            && total.get("output_tokens").and_then(Value::as_u64).is_some()
    }) {
        UsageState::Ok
    } else {
        UsageState::NoData
    };

    SessionUsage {
        session_id: session_id.to_string(),
        provider: UsageProvider::Codex,
        model,
        substituted_for: None,
        input_tokens: input,
        output_tokens: output,
        total_tokens,
        cache_read_tokens: total
            .and_then(|t| t.get("cached_input_tokens"))
            .and_then(Value::as_u64),
        cache_creation_tokens: total
            .and_then(|t| t.get("cache_creation_input_tokens"))
            .and_then(Value::as_u64),
        reported_context_left_pct: None,
        provider_session_id: Some(session_id.to_owned()),
        project_path: None,
        agent_member_id: None,
        active: true,
        telemetry: None,
        context_used_tokens: context_used,
        context_limit_tokens: context_limit,
        context_left_pct,
        limit_reached,
        eligible: true,
        state,
    }
}

/// Resolve the effective Codex home directory.
pub fn codex_home() -> Option<PathBuf> {
    if let Ok(dir) = crate::env::var("CODEX_HOME") {
        if !dir.is_empty() {
            return Some(PathBuf::from(dir));
        }
    }
    crate::paths::home_dir().map(|h| h.join(".codex"))
}

/// Find the most recently modified `rollout-*.jsonl` under `<home>/sessions`.
pub fn newest_rollout(home: &Path) -> Option<PathBuf> {
    let sessions = home.join("sessions");
    let mut newest: Option<ListedFile> = None;
    visit_rollouts(&sessions, &mut |file| match &newest {
        Some(best) if best.modified >= file.modified => {}
        _ => newest = Some(file),
    });
    newest.map(|file| file.path)
}

/// Rollout paths under `<home>/sessions` modified at/after `cutoff`, newest
/// first, capped at `limit`. Used by daily/weekly consumption aggregation to
/// bound how many files are scanned.
pub fn rollouts_modified_since(
    home: &Path,
    cutoff: std::time::SystemTime,
    limit: usize,
) -> Vec<PathBuf> {
    let mut all = listed_rollouts(home);
    all.retain(|file| file.modified >= cutoff);
    all.into_iter().take(limit).map(|file| file.path).collect()
}

/// Collect rollout paths under `<home>/sessions`, newest first, capped at
/// `limit`.
pub fn recent_rollouts(home: &Path, limit: usize) -> Vec<PathBuf> {
    let listed = listed_rollouts(home).into_iter().take(limit);
    listed.map(|file| file.path).collect()
}

/// Every rollout under `<home>/sessions`, newest first.
pub(super) fn listed_rollouts(home: &Path) -> Vec<ListedFile> {
    rollouts_listed_by(home, &mut ListedFile::of)
}

/// Every rollout as `list` answers for it, newest first.
pub(super) fn rollouts_listed_by(
    home: &Path,
    list: &mut impl FnMut(PathBuf, &fs::DirEntry) -> Option<ListedFile>,
) -> Vec<ListedFile> {
    let mut all = Vec::new();
    visit_rollouts_below(
        &home.join("sessions"),
        &directory_identity,
        &mut Vec::new(),
        &mut |path, entry| all.extend(list(path, entry)),
    );
    sort_newest_first(&mut all);
    all
}

fn visit_rollouts(dir: &Path, f: &mut impl FnMut(ListedFile)) {
    visit_rollouts_below(
        dir,
        &directory_identity,
        &mut Vec::new(),
        &mut |path, entry| {
            if let Some(file) = ListedFile::of(path, entry) {
                f(file);
            }
        },
    );
}

#[cfg(unix)]
fn directory_identity(dir: &Path) -> std::io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    fs::metadata(dir).map(|metadata| (metadata.dev(), metadata.ino()))
}

#[cfg(not(unix))]
fn directory_identity(dir: &Path) -> std::io::Result<PathBuf> {
    fs::canonicalize(dir)
}

/// `ancestors` holds the identities of the directories currently being walked,
/// so a link back to one of them is not followed. Links elsewhere still are.
fn visit_rollouts_below<Id: PartialEq>(
    dir: &Path,
    identify: &impl Fn(&Path) -> std::io::Result<Id>,
    ancestors: &mut Vec<Option<Id>>,
    f: &mut impl FnMut(PathBuf, &fs::DirEntry),
) {
    let identity = identify(dir).ok();
    if identity.is_some() && ancestors.contains(&identity) {
        return;
    }
    // Without every identity a link cannot be shown to leave the ancestors, so
    // only real directories are walked: a cycle always goes through a link.
    let unidentified = identity.is_none() || ancestors.contains(&None);
    if unidentified && !ancestors.is_empty() && dir.is_symlink() {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    ancestors.push(identity);
    for entry in entries.flatten() {
        let path = entry.path();
        // The listing itself names the kind; only a link needs a look.
        let is_dir = match entry.file_type() {
            Ok(kind) if !kind.is_symlink() => kind.is_dir(),
            _ => path.is_dir(),
        };
        if is_dir {
            visit_rollouts_below(&path, identify, ancestors, f);
        } else if path
            .file_name()
            .and_then(|n| n.to_str())
            .map(|n| n.starts_with("rollout-") && n.ends_with(".jsonl"))
            .unwrap_or(false)
        {
            f(path, &entry);
        }
    }
    ancestors.pop();
}

/// Match the full session id at the end of a rollout filename without allocating.
pub(super) fn rollout_matches_session(path: &Path, session_id: &str) -> bool {
    !session_id.is_empty()
        && path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_suffix(".jsonl"))
            .and_then(|stem| stem.strip_suffix(session_id))
            .is_some_and(|prefix| prefix.ends_with('-'))
}

/// The conversation id (uuid) at the end of a rollout filename.
pub fn rollout_session_id(path: &Path) -> Option<&str> {
    let stem = path.file_name()?.to_str()?.strip_suffix(".jsonl")?;
    let split = stem.len().checked_sub(36)?;
    let (prefix, id) = (stem.get(..split)?, stem.get(split..)?);
    prefix.ends_with('-').then_some(id)
}

/// Locate a rollout file for the exact session id (uuid).
pub fn rollout_for_session(home: &Path, session_id: &str) -> Option<PathBuf> {
    let sessions = home.join("sessions");
    let mut found = None;
    visit_rollouts(&sessions, &mut |file| {
        if found.is_none() && rollout_matches_session(&file.path, session_id) {
            found = Some(file.path);
        }
    });
    found
}

/// Read account usage from recent rollouts under `home` (newest first), using
/// the freshest one that carries a usable `rate_limits` block. A brand-new
/// session's rollout may not have emitted `rate_limits` yet, so scanning a few
/// recent files avoids a spurious `NoData`. `rate_limits` is account-global, so
/// the most recent one is the freshest account state. Returns degraded
/// `NoData` when none have account data.
pub fn read_codex_account(home: &Path, now: UtcTimestamp) -> ProviderUsage {
    read_codex_account_since(home, now, auth_modified_at(home))
}

/// Read observations after an authentication boundary retained by the poller.
pub fn read_codex_account_since(
    home: &Path,
    now: UtcTimestamp,
    authenticated_at: Option<UtcTimestamp>,
) -> ProviderUsage {
    read_codex_account_with(home, now, authenticated_at, || {
        recent_rollouts(home, 8)
            .into_iter()
            .filter_map(|path| {
                let text = fs::read_to_string(path).ok()?;
                let (payload, observed_at) = last_token_count_event(&text)?;
                let account = parse_rate_limits_at(payload.get("rate_limits")?, observed_at)?;
                Some((account, observed_at))
            })
            .collect()
    })
}

/// Share account attribution/freshness rules with the poll-owned offset cache.
pub(super) fn read_codex_account_with(
    home: &Path,
    now: UtcTimestamp,
    authenticated_at: Option<UtcTimestamp>,
    read: impl FnOnce() -> Vec<(CodexAccount, Option<UtcTimestamp>)>,
) -> ProviderUsage {
    let auth = fs::read_to_string(home.join("auth.json")).ok();
    let account_id = auth.as_deref().and_then(parse_auth_account_identity);
    if account_id.is_none() {
        return ProviderUsage::degraded(UsageProvider::Codex, UsageState::NoData);
    }
    let account_label = auth.as_deref().and_then(parse_auth_account_label);
    let mut newest: Option<(CodexAccount, Option<UtcTimestamp>)> = None;
    for (acc, observed_at) in read() {
        if observed_at.is_some_and(|at| at > now)
            || authenticated_at.is_some_and(|boundary| observed_at.is_none_or(|at| at < boundary))
        {
            continue;
        }
        if newest
            .as_ref()
            .is_none_or(|(_, previous)| observed_at > *previous)
        {
            newest = Some((acc, observed_at));
        }
    }
    let Some((acc, observed_at)) = newest else {
        return ProviderUsage {
            account_id,
            account_label,
            ..ProviderUsage::degraded(UsageProvider::Codex, UsageState::NoData)
        };
    };
    // Unknown observation time may supply a degraded display, never fresh
    // evidence that can release a durable quota hold.
    let fetched_at = observed_at.filter(|_| authenticated_at.is_some());
    ProviderUsage {
        provider: UsageProvider::Codex,
        pool_account_id: None,
        last_limit: None,
        account_id,
        account_label,
        plan: acc.plan,
        extra_usage: None,
        credits: acc.credits,
        windows: acc.windows,
        limit_reached: acc.limit_reached,
        state: if let Some(at) = fetched_at {
            apply_staleness(UsageState::Ok, Some(at), now, DEFAULT_STALE_AFTER_SECS)
        } else {
            UsageState::Stale { age_secs: 0 }
        },
        fetched_at,
    }
}

/// Read per-session usage for the given session id from its rollout file.
pub fn read_codex_session(home: &Path, session_id: &str) -> Option<SessionUsage> {
    let path = rollout_for_session(home, session_id)?;
    let text = fs::read_to_string(&path).ok()?;
    Some(parse_codex_session(session_id, &text))
}

#[cfg(test)]
mod tests {
    use super::*;

    // FR-057: Codex's own answer reads the same as what its sessions write.
    #[test]
    fn an_answer_of_codex_reads_like_a_rollout() {
        let answer = json!({"ordinaryUsageAllowed":true, "rateLimitsByLimitId":null,
            "rateLimits":{"limitId":"codex", "planType":"pro", "rateLimitReachedType":null,
                "primary":{"usedPercent":12,"windowDurationMins":300,"resetsAt":1798600000},
                "secondary":{"usedPercent":47,"windowDurationMins":10080,"resetsAt":1798900000},
                "credits":{"hasCredits":true,"unlimited":false,"balance":"5"}}});
        let written = json!({"plan_type":"pro", "rate_limit_reached_type":null,
            "primary":{"used_percent":12,"window_minutes":300,"resets_at":1798600000},
            "secondary":{"used_percent":47,"window_minutes":10080,"resets_at":1798900000},
            "credits":{"has_credits":true,"unlimited":false,"balance":"5"}});
        let read = parse_answered_limits(&answer);
        assert_eq!(read, parse_rate_limits_at(&written, None));
        assert_eq!(read.unwrap().windows.len(), 2);

        let full = json!({"rateLimits":{"rateLimitReachedType":"rate_limit_reached",
            "primary":{"usedPercent":100}, "secondary":null, "credits":null}});
        let read = parse_answered_limits(&full).unwrap();
        assert!(read.limit_reached);
        assert_eq!((read.windows.len(), read.credits), (1, None));
        for nothing in [json!({}), json!({"rateLimits":{"primary":null}})] {
            assert_eq!(parse_answered_limits(&nothing), None);
        }
    }

    #[test]
    fn a_rollout_names_its_conversation() {
        let id = "019a1b2c-3d4e-7f60-8a9b-0c1d2e3f4a5b";
        let path = PathBuf::from(format!(
            "/s/2026/11/24/rollout-2026-11-24T01-02-03-{id}.jsonl"
        ));
        assert_eq!(rollout_session_id(&path), Some(id));
        assert_eq!(rollout_session_id(Path::new("/s/short.jsonl")), None);
        assert_eq!(rollout_session_id(Path::new("/s/notes.txt")), None);
    }

    fn now() -> UtcTimestamp {
        UtcTimestamp::from_timestamp(1_780_000_000, 0).unwrap()
    }

    fn write_auth_fixture(home: &Path) {
        let auth = home.join("auth.json");
        fs::write(
            &auth,
            r#"{"tokens":{"account_id":"account-a","access_token":"fixture-token"}}"#,
        )
        .unwrap();
        fs::File::options()
            .write(true)
            .open(auth)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified((now() - Duration::seconds(60)).into()))
            .unwrap();
    }

    /// Pin a file's mtime so ordering tests do not sleep to tell files apart.
    fn set_modified(path: &Path, at: UtcTimestamp) {
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(at.into()))
            .unwrap();
    }

    fn write_account_fixture(home: &Path, event_at: UtcTimestamp) {
        write_auth_fixture(home);
        let sessions = home.join("sessions");
        fs::create_dir_all(&sessions).unwrap();
        fs::write(
            sessions.join("rollout-fixture.jsonl"),
            serde_json::json!({
                "timestamp": event_at.to_rfc3339(),
                "payload": {"type":"token_count", "rate_limits": {
                    "primary":{"used_percent":20.0,"window_minutes":300,"resets_in_seconds":600}
                }}
            })
            .to_string(),
        )
        .unwrap();
    }

    #[test]
    fn rereading_rollout_does_not_refresh_observation_or_relative_reset() {
        let dir = tempfile::tempdir().unwrap();
        let event_at = now() - Duration::seconds(30);
        write_account_fixture(dir.path(), event_at);
        let first = read_codex_account(dir.path(), now());
        let later = read_codex_account(dir.path(), now() + Duration::seconds(120));
        assert_eq!(first.fetched_at, Some(event_at));
        assert_eq!(later.fetched_at, Some(event_at));
        assert_eq!(
            first.windows[0].resets_at,
            Some(event_at + Duration::seconds(600))
        );
        assert_eq!(later.windows[0].resets_at, first.windows[0].resets_at);
        let aged = read_codex_account(dir.path(), now() + Duration::seconds(700));
        assert!(matches!(aged.state, UsageState::Stale { .. }));
        assert_eq!(aged.fetched_at, Some(event_at));
    }

    #[test]
    fn account_does_not_attribute_pre_auth_rollout_to_current_credentials() {
        let dir = tempfile::tempdir().unwrap();
        write_account_fixture(dir.path(), now() - Duration::seconds(120));
        let account = read_codex_account(dir.path(), now());
        assert!(account.windows.is_empty());
        assert!(account.fetched_at.is_none());
    }

    #[test]
    fn parses_epoch_resets_at_schema() {
        let rl = serde_json::json!({
            "limit_id": "codex",
            "primary": {"used_percent": 0.0, "window_minutes": 300, "resets_at": 1780376627},
            "secondary": {"used_percent": 23.0, "window_minutes": 10080, "resets_at": 1780899120},
            "plan_type": "pro",
            "rate_limit_reached_type": null
        });
        let acc = parse_rate_limits(&rl, now()).unwrap();
        assert_eq!(acc.plan.as_deref(), Some("pro"));
        assert!(!acc.limit_reached);
        assert_eq!(acc.windows.len(), 2);
        assert_eq!(acc.windows[0].kind, WindowKind::FiveHour);
        assert_eq!(acc.windows[1].kind, WindowKind::Weekly);
        assert_eq!(acc.windows[1].used_percent, 23.0);
        assert_eq!(
            acc.windows[0].resets_at,
            UtcTimestamp::from_timestamp(1780376627, 0)
        );
    }

    #[test]
    fn classifies_by_window_minutes_not_key_position() {
        // Issue #3860 AC-1: the 2026-09 upstream schema dropped the 5h window
        // and made `primary` the weekly pool with `secondary: null`.
        let rl = serde_json::json!({
            "limit_id": "codex",
            "primary": {"used_percent": 5.0, "window_minutes": 10080, "resets_at": 1788861607},
            "secondary": null,
            "credits": {"has_credits": false, "unlimited": false, "balance": "0"},
            "plan_type": "pro",
            "rate_limit_reached_type": null
        });
        let acc = parse_rate_limits(&rl, now()).unwrap();
        assert_eq!(acc.windows.len(), 1);
        assert_eq!(acc.windows[0].kind, WindowKind::Weekly);
        assert_eq!(acc.windows[0].used_percent, 5.0);
        assert_eq!(acc.windows[0].window_minutes, Some(10080));
        assert_eq!(acc.plan.as_deref(), Some("pro"));
    }

    #[test]
    fn legacy_schema_keeps_five_hour_and_weekly() {
        // Issue #3860 AC-2: the pre-2026-09 layout (primary=5h, secondary=7d)
        // still classifies as before and carries its window length.
        let rl = serde_json::json!({
            "primary": {"used_percent": 0.0, "window_minutes": 300, "resets_at": 1780376627},
            "secondary": {"used_percent": 23.0, "window_minutes": 10080, "resets_at": 1780899120}
        });
        let acc = parse_rate_limits(&rl, now()).unwrap();
        assert_eq!(acc.windows[0].kind, WindowKind::FiveHour);
        assert_eq!(acc.windows[0].window_minutes, Some(300));
        assert_eq!(acc.windows[1].kind, WindowKind::Weekly);
        assert_eq!(acc.windows[1].window_minutes, Some(10080));
    }

    #[test]
    fn missing_window_minutes_is_unknown_not_guessed() {
        // Issue #3860 AC-3: without `window_minutes` the key position is not
        // trusted; the window is kept but its kind stays Unknown.
        let rl = serde_json::json!({
            "primary": {"used_percent": 12.0, "resets_at": 1780376627}
        });
        let acc = parse_rate_limits(&rl, now()).unwrap();
        assert_eq!(acc.windows.len(), 1);
        assert_eq!(acc.windows[0].kind, WindowKind::Unknown);
        assert_eq!(acc.windows[0].window_minutes, None);
        assert_eq!(acc.windows[0].used_percent, 12.0);
        assert_eq!(
            acc.windows[0].resets_at,
            UtcTimestamp::from_timestamp(1780376627, 0)
        );
    }

    #[test]
    fn unrecognized_window_minutes_is_kept_as_unknown() {
        // Issue #3860 AC-5: a length that matches no known window is not
        // dropped and not forced into a known kind.
        let rl = serde_json::json!({
            "primary": {"used_percent": 40.0, "window_minutes": 1440, "resets_at": 1780376627},
            "secondary": {"used_percent": 7.0, "window_minutes": 10080}
        });
        let acc = parse_rate_limits(&rl, now()).unwrap();
        assert_eq!(acc.windows.len(), 2);
        assert_eq!(acc.windows[0].kind, WindowKind::Unknown);
        assert_eq!(acc.windows[0].window_minutes, Some(1440));
        assert_eq!(acc.windows[0].used_percent, 40.0);
        assert_eq!(acc.windows[1].kind, WindowKind::Weekly);
    }

    #[test]
    fn code_review_pool_kind_is_key_scoped() {
        // `code_review` names a distinct sub-limit pool, so it keeps its pool
        // kind while still recording its window length.
        let rl = serde_json::json!({
            "primary": {"used_percent": 1.0, "window_minutes": 10080},
            "code_review": {"used_percent": 6.0, "window_minutes": 10080}
        });
        let acc = parse_rate_limits(&rl, now()).unwrap();
        assert_eq!(acc.windows[1].kind, WindowKind::CodeReviewWeekly);
        assert_eq!(acc.windows[1].window_minutes, Some(10080));
    }

    #[test]
    fn parses_relative_resets_in_seconds_schema() {
        let rl = serde_json::json!({
            "primary": {"used_percent": 10.0, "window_minutes": 299, "resets_in_seconds": 600},
            "secondary": {"used_percent": 5.0, "window_minutes": 10079, "resets_in_seconds": 3600}
        });
        let acc = parse_rate_limits(&rl, now()).unwrap();
        assert_eq!(
            acc.windows[0].resets_at,
            Some(now() + Duration::seconds(600))
        );
        assert_eq!(acc.plan, None);
    }

    #[test]
    fn includes_code_review_when_present() {
        let rl = serde_json::json!({
            "primary": {"used_percent": 1.0},
            "secondary": {"used_percent": 2.0},
            "code_review": {"used_percent": 6.0}
        });
        let acc = parse_rate_limits(&rl, now()).unwrap();
        assert_eq!(acc.windows.len(), 3);
        assert_eq!(acc.windows[2].kind, WindowKind::CodeReviewWeekly);
    }

    #[test]
    fn null_rate_limits_is_none() {
        assert!(parse_rate_limits(&Value::Null, now()).is_none());
    }

    #[test]
    fn limit_reached_from_reached_type() {
        let rl = serde_json::json!({
            "primary": {"used_percent": 100.0},
            "rate_limit_reached_type": "primary"
        });
        let acc = parse_rate_limits(&rl, now()).unwrap();
        assert!(acc.limit_reached);
    }

    /// Issue #5037: the live account continued serving requests at 100% with
    /// credits, and the provider explicitly reported no refusal.
    #[test]
    fn a_full_subscription_with_credits_is_not_a_provider_refusal() {
        let mut limits = serde_json::json!({
            "primary": {"used_percent": 100, "window_minutes": 10080},
            "rate_limit_reached_type": null,
            "credits": {"has_credits": true, "unlimited": false}
        });
        let account = parse_rate_limits(&limits, now()).unwrap();
        assert_eq!(account.windows[0].used_percent, 100.0);
        assert!(
            !account.limit_reached,
            "available credits keep the account usable"
        );

        limits["rate_limit_reached_type"] = serde_json::json!("usage_limit");
        assert!(
            parse_rate_limits(&limits, now()).unwrap().limit_reached,
            "an explicit provider refusal still takes precedence"
        );
    }

    #[test]
    fn codex_credits_survive_direct_and_cached_account_readers() {
        let home = tempfile::tempdir().unwrap();
        write_auth_fixture(home.path());
        fs::create_dir(home.path().join("sessions")).unwrap();
        let rollout = home.path().join("sessions/rollout-credits.jsonl");
        let mut event = serde_json::json!({
            "timestamp": now().to_rfc3339(),
            "payload": {"type":"token_count", "rate_limits": {
                "primary":{"used_percent":100,"window_minutes":10080},
                "rate_limit_reached_type":null,
                "credits":{"has_credits":true,"unlimited":false,"balance":"37669.9"}
            }}
        });
        fs::write(&rollout, event.to_string()).unwrap();
        let account = read_codex_account(home.path(), now());
        let mut cache = super::super::cache::UsageCache::default();
        assert_eq!(
            cache.codex_account_since(home.path(), now(), auth_modified_at(home.path())),
            account
        );
        assert!(!account.limit_reached);
        assert_eq!(
            serde_json::to_value(account).unwrap()["credits"],
            serde_json::json!({
                "has_credits":true,"unlimited":false,"balance":37669.9
            })
        );

        event["payload"]["rate_limits"]["credits"] = serde_json::json!({
            "has_credits":false,"unlimited":false,"balance":0
        });
        fs::write(&rollout, event.to_string()).unwrap();
        assert_eq!(
            serde_json::to_value(read_codex_account(home.path(), now())).unwrap()["credits"],
            serde_json::json!({"has_credits":false,"unlimited":false,"balance":0.0})
        );
        // What does not say it all is no answer, least of all that there are none.
        for unsaid in [
            serde_json::json!({"balance":200}),
            serde_json::json!({"has_credits":false}),
        ] {
            event["payload"]["rate_limits"]["credits"] = unsaid;
            fs::write(&rollout, event.to_string()).unwrap();
            assert!(serde_json::to_value(read_codex_account(home.path(), now()))
                .unwrap()
                .get("credits")
                .is_none());
        }
        event["payload"]["rate_limits"]["credits"] = Value::Null;
        fs::write(&rollout, event.to_string()).unwrap();
        assert!(serde_json::to_value(read_codex_account(home.path(), now()))
            .unwrap()
            .get("credits")
            .is_none());
    }

    #[test]
    fn account_from_jsonl_uses_last_token_count() {
        let jsonl = concat!(
            r#"{"type":"session_meta","payload":{"id":"abc","model":"gpt-5.5"}}"#,
            "\n",
            r#"{"timestamp":"t","type":"event_msg","payload":{"type":"token_count","rate_limits":{"primary":{"used_percent":1.0}},"info":{}}}"#,
            "\n",
            r#"{"timestamp":"t","type":"event_msg","payload":{"type":"token_count","rate_limits":{"primary":{"used_percent":42.0}},"info":{}}}"#,
            "\n",
        );
        let acc = parse_codex_account(jsonl, now()).unwrap();
        assert_eq!(acc.windows[0].used_percent, 42.0);
    }

    #[test]
    fn auth_account_label_prefers_email_from_id_token() {
        let body = r#"{"tokens":{"id_token":"eyJhbGciOiJub25lIn0.eyJlbWFpbCI6ImNvZGV4QGV4YW1wbGUuY29tIiwibmFtZSI6IkNvZGV4IFVzZXIifQ.sig"}}"#;
        assert_eq!(
            parse_auth_account_label(body).as_deref(),
            Some("codex@example.com")
        );
    }

    #[test]
    fn auth_account_label_falls_back_to_name() {
        let body =
            r#"{"tokens":{"id_token":"eyJhbGciOiJub25lIn0.eyJuYW1lIjoiQ29kZXggVXNlciJ9.sig"}}"#;
        assert_eq!(
            parse_auth_account_label(body).as_deref(),
            Some("Codex User")
        );
    }

    #[test]
    fn auth_account_label_ignores_invalid_token() {
        assert_eq!(
            parse_auth_account_label(r#"{"tokens":{"id_token":"not-a-jwt"}}"#),
            None
        );
    }

    #[test]
    fn session_usage_aggregates_totals_and_context() {
        let jsonl = concat!(
            r#"{"type":"session_meta","payload":{"id":"abc","model":"gpt-5.5"}}"#,
            "\n",
            r#"{"payload":{"type":"token_count","rate_limits":null,"info":{"total_token_usage":{"input_tokens":100,"cached_input_tokens":40,"output_tokens":20,"total_tokens":160},"last_token_usage":{"input_tokens":80,"cached_input_tokens":10},"model_context_window":200000}}}"#,
            "\n",
        );
        let s = parse_codex_session("abc", jsonl);
        assert_eq!(s.input_tokens, 100);
        assert_eq!(s.output_tokens, 20);
        assert_eq!(s.total_tokens, 160);
        // A reported window takes precedence over the model's 400k estimate.
        assert_eq!(s.context_limit_tokens, Some(200000));
        // input_tokens already includes the cached portion; no double-count.
        assert_eq!(s.context_used_tokens, Some(80));
        assert_eq!(s.model.as_deref(), Some("gpt-5.5"));
        assert_eq!(s.state, UsageState::Ok);
        assert!(s.eligible);
        let wire = serde_json::to_value(&s).unwrap();
        assert_eq!(wire["cache_read_tokens"], 40);
        assert!(wire["cache_creation_tokens"].is_null());
        assert!(wire["reported_context_left_pct"].is_null());
    }

    // Issue #3986: when a rollout omits `model_context_window`, the model name
    // still yields an estimated window through the shared catalog lookup
    // instead of silently dropping the context-left percentage.
    #[test]
    fn session_usage_falls_back_to_model_context_when_window_missing() {
        let jsonl = concat!(
            r#"{"type":"session_meta","payload":{"id":"abc","model":"gpt-6-astra"}}"#,
            "\n",
            r#"{"payload":{"type":"token_count","rate_limits":null,"info":{"total_token_usage":{"input_tokens":100,"cached_input_tokens":40,"output_tokens":20,"total_tokens":160},"last_token_usage":{"input_tokens":80,"cached_input_tokens":10}}}}"#,
            "\n",
        );
        let s = parse_codex_session("abc", jsonl);
        assert_eq!(s.model.as_deref(), Some("gpt-6-astra"));
        assert_eq!(s.context_limit_tokens, Some(400_000));
        assert_eq!(s.context_used_tokens, Some(80));
        assert!(s.context_left_pct.is_some());
    }

    #[test]
    fn read_account_handles_missing_dir() {
        let dir = tempfile::tempdir().unwrap();
        let acc = read_codex_account(dir.path(), now());
        assert_eq!(acc.state, UsageState::NoData);
        assert_eq!(acc.provider, UsageProvider::Codex);
    }

    #[test]
    fn newest_rollout_picks_latest_by_mtime() {
        let dir = tempfile::tempdir().unwrap();
        write_auth_fixture(dir.path());
        let day = dir.path().join("sessions/2026/06/02");
        fs::create_dir_all(&day).unwrap();
        let older = day.join("rollout-2026-06-02T08-00-00-aaaa.jsonl");
        let newer = day.join("rollout-2026-06-02T09-00-00-bbbb.jsonl");
        // Written newest-first with explicit mtimes: only the mtime, not the
        // write order, makes `newer` the newest.
        fs::write(&newer, serde_json::json!({"timestamp": now().to_rfc3339(), "payload":{"type":"token_count","rate_limits":{"primary":{"used_percent":2.0}},"info":{}}}).to_string()).unwrap();
        fs::write(&older, serde_json::json!({"timestamp": (now() - Duration::seconds(1)).to_rfc3339(), "payload":{"type":"token_count","rate_limits":{"primary":{"used_percent":1.0}},"info":{}}}).to_string()).unwrap();
        set_modified(&newer, now());
        set_modified(&older, now() - Duration::seconds(60));
        let picked = newest_rollout(dir.path()).unwrap();
        assert_eq!(picked, newer);
        let acc = read_codex_account(dir.path(), now());
        assert_eq!(acc.windows[0].used_percent, 2.0);

        // session lookup by uuid fragment
        let found = rollout_for_session(dir.path(), "bbbb").unwrap();
        assert_eq!(found, newer);
    }

    #[test]
    fn account_skips_newest_rollout_without_rate_limits() {
        let dir = tempfile::tempdir().unwrap();
        write_auth_fixture(dir.path());
        let day = dir.path().join("sessions/2026/06/02");
        fs::create_dir_all(&day).unwrap();
        let older = day.join("rollout-2026-06-02T08-00-00-aaaa.jsonl");
        let newer = day.join("rollout-2026-06-02T09-00-00-bbbb.jsonl");
        // Older has rate_limits; the newer (fresh session) has none yet.
        fs::write(
            &older,
            serde_json::json!({"timestamp": now().to_rfc3339(), "payload":{"type":"token_count","rate_limits":{"primary":{"used_percent":7.0}},"info":{}}}).to_string(),
        )
        .unwrap();
        fs::write(
            &newer,
            r#"{"payload":{"type":"session_meta","payload":{"id":"bbbb"}}}"#,
        )
        .unwrap();
        set_modified(&older, now() - Duration::seconds(60));
        set_modified(&newer, now());
        assert_eq!(newest_rollout(dir.path()).unwrap(), newer);
        let acc = read_codex_account(dir.path(), now());
        assert_eq!(acc.state, UsageState::Ok);
        assert_eq!(acc.windows[0].used_percent, 7.0);
    }

    #[test]
    fn read_account_includes_local_auth_account_label() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("auth.json"),
            r#"{"tokens":{"id_token":"eyJhbGciOiJub25lIn0.eyJlbWFpbCI6ImNvZGV4QGV4YW1wbGUuY29tIiwibmFtZSI6IkNvZGV4IFVzZXIifQ.sig"}}"#,
        )
        .unwrap();
        fs::File::options()
            .write(true)
            .open(dir.path().join("auth.json"))
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified((now() - Duration::seconds(1)).into()))
            .unwrap();
        let day = dir.path().join("sessions/2026/06/25");
        fs::create_dir_all(&day).unwrap();
        fs::write(
            day.join("rollout-2026-06-25T08-00-00-aaaa.jsonl"),
            serde_json::json!({"timestamp": now().to_rfc3339(), "payload":{"type":"token_count","rate_limits":{"primary":{"used_percent":12.0},"plan_type":"pro"},"info":{}}}).to_string(),
        )
        .unwrap();

        let acc = read_codex_account(dir.path(), now());

        assert_eq!(acc.account_label.as_deref(), Some("codex@example.com"));
        assert_eq!(acc.plan.as_deref(), Some("pro"));
    }

    #[test]
    fn account_identity_survives_token_refresh_but_changes_with_account() {
        let identity = |id: &str, token: &str| {
            parse_auth_account_identity(
                &serde_json::json!({"tokens":{"account_id":id,"access_token":token}}).to_string(),
            )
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

    #[test]
    fn newest_account_uses_event_time_instead_of_file_write_time() {
        let dir = tempfile::tempdir().unwrap();
        write_account_fixture(dir.path(), now());
        fs::write(
            dir.path().join("sessions/rollout-newer-file.jsonl"),
            serde_json::json!({
                "timestamp": (now() - Duration::seconds(10)).to_rfc3339(),
                "payload":{"type":"token_count","rate_limits":{"primary":{"used_percent":100.0}}}
            })
            .to_string(),
        )
        .unwrap();
        let account = read_codex_account(dir.path(), now());
        assert_eq!(account.windows[0].used_percent, 20.0);
        assert_eq!(account.fetched_at, Some(now()));
    }

    #[test]
    fn unbound_or_undated_rollout_cannot_supply_fresh_evidence() {
        let dir = tempfile::tempdir().unwrap();
        write_account_fixture(dir.path(), now());
        fs::remove_file(dir.path().join("auth.json")).unwrap();
        let unbound = read_codex_account(dir.path(), now());
        assert!(
            unbound.windows.is_empty(),
            "missing credentials must discard old quota windows"
        );
        assert!(unbound.fetched_at.is_none());
        assert_eq!(unbound.state, UsageState::NoData);
        write_auth_fixture(dir.path());
        fs::write(dir.path().join("sessions/rollout-fixture.jsonl"),
            r#"{"payload":{"type":"token_count","rate_limits":{"primary":{"used_percent":1.0,"resets_in_seconds":600}}}}"#).unwrap();
        let undated = read_codex_account(dir.path(), now());
        assert!(undated.fetched_at.is_none());
        assert!(undated.windows.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn rollout_walk_does_not_reenter_an_ancestor_through_a_symlink() {
        // One link per tree: without the guard, two would branch exponentially.
        for (link, target) in [("next", "."), ("2026/12/back", "../..")] {
            let home = tempfile::tempdir().unwrap();
            let sessions = home.path().join("sessions");
            let day = sessions.join("2026/12");
            fs::create_dir_all(&day).unwrap();
            fs::write(sessions.join("rollout-root.jsonl"), "").unwrap();
            fs::write(day.join("rollout-day.jsonl"), "").unwrap();
            std::os::unix::fs::symlink(target, sessions.join(link)).unwrap();

            let mut found = recent_rollouts(home.path(), usize::MAX);
            found.sort();
            assert_eq!(
                found,
                [
                    day.join("rollout-day.jsonl"),
                    sessions.join("rollout-root.jsonl")
                ],
                "{link} -> {target}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn rollout_walk_keeps_deep_trees_and_shared_links() {
        let home = tempfile::tempdir().unwrap();
        let shared = tempfile::tempdir().unwrap();
        fs::write(shared.path().join("rollout-shared.jsonl"), "").unwrap();
        // `sessions` itself is a link in the homes gwt creates for extra accounts.
        let store = home.path().join("store");
        let deep = (0..64).fold(store.clone(), |dir, _| dir.join("d"));
        fs::create_dir_all(&deep).unwrap();
        fs::write(deep.join("rollout-deep.jsonl"), "").unwrap();
        let sessions = home.path().join("sessions");
        std::os::unix::fs::symlink(&store, &sessions).unwrap();
        for link in ["one", "two"] {
            std::os::unix::fs::symlink(shared.path(), store.join(link)).unwrap();
        }

        let mut found = recent_rollouts(home.path(), usize::MAX);
        found.sort();
        let deep_seen = (0..64).fold(sessions.clone(), |dir, _| dir.join("d"));
        assert_eq!(
            found,
            [
                deep_seen.join("rollout-deep.jsonl"),
                sessions.join("one/rollout-shared.jsonl"),
                sessions.join("two/rollout-shared.jsonl"),
            ]
        );
    }

    #[test]
    fn rollout_walk_keeps_directories_that_cannot_be_identified() {
        let home = tempfile::tempdir().unwrap();
        let day = home.path().join("sessions/2026/12");
        fs::create_dir_all(&day).unwrap();
        fs::write(day.join("rollout-day.jsonl"), "").unwrap();

        let mut found = Vec::new();
        visit_rollouts_below(
            &home.path().join("sessions"),
            &|_| Err::<PathBuf, _>(std::io::ErrorKind::Unsupported.into()),
            &mut Vec::new(),
            &mut |path, _| found.push(path),
        );
        assert_eq!(found, [day.join("rollout-day.jsonl")]);
    }

    #[cfg(unix)]
    #[test]
    fn rollout_walk_does_not_reenter_an_ancestor_when_identification_fails() {
        for (link, target) in [("next", "."), ("2026/12/back", "../..")] {
            for only_the_root_fails in [false, true] {
                let home = tempfile::tempdir().unwrap();
                let sessions = home.path().join("sessions");
                let day = sessions.join("2026/12");
                fs::create_dir_all(&day).unwrap();
                fs::write(day.join("rollout-day.jsonl"), "").unwrap();
                std::os::unix::fs::symlink(target, sessions.join(link)).unwrap();

                let mut found = Vec::new();
                visit_rollouts_below(
                    &sessions,
                    &|dir| {
                        if only_the_root_fails && dir != sessions {
                            fs::canonicalize(dir)
                        } else {
                            Err(std::io::ErrorKind::Unsupported.into())
                        }
                    },
                    &mut Vec::new(),
                    &mut |path, _| found.push(path),
                );
                assert_eq!(
                    found,
                    [day.join("rollout-day.jsonl")],
                    "{link} -> {target}, only the root fails: {only_the_root_fails}"
                );
            }
        }
    }

    #[test]
    fn rollouts_modified_since_orders_newest_first_and_caps() {
        let dir = tempfile::tempdir().unwrap();
        let day = dir.path().join("sessions/2026/05/28");
        fs::create_dir_all(&day).unwrap();
        let older = day.join("rollout-2026-05-28T08-00-00-aaaa.jsonl");
        let newer = day.join("rollout-2026-05-28T09-00-00-bbbb.jsonl");
        // Written newest-first with explicit mtimes: only the mtime, not the
        // write order, decides the result order.
        fs::write(&newer, "{}").unwrap();
        fs::write(&older, "{}").unwrap();
        set_modified(&newer, now());
        set_modified(&older, now() - Duration::seconds(60));
        // Files that are not `rollout-*.jsonl` are ignored.
        fs::write(day.join("other.jsonl"), "{}").unwrap();
        let found = rollouts_modified_since(dir.path(), std::time::SystemTime::UNIX_EPOCH, 10);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0], newer);
        // `limit` caps to the newest.
        let one = rollouts_modified_since(dir.path(), std::time::SystemTime::UNIX_EPOCH, 1);
        assert_eq!(one, vec![newer]);
        // A future cutoff excludes everything.
        let far = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
        assert!(rollouts_modified_since(dir.path(), far, 10).is_empty());
    }

    #[test]
    fn read_codex_session_reads_rollout_by_id() {
        let dir = tempfile::tempdir().unwrap();
        let day = dir.path().join("sessions/2026/05/28");
        fs::create_dir_all(&day).unwrap();
        fs::write(
            day.join("rollout-2026-05-28T09-00-00-bbbb.jsonl"),
            r#"{"payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":7,"output_tokens":3,"total_tokens":10}}}}"#,
        )
        .unwrap();
        let s = read_codex_session(dir.path(), "bbbb").unwrap();
        assert_eq!(s.input_tokens, 7);
        assert_eq!(s.total_tokens, 10);
        // Unknown session id → None.
        assert!(read_codex_session(dir.path(), "zzzz").is_none());
    }

    #[test]
    fn parse_codex_session_without_token_count_is_nodata() {
        let s = parse_codex_session("sid", r#"{"payload":{"type":"session_meta"}}"#);
        assert_eq!(s.state, UsageState::NoData);
        assert_eq!(s.total_tokens, 0);
        assert!(s.context_used_tokens.is_none());
    }
}
