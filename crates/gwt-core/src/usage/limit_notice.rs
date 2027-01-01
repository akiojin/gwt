//! Recognize a provider's own quota or reauthentication notice on an agent's
//! final terminal screen (Issues #3616 and #4224).
//!
//! Running out of quota is neither success nor failure of the work: the
//! account ran out, the branch did not. The providers state this outright and
//! also state when access returns, so this is the one stall whose cause and
//! duration can be read directly instead of inferred from elapsed time.
//!
//! Detection requires the CLI's refusal response or rate-limit-options menu.
//! A quotation anywhere in an agent transcript is not refusal evidence, even
//! when it persists at the bottom of the screen (Issue #5037).

use time::{Date, Month, OffsetDateTime, PrimitiveDateTime};

use super::{local_time_at, UsageProvider};
use crate::timestamp::UtcTimestamp;

/// How many trailing non-empty lines may carry the notice. The Codex notice
/// soft-wraps over two lines and Claude's over one, so a small window is
/// enough while still rejecting a quoted mention scrolled above.
const TAIL_LINES: usize = 8;

/// A provider notice that the account's quota is exhausted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderLimitNotice {
    /// Provider named by the notice itself, when its wording identifies one.
    /// `None` when the text is provider-neutral — callers that know which agent
    /// the pane is running should prefer that, since the pane's own agent id is
    /// authoritative about whose account ran out.
    pub provider: Option<UsageProvider>,
    /// When the provider said access returns, `None` when it printed no usable
    /// instant. Callers must treat `None` as "unknown", never as "now".
    pub resets_at: Option<UtcTimestamp>,
}

/// A native screen match and the structural evidence that authenticated it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderLimitScreenMatch {
    pub notice: ProviderLimitNotice,
    pub region: &'static str,
    pub pattern: &'static str,
    /// Which limit the tool names, such as `weekly` or `fable weekly`, in lower
    /// case. `None`: it names none, or says only that it is a usage limit.
    pub limit: Option<String>,
}

/// Classify the tail of `screen` as a provider usage-limit notice.
///
/// `observed_at` supplies the reference instant for the local offset that bare
/// wall-clock times ("resets 3pm") are interpreted in — providers print local
/// times without a zone, so the caller's zone is the only available anchor.
pub fn detect_provider_limit_notice(
    screen: &str,
    observed_at: UtcTimestamp,
) -> Option<ProviderLimitNotice> {
    detect_provider_limit_screen_match(screen, observed_at).map(|matched| matched.notice)
}

/// Preserve the whole rendered screen when calling this: leading indentation
/// and Markdown fences distinguish tool/code quotations from native responses.
pub fn detect_provider_limit_screen_match(
    screen: &str,
    observed_at: UtcTimestamp,
) -> Option<ProviderLimitScreenMatch> {
    detect_provider_limit_screen_match_with_clock(screen, || local_time_at(observed_at.timestamp()))
}

fn detect_provider_limit_screen_match_with_clock(
    screen: &str,
    now: impl Fn() -> OffsetDateTime,
) -> Option<ProviderLimitScreenMatch> {
    let lines: Vec<&str> = screen.lines().collect();
    if let Some(reset) = claude_limit_footer(&lines) {
        let now = now();
        let text = normalize_tail(reset);
        let resets_at = parse_reset(&text, &text.to_ascii_lowercase(), now);
        if resets_at.is_none_or(|reset| reset.timestamp() > now.unix_timestamp()) {
            return Some(ProviderLimitScreenMatch {
                notice: ProviderLimitNotice {
                    provider: Some(UsageProvider::ClaudeCode),
                    resets_at,
                },
                region: "input_footer",
                pattern: "claude_limit_footer",
                limit: None,
            });
        }
    }
    let mut standing = None;
    for response in native_screen_responses(&lines) {
        // An answer or a tool call below a refusal: the agent went on.
        if is_agent_output(response[0]) {
            standing = None;
            continue;
        }
        let Some(Refusal {
            provider,
            region,
            pattern,
            text,
            haystack,
        }) = refusal(response)
        else {
            continue;
        };
        let now = now();
        let resets_at = parse_reset(&text, &haystack, now);
        // The screen keeps a notice after the limit it announced has ended. A
        // newer one may stand below it.
        if resets_at.is_some_and(|reset| reset.timestamp() <= now.unix_timestamp()) {
            continue;
        }
        standing.get_or_insert(ProviderLimitScreenMatch {
            notice: ProviderLimitNotice {
                provider: Some(provider),
                resets_at,
            },
            region,
            pattern,
            limit: named_limit(&haystack),
        });
    }
    standing
}

/// What a response says in the words of a tool that refuses at a usage limit.
struct Refusal {
    provider: UsageProvider,
    region: &'static str,
    pattern: &'static str,
    text: String,
    haystack: String,
}

fn refusal(response: &[&str]) -> Option<Refusal> {
    let trimmed = response[0].trim();
    let text = normalize_tail(&response.join("\n"));
    let haystack = text.to_ascii_lowercase();
    let (provider, region, pattern) = if trimmed == "What do you want to do?"
        && response[1..].iter().any(|line| {
            let option = line.trim();
            // Claude Code 2.1.291 says "Wait", and 2.1.358 "Stop and wait".
            option.starts_with("❯ ")
                && option
                    .to_ascii_lowercase()
                    .contains("wait for limit to reset")
        }) {
        (
            UsageProvider::ClaudeCode,
            "rate_limit_options",
            "claude_wait_for_reset",
        )
    } else {
        let heading = &text;
        let native = if heading.starts_with("■ You've hit your usage limit.") {
            Some((UsageProvider::Codex, "codex_usage_limit"))
        } else if heading.starts_with("Claude usage limit reached.") {
            Some((UsageProvider::ClaudeCode, "claude_usage_limit"))
        } else if heading.starts_with("You've hit your ")
            && response[1..]
                .iter()
                .any(|line| line.trim_start().starts_with("/usage-credits "))
        {
            Some((UsageProvider::ClaudeCode, "claude_usage_credits"))
        } else {
            None
        };
        let Some((provider, pattern)) = native else {
            return None;
        };
        if !(states_a_limit_was_reached(&haystack)
            || pattern == "claude_usage_credits" && named_limit(&haystack).is_some())
            || !states_a_consequence(&haystack)
            || is_model_fallback(&haystack)
        {
            return None;
        }
        (provider, "provider_response", pattern)
    };
    Some(Refusal {
        provider,
        region,
        pattern,
        text,
        haystack,
    })
}

/// Whose refusal at a usage limit `said` is, as the screen of the tool shows it.
/// Unlike [`detect_provider_limit_notice`] this asks for no time: in the record
/// of a conversation it stays a refusal after the limit has ended, and the clock
/// it names can be one of another zone.
pub fn provider_that_refuses_at_a_limit(said: &str) -> Option<UsageProvider> {
    let lines: Vec<&str> = said.lines().collect();
    let found = native_screen_responses(&lines).find_map(refusal);
    found.map(|refusal| refusal.provider)
}

/// The words between "hit your" and "limit" of a refusal.
fn named_limit(haystack: &str) -> Option<String> {
    let (_, rest) = haystack.split_once("hit your ")?;
    let (name, _) = rest.split_once(" limit")?;
    (name != "usage" && name.split(' ').count() <= 4).then(|| name.to_string())
}

/// Whether the end of `screen` shows that the tool works on a turn. Codex and
/// Claude Code both say how to interrupt it for as long as they do.
pub fn shows_work(screen: &str) -> bool {
    let lines: Vec<&str> = screen
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    lines[lines.len().saturating_sub(TAIL_LINES)..]
        .iter()
        .any(|line| line.contains("esc to interrupt"))
}

/// Newer Claude Code (seen on 2.1.358) says it under its own input box, where
/// neither an answer nor a file can put words: "⚠ Usage limit reached · limit
/// resets 2:30pm". The notice above the box is indented there like any tool
/// output, so it proves nothing by itself.
fn claude_limit_footer<'a>(lines: &'a [&'a str]) -> Option<&'a str> {
    let rule = |line: &&str| {
        let line = line.trim();
        line.chars().count() >= 20 && line.chars().all(|character| character == '─')
    };
    let below = lines.iter().rposition(rule)?;
    lines[..below].iter().rposition(rule)?;
    lines[below + 1..]
        .iter()
        .map(|line| after_glyph(line.trim()))
        .find(|line| line.starts_with("Usage limit reached · limit resets "))
}

/// The words of a line that the CLI starts with one sign of its own.
fn after_glyph(line: &str) -> &str {
    match line.split_once(' ') {
        Some((sign, words))
            if sign.chars().count() == 1 && !sign.chars().any(char::is_alphanumeric) =>
        {
            words.trim_start()
        }
        _ => line,
    }
}

/// Recognize a native request to sign in again without treating a quota reset,
/// model fallback, or a generic HTTP authorization failure as reauthentication.
///
/// The screen keeps the notice after the person signed in and the agent went
/// on, so one with a later answer or tool call of the agent below it is over.
pub fn detect_provider_auth_notice(screen: &str) -> Option<UsageProvider> {
    let lines: Vec<&str> = screen.lines().collect();
    if grok_asks_to_sign_in(&lines) {
        return Some(UsageProvider::GrokBuild);
    }
    let mut standing = None;
    for response in native_screen_responses(&lines) {
        if let Some(provider) = auth_notice(response) {
            standing = Some(provider);
        } else if standing.is_some() && is_agent_output(response[0]) {
            standing = None;
        }
    }
    standing
}

/// How many requests to sign in again `screen` shows, also ones further up. One
/// more than before is a new refusal, however much of the old one is left.
pub fn count_provider_auth_notices(screen: &str) -> usize {
    let lines: Vec<&str> = screen.lines().collect();
    responses_from(&lines, 0)
        .filter(|response| auth_notice(&response[..response.len().min(TAIL_LINES)]).is_some())
        .count()
        + usize::from(grok_asks_to_sign_in(&lines))
}

/// A line that the CLI starts with the sign of its agent: an answer or a tool
/// call. What it says about hooks can follow a refusal too.
fn is_agent_output(line: &str) -> bool {
    ["⏺ ", "● ", "• "].iter().any(|sign| {
        line.strip_prefix(sign)
            .is_some_and(|said| !(said.starts_with("Ran ") && said.contains(" hook")))
    })
}

fn auth_notice(response: &[&str]) -> Option<UsageProvider> {
    let text = normalize_tail(&response.join("\n"));
    let haystack = text.to_ascii_lowercase();
    if states_a_limit_was_reached(&haystack) || is_model_fallback(&haystack) {
        return None;
    }
    if text.starts_with("■ Your access token could not be refreshed")
        && (haystack.contains("please log out and sign in again")
            || haystack.contains("please sign in again"))
    {
        Some(UsageProvider::Codex)
    } else if claude_asks_to_sign_in(after_glyph(&text))
        || (text.starts_with("API Error: 401 ")
            && (haystack.contains("oauth access token has expired")
                || haystack.contains("oauth token has expired"))
            && (haystack.contains("re-authenticate to continue")
                || haystack.contains("please run /login")))
    {
        Some(UsageProvider::ClaudeCode)
    } else {
        None
    }
}

/// The words of Claude Code 2.1.358 when its login no longer works.
fn claude_asks_to_sign_in(text: &str) -> bool {
    text.starts_with("Please run /login · API Error: 401 ")
        || [
            "Login expired",
            "OAuth token revoked",
            "Login reached its time limit",
            "Not logged in",
        ]
        .iter()
        .any(|cause| {
            text.strip_prefix(cause)
                .is_some_and(|rest| rest.starts_with(" · Please run /login"))
        })
}

/// The words of Grok Build when its maker refuses the sign-in. Grok draws its
/// own screen, so they can stand behind a frame or a sign, and wrap.
fn grok_asks_to_sign_in(lines: &[&str]) -> bool {
    const ASKS: &str = "Authentication required: your session has expired or your credentials \
                        were rejected. Run /login to re-authenticate";
    let words = |line: &str| {
        let framed = |c: char| c.is_whitespace() || (!c.is_ascii() && !c.is_alphanumeric());
        line.trim_matches(framed).to_owned()
    };
    let last = lines.iter().rposition(|line| !words(line).is_empty());
    let start = last.unwrap_or(0).saturating_sub(TAIL_LINES - 1);
    let mut fenced = false;
    lines.iter().enumerate().any(|(index, line)| {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
        }
        let begins = words(line).starts_with("Authentication required:");
        !fenced && index >= start && begins && {
            let end = lines.len().min(index + ASKS.len());
            let said: Vec<String> = lines[index..end].iter().map(|line| words(line)).collect();
            normalize_tail(&said.join("\n")).starts_with(ASKS)
        }
    })
}

/// Shared tail boundary and quotation protection for provider-native notices.
fn native_screen_responses<'a>(lines: &'a [&'a str]) -> impl Iterator<Item = &'a [&'a str]> {
    let start = lines
        .iter()
        .rposition(|line| !line.trim().is_empty())
        .unwrap_or(0)
        .saturating_sub(TAIL_LINES - 1);
    responses_from(lines, start)
}

fn responses_from<'a>(lines: &'a [&'a str], start: usize) -> impl Iterator<Item = &'a [&'a str]> {
    let mut fenced = false;
    lines.iter().enumerate().filter_map(move |(index, line)| {
        let trimmed = line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            fenced = !fenced;
            return None;
        }
        if fenced || index < start || *line != line.trim_start() {
            return None;
        }
        // Corroboration must belong to this response, never a later code quote.
        let end = lines[index..]
            .iter()
            .position(|line| {
                let trimmed = line.trim();
                trimmed.starts_with("```") || trimmed.starts_with("~~~")
            })
            .map_or(lines.len(), |offset| index + offset);
        Some(&lines[index..end])
    })
}

/// The account-limit half of a notice, across every wording both providers are
/// known to use: Codex's "hit your usage limit", Claude's "hit your weekly
/// limit", and the "`<window>` limit reached" family.
fn states_a_limit_was_reached(haystack: &str) -> bool {
    const HIT: [&str; 4] = [
        "hit your usage limit",
        "hit your weekly limit",
        "hit your 5-hour limit",
        "hit your session limit",
    ];
    const REACHED: [&str; 4] = [
        "usage limit reached",
        "weekly limit reached",
        "-hour limit reached",
        "rate limit reached",
    ];
    HIT.iter()
        .chain(REACHED.iter())
        .any(|phrase| haystack.contains(phrase))
}

/// A model fallback says the opposite of a block: the agent keeps working on a
/// smaller model. Treating "Opus limit reached, now using Sonnet" as a quota
/// hold would release a launch that is still making progress.
fn is_model_fallback(haystack: &str) -> bool {
    haystack.contains("now using")
        || haystack.contains("falling back to")
        || haystack.contains("switching to")
}

/// The second half a real block always carries: when access returns, or where
/// to buy more. Requiring it keeps a bare mention of the words from matching.
fn states_a_consequence(haystack: &str) -> bool {
    haystack.contains("reset")
        || haystack.contains("try again at")
        || haystack.contains("usage-credits")
        || haystack.contains("purchase more credits")
        || haystack.contains("upgrade to")
}

/// Join the trailing non-empty lines into one whitespace-collapsed string so a
/// soft-wrapped notice reads the same at any terminal width.
fn normalize_tail(screen: &str) -> String {
    let lines: Vec<&str> = screen
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let start = lines.len().saturating_sub(TAIL_LINES);
    let joined = lines[start..].join(" ");
    let mut out = String::with_capacity(joined.len());
    let mut pending_space = false;
    for character in joined.chars() {
        let character = match character {
            '\u{2019}' => '\'',
            other => other,
        };
        if character.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(character);
    }
    out
}

/// Pull the first reset instant the notice states, in the caller's zone.
fn parse_reset(tail: &str, haystack: &str, now: OffsetDateTime) -> Option<UtcTimestamp> {
    const ANCHORS: [&str; 6] = [
        "try again at ",
        "will reset at ",
        "resets at ",
        "reset at ",
        "resets ",
        // The limit menu of Claude Code 2.1.358.
        "continue automatically at ",
    ];
    let local_now = PrimitiveDateTime::new(now.date(), now.time());
    for anchor in ANCHORS {
        let Some(index) = haystack.find(anchor) else {
            continue;
        };
        let rest = &tail[index + anchor.len()..];
        if let Some(naive) = parse_reset_clause(rest, local_now) {
            // The provider printed a wall clock using the observed offset.
            // Applying the zone's rules at the future reset could shift it.
            return UtcTimestamp::from_timestamp(
                naive.assume_offset(now.offset()).unix_timestamp(),
                0,
            );
        }
    }
    None
}

/// The three shapes observed in the wild, most specific first:
/// `Aug 22nd, 2026 12:46 PM` (Codex), `Aug 20 at 6am` (Claude weekly), and a
/// bare `3pm` (Claude rolling window).
fn parse_reset_clause(rest: &str, local_now: PrimitiveDateTime) -> Option<PrimitiveDateTime> {
    parse_dated(rest, local_now).or_else(|| parse_time_of_day(rest, local_now))
}

/// A month/day reset, with the year either printed or inferred.
///
/// A year-less date is the occurrence closest to now. A limit lasts days, not
/// months: "Jan 2" read in December is ahead, and "Dec 31" read in January has
/// passed. Taking the next occurrence would hold the provider for a year.
fn parse_dated(rest: &str, local_now: PrimitiveDateTime) -> Option<PrimitiveDateTime> {
    let cleaned = strip_ordinal_suffixes(rest);
    let mut tokens = cleaned.split_whitespace().peekable();
    let month = month_from_name(tokens.next()?)?;
    let day: u8 = tokens.next()?.trim_end_matches(',').parse().ok()?;
    let printed_year: Option<i32> = tokens
        .peek()
        .and_then(|token| token.trim_end_matches(',').parse().ok())
        .filter(|year: &i32| (1970..=9999).contains(year));
    if printed_year.is_some() {
        tokens.next();
    }
    // "Aug 20 at 6am" — the separator carries no information.
    if tokens
        .peek()
        .is_some_and(|token| token.eq_ignore_ascii_case("at"))
    {
        tokens.next();
    }
    let clock = tokens.next()?;
    let meridiem = tokens.next().unwrap_or("");
    let (hour, minute) = parse_clock(clock, meridiem)?;
    if let Some(year) = printed_year {
        return Date::from_calendar_date(year, month, day)
            .ok()?
            .with_hms(hour, minute, 0)
            .ok();
    }
    [-1, 0, 1]
        .into_iter()
        .filter_map(|offset| {
            Date::from_calendar_date(local_now.year() + offset, month, day)
                .and_then(|date| date.with_hms(hour, minute, 0))
                .ok()
        })
        .min_by_key(|candidate| (*candidate - local_now).abs())
}

/// `3pm`, `3:30 pm`, `15:00` — a bare wall-clock time is later today, or
/// early tomorrow for a rolling window that crosses midnight. One that would
/// be more than half a day into tomorrow has passed today instead.
fn parse_time_of_day(rest: &str, local_now: PrimitiveDateTime) -> Option<PrimitiveDateTime> {
    let cleaned = rest.trim_start();
    let mut tokens = cleaned.split_whitespace();
    let clock = tokens.next()?;
    let meridiem = tokens.next().unwrap_or("");
    let (hour, minute) = parse_clock(clock, meridiem)?;
    let today = local_now.date().with_hms(hour, minute, 0).ok()?;
    if today > local_now {
        return Some(today);
    }
    let tomorrow = local_now
        .date()
        .next_day()?
        .with_hms(hour, minute, 0)
        .ok()?;
    if tomorrow - local_now <= time::Duration::hours(12) {
        return Some(tomorrow);
    }
    Some(today)
}

/// Split `3pm` / `3:30` / `15:00` / `12:46` (+ a detached `PM`) into 24h parts.
fn parse_clock(clock: &str, detached_meridiem: &str) -> Option<(u8, u8)> {
    let lowered = clock.trim_end_matches(['.', ',']).to_ascii_lowercase();
    let (digits, attached_meridiem) = match lowered.strip_suffix("am") {
        Some(head) => (head, "am"),
        None => match lowered.strip_suffix("pm") {
            Some(head) => (head, "pm"),
            None => (lowered.as_str(), ""),
        },
    };
    let meridiem = if attached_meridiem.is_empty() {
        let detached = detached_meridiem
            .trim_end_matches(['.', ','])
            .to_ascii_lowercase();
        match detached.as_str() {
            "am" | "pm" => detached,
            _ => String::new(),
        }
    } else {
        attached_meridiem.to_string()
    };
    let digits = digits.trim_end_matches(':');
    let (hour_text, minute_text) = match digits.split_once(':') {
        Some((hour, minute)) => (hour, minute),
        None => (digits, "0"),
    };
    let mut hour: u8 = hour_text.parse().ok()?;
    let minute: u8 = minute_text.parse().ok()?;
    if minute > 59 {
        return None;
    }
    match meridiem.as_str() {
        "am" if hour == 12 => hour = 0,
        "am" | "" => {}
        "pm" if hour < 12 => hour += 12,
        "pm" => {}
        _ => return None,
    }
    (hour <= 23).then_some((hour, minute))
}

fn strip_ordinal_suffixes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let characters: Vec<char> = text.chars().collect();
    let mut index = 0;
    while index < characters.len() {
        let current = characters[index];
        let suffix_starts_here = index + 1 < characters.len()
            && index > 0
            && characters[index - 1].is_ascii_digit()
            && matches!(
                [
                    current.to_ascii_lowercase(),
                    characters[index + 1].to_ascii_lowercase()
                ],
                ['s', 't'] | ['n', 'd'] | ['r', 'd'] | ['t', 'h']
            )
            && characters
                .get(index + 2)
                .is_none_or(|next| !next.is_ascii_alphanumeric());
        if suffix_starts_here {
            index += 2;
            continue;
        }
        out.push(current);
        index += 1;
    }
    out
}

fn month_from_name(token: &str) -> Option<Month> {
    let lowered = token.trim_end_matches(['.', ',']).to_ascii_lowercase();
    const MONTHS: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    MONTHS
        .iter()
        .position(|month| lowered.starts_with(month))
        .and_then(|index| Month::try_from(index as u8 + 1).ok())
}

/// The provider notice rendered for a window detail / Monitor diagnostic.
/// `provider` is the label the caller resolved (from the pane's agent id, or
/// the notice's own hint). Passing `None` keeps the sentence honest rather than
/// naming a provider nobody established.
pub fn describe_provider_limit_notice(
    notice: &ProviderLimitNotice,
    provider: Option<&str>,
) -> String {
    let subject = match provider {
        Some(provider) => format!("{provider} usage limit reached"),
        None => "Provider usage limit reached".to_string(),
    };
    match notice.resets_at {
        Some(resets_at) => format!(
            "{subject} — resumes after {}",
            resets_at.to_rfc3339_seconds()
        ),
        None => format!("{subject} — reset time unknown"),
    }
}

#[cfg(test)]
mod tests {
    use time::macros::datetime;

    use super::*;

    fn notice_at(screen: &str, now: OffsetDateTime) -> Option<ProviderLimitNotice> {
        detect_provider_limit_screen_match_with_clock(screen, || now).map(|matched| matched.notice)
    }

    #[test]
    fn a_clock_is_resolved_only_for_a_native_notice() {
        let calls = std::cell::Cell::new(0);
        let clock = || {
            calls.set(calls.get() + 1);
            datetime!(2026-08-16 11:26:00 +09:00)
        };
        assert_eq!(
            detect_provider_limit_screen_match_with_clock("ordinary output", clock),
            None
        );
        assert_eq!(
            calls.get(),
            0,
            "ordinary output must not resolve the local clock"
        );

        let notice = detect_provider_limit_screen_match_with_clock(
            "Claude usage limit reached. Your limit will reset at 3pm.",
            clock,
        )
        .expect("native notice")
        .notice;
        assert_eq!(calls.get(), 1);
        assert_eq!(
            notice.resets_at,
            Some("2026-08-16T06:00:00Z".parse().unwrap())
        );
    }

    #[test]
    fn quota_auth_and_model_fallback_notices_have_distinct_classifications() {
        let now = datetime!(2026-10-22 11:26:00 +09:00);
        for (screen, quota, auth) in [
            (
                "Claude usage limit reached. Your limit will reset at 3pm.",
                Some(UsageProvider::ClaudeCode),
                None,
            ),
            (
                "API Error: 401 OAuth access token has expired. Re-authenticate to continue.",
                None,
                Some(UsageProvider::ClaudeCode),
            ),
            ("Opus limit reached, now using Sonnet", None, None),
            ("Opus limit reached, falling back to Sonnet", None, None),
        ] {
            assert_eq!(
                notice_at(screen, now).and_then(|notice| notice.provider),
                quota,
                "quota classification for {screen}"
            );
            assert_eq!(
                detect_provider_auth_notice(screen),
                auth,
                "auth classification for {screen}"
            );
        }
    }

    #[test]
    fn native_reauthentication_notices_identify_the_provider_after_soft_wrapping() {
        // Codex's REFRESH_TOKEN_EXPIRED_MESSAGE in login/src/auth/manager.rs;
        // Claude's observed 401 wording is also in usage/api_error.rs.
        for (screen, provider) in [
            (
                "■ Your access token could not be refreshed because your refresh token has expired.\n  Please log out and sign in again.",
                UsageProvider::Codex,
            ),
            (
                "API Error: 401 OAuth access token has expired.\nRe-authenticate to continue.",
                UsageProvider::ClaudeCode,
            ),
        ] {
            assert_eq!(detect_provider_auth_notice(screen), Some(provider), "{screen}");
        }
    }

    #[test]
    fn grok_build_asks_to_sign_in_behind_its_own_frame() {
        let asks = "Authentication required: your session has expired or your credentials were rejected. Run /login to re-authenticate, then resend your message.";
        let wrapped = "  ┃ Authentication required: your session has expired or your      ┃\n  ┃ credentials were rejected. Run /login to re-authenticate, then ┃\n  ┃ resend your message.                                           ┃\n\n  ❯ ";
        for screen in [asks, &format!("  ✗ {asks}"), wrapped] {
            assert_eq!(
                detect_provider_auth_notice(screen),
                Some(UsageProvider::GrokBuild),
                "{screen}"
            );
        }
        for screen in [
            format!("```\n{asks}\n```"),
            format!("The log says: {asks}"),
            format!("> {asks}"),
            format!("{asks}\n{}", "ordinary output\n".repeat(TAIL_LINES)),
            // Grok goes on by itself after a slow renewal.
            "Your session is still signed in and will recover automatically — retry in a few seconds; no need to run /login.".into(),
        ] {
            assert_eq!(detect_provider_auth_notice(&screen), None, "{screen}");
        }
    }

    #[test]
    fn quoted_stale_or_unrecognized_auth_text_does_not_create_a_notice() {
        let native = "API Error: 401 OAuth access token has expired. Re-authenticate to continue.";
        for screen in [
            format!("```text\n{native}\n```"),
            format!("    {native}"),
            format!("⏺ {native}"),
            format!("> {native}"),
            format!("- {native}"),
            format!("The earlier pane displayed {native}"),
            format!("{native}\n{}", "ordinary output\n".repeat(TAIL_LINES)),
            "API Error: 401 Unauthorized".to_string(),
            "API Error: 529 Overloaded. Please try again later.".to_string(),
            "All tests passed.\n› ".to_string(),
        ] {
            assert_eq!(detect_provider_auth_notice(&screen), None, "{screen}");
        }
    }

    #[test]
    fn codex_notice_is_detected_with_its_absolute_reset() {
        let screen = "\
Running cargo test -p gwt
■ You've hit your usage limit. Visit https://chatgpt.com/codex/settings/usage
  to purchase more credits or try again at Aug 22nd, 2026 12:46 PM.
";
        let notice =
            notice_at(screen, datetime!(2026-08-16 11:26:00 +09:00)).expect("codex notice");

        assert_eq!(notice.provider, Some(UsageProvider::Codex));
        assert_eq!(
            notice.resets_at.map(UtcTimestamp::to_rfc3339_seconds),
            Some("2026-08-22T03:46:00Z".to_string()),
            "12:46 PM in the caller's +09:00 zone is 03:46Z"
        );
    }

    #[test]
    fn claude_notice_resolves_a_bare_time_to_its_next_occurrence() {
        let screen = "Claude usage limit reached. Your limit will reset at 3pm (Asia/Tokyo).";

        let notice =
            notice_at(screen, datetime!(2026-08-16 11:26:00 +09:00)).expect("claude notice");

        assert_eq!(notice.provider, Some(UsageProvider::ClaudeCode));
        assert_eq!(
            notice.resets_at.map(UtcTimestamp::to_rfc3339_seconds),
            Some("2026-08-16T06:00:00Z".to_string()),
        );
    }

    #[test]
    fn a_bare_time_after_midnight_rolls_to_tomorrow() {
        let screen = "Claude usage limit reached. Your limit will reset at 3am.";

        let notice =
            notice_at(screen, datetime!(2026-08-16 23:00:00 +09:00)).expect("claude notice");

        assert_eq!(
            notice.resets_at.map(UtcTimestamp::to_rfc3339_seconds),
            Some("2026-08-16T18:00:00Z".to_string()),
        );
    }

    /// The screen outlives the limit. Reading it later must not start a new
    /// hold until the next day, month or year.
    #[test]
    fn a_notice_whose_reset_has_passed_is_over() {
        for (reset, live, over) in [
            (
                "3pm",
                datetime!(2026-08-16 14:59:59 +09:00),
                datetime!(2026-08-16 15:00:00 +09:00),
            ),
            (
                "3pm",
                datetime!(2026-08-16 01:00:00 +09:00),
                datetime!(2026-08-16 21:00:00 +09:00),
            ),
            (
                "Aug 16 at 6am",
                datetime!(2026-08-10 09:00:00 +09:00),
                datetime!(2026-08-16 09:00:00 +09:00),
            ),
            (
                "Dec 31 at 6am",
                datetime!(2026-12-26 09:00:00 +09:00),
                datetime!(2027-01-02 09:00:00 +09:00),
            ),
            (
                "Aug 16, 2026 6:00 AM",
                datetime!(2026-08-10 09:00:00 +09:00),
                datetime!(2026-08-16 09:00:00 +09:00),
            ),
        ] {
            let screen = format!(
                "You've hit your weekly limit · resets {reset}\n/usage-credits to continue."
            );
            assert!(notice_at(&screen, live).is_some(), "{reset} at {live}");
            let renewed = format!("{screen}\n\n{}", screen.replace(reset, "Feb 3, 2027 6am"));
            assert!(
                notice_at(&renewed, over).is_some_and(|notice| notice.resets_at.is_some()),
                "a newer notice below {reset}"
            );
            assert_eq!(notice_at(&screen, over), None, "{reset} at {over}");
        }
    }

    #[test]
    fn the_notice_must_be_at_the_end_of_the_screen() {
        let quoted = format!(
            "{}\n{}",
            "■ You've hit your usage limit. Visit https://chatgpt.com/codex/settings/usage \
             to purchase more credits or try again at Aug 22nd, 2026 12:46 PM.",
            (0..12)
                .map(|index| format!("line {index} of ordinary work output"))
                .collect::<Vec<_>>()
                .join("\n")
        );

        assert_eq!(
            notice_at(&quoted, datetime!(2026-08-16 11:26:00 +09:00)),
            None,
            "a mention scrolled above the tail is transcript content, not a live block"
        );
    }

    /// The exact Claude wording observed on 2026-08-17 (Issue #3616 comment).
    ///
    /// Nothing in it matches the Codex phrasing this module was first written
    /// against: it says "hit your weekly limit", not "usage limit", and its
    /// reset is a month/day with no year and a bare hour.
    #[test]
    fn dated_reset_uses_the_observed_offset_across_a_dst_change() {
        let screen = "Claude usage limit reached. Your limit will reset at Mar 9 at 12pm.";
        let notice = notice_at(screen, datetime!(2026-03-07 15:00 -05:00)).unwrap();
        assert_eq!(
            notice
                .resets_at
                .map(UtcTimestamp::to_rfc3339_seconds)
                .as_deref(),
            Some("2026-03-09T17:00:00Z")
        );
    }

    #[test]
    fn claude_weekly_limit_notice_is_detected_with_its_dated_reset() {
        let screen = "\
> read the file
You've hit your weekly limit · resets Aug 20 at 6am (Asia/Tokyo)
/usage-credits to finish what you're working on.";

        let notice =
            notice_at(screen, datetime!(2026-08-17 09:20:00 +09:00)).expect("claude weekly notice");

        assert_eq!(notice.provider, Some(UsageProvider::ClaudeCode));
        assert_eq!(
            notice.resets_at.map(UtcTimestamp::to_rfc3339_seconds),
            Some("2026-08-19T21:00:00Z".to_string()),
            "6am on Aug 20 in the caller's +09:00 zone is 21:00Z the day before"
        );
    }

    /// A year-less date resolves to the closest occurrence, so a January reset
    /// read in December is days ahead, not eleven months in the past.
    #[test]
    fn a_year_less_date_rolls_into_the_next_year_when_it_has_already_passed() {
        let screen =
            "You've hit your weekly limit · resets Jan 2 at 6am\n/usage-credits to continue.";

        let notice =
            notice_at(screen, datetime!(2026-12-30 09:00:00 +09:00)).expect("claude weekly notice");

        assert_eq!(
            notice.resets_at.map(UtcTimestamp::to_rfc3339_seconds),
            Some("2027-01-01T21:00:00Z".to_string()),
        );
    }

    /// A model fallback is not a block: the agent keeps working on a smaller
    /// model. Treating it as a quota hold would release a healthy launch.
    #[test]
    fn a_model_fallback_notice_is_not_a_block() {
        for screen in [
            "Claude Opus 4 limit reached, now using Sonnet 4",
            "Opus limit reached · now using Sonnet for the rest of this session",
        ] {
            assert_eq!(
                notice_at(screen, datetime!(2026-08-17 09:20:00 +09:00)),
                None,
                "false positive for: {screen}"
            );
        }
    }

    #[test]
    fn an_unrelated_mention_of_limits_is_not_a_notice() {
        for screen in [
            "The GitHub API rate limit was exceeded; retrying.",
            "We should document what happens when you hit your usage limit.",
            "Agent exited without completing the work",
        ] {
            assert_eq!(
                notice_at(screen, datetime!(2026-08-16 11:26:00 +09:00)),
                None,
                "false positive for: {screen}"
            );
        }
    }

    /// Issue #5037: terminal persistence and full telemetry do not turn quoted
    /// agent/tool output into the provider's own refusal.
    #[test]
    fn quoted_provider_refusals_are_not_notices() {
        for screen in [
            r#"{"body":"旧 Claude PM pane: You've hit your weekly limit · resets Oct 8, 6am"}"#,
            "• The Board quoted \"You've hit your weekly limit · resets Oct 8, 6am\".",
            "```text\n■ You've hit your usage limit. Visit https://chatgpt.com/codex/settings/usage\n  to purchase more credits or try again at Oct 8, 2026 6am.\n```",
            "⏺ Read(log.txt)\n  ⎿ You've hit your weekly limit · resets Oct 8, 6am\n    /usage-credits to finish what you're working on.\n❯",
            "What do you want to do?\n```text\n❯ 1. Wait for limit to reset\n```",
            "You've hit your weekly limit · resets Oct 8, 6am\n~~~text\n/usage-credits to finish what you're working on.\n~~~",
        ] {
            assert_eq!(
                notice_at(screen, datetime!(2026-10-05 14:31:32 +09:00)),
                None,
                "quoted output is not a native refusal: {screen}"
            );
        }
    }

    /// Read from the screen of Claude Code 2.1.358 itself, against a server of
    /// our own that refused it.
    #[test]
    fn claude_says_its_limit_below_the_input_box() {
        let now = datetime!(2026-12-26 13:30:00 UTC);
        let rule = "─".repeat(60);
        let screen = |notice: &str, footer: &str| {
            format!("❯ say hi\n  ⎿  {notice}\n\n∷ Usage limit reached · set to continue automatically at 2:30pm\n\n{rule}\n❯ \n{rule}\n{footer}  ⏵⏵ auto mode on (shift+tab to cycle)\n\n\n")
        };
        let notice = "You've hit your 5-hour limit · resets 2:30pm (UTC)";
        let footer = "  ⚠ Usage limit reached · limit resets 2:30pm\n    Continuing automatically at 2:30pm · esc to cancel\n";
        let found = notice_at(&screen(notice, footer), now).expect("the CLI's own footer");
        assert_eq!(found.provider, Some(UsageProvider::ClaudeCode));
        assert_eq!(
            found.resets_at,
            Some("2026-12-26T14:30:00Z".parse().unwrap())
        );

        // The same words above the box can be the output of a tool.
        assert_eq!(notice_at(&screen(notice, ""), now), None);
        assert_eq!(
            notice_at(&format!("{footer}{}", screen("hi", "")), now),
            None
        );
        // The footer of a limit that has ended.
        let later = datetime!(2026-12-26 14:31:00 UTC);
        assert_eq!(notice_at(&screen(notice, footer), later), None);
    }

    #[test]
    fn claude_says_that_its_login_has_ended() {
        for words in [
            "∷ Please run /login · API Error: 401 OAuth token has expired. Please obtain a new token or refresh your existing\n  token.",
            "⏺ Login expired · Please run /login",
            "OAuth token revoked · Please run /login",
        ] {
            let rule = "─".repeat(60);
            let screen = format!("❯ again\n\n{words}\n\n{rule}\n❯ Once fixed, send a message\n{rule}\n  ⏵⏵ auto mode on\n\n");
            assert_eq!(
                detect_provider_auth_notice(&screen),
                Some(UsageProvider::ClaudeCode),
                "{words}"
            );
        }
        for words in [
            "⏺ The log says \"Login expired · Please run /login\".",
            "⏺ Bash(cat log)\n  ⎿ Login expired · Please run /login",
            "Login expired, so I signed in again.",
        ] {
            assert_eq!(detect_provider_auth_notice(words), None, "{words}");
        }
    }

    /// Codex goes on with a turn it began before the limit, and an agent goes on
    /// after its account was changed. The old refusal stays on the screen.
    #[test]
    fn a_limit_notice_is_over_once_the_agent_goes_on_below_it() {
        let notice = "■ You've hit your usage limit. Upgrade to Pro or try again at 3:45 PM.";
        let now = datetime!(2026-12-27 09:00:00 +09:00);
        for (below, stands) in [
            ("", true),
            ("\n\n› go on", true),
            ("\n\n› go on\n\n• Working (3s • esc to interrupt)", false),
            (
                "\n\n› go on\n\n• Done.\n\n› Ask Codex to do anything",
                false,
            ),
            (&format!("\n› go on\n• Reading.\n{notice}"), true),
        ] {
            let screen = format!("{notice}{below}");
            assert_eq!(notice_at(&screen, now).is_some(), stands, "{screen}");
        }
        assert!(shows_work("• Working (3s • esc to interrupt)\n\n› \n"));
        assert!(!shows_work(&format!(
            "esc to interrupt\n{}",
            "line\n".repeat(TAIL_LINES)
        )));
    }

    #[test]
    fn a_refusal_names_its_limit() {
        let now = datetime!(2026-12-27 09:00:00 +09:00);
        let limit = |screen: &str| {
            detect_provider_limit_screen_match_with_clock(screen, || now).map(|it| it.limit)
        };
        let credits = "/usage-credits to finish what you are working on.";
        for (name, is) in [
            ("weekly", Some("weekly")),
            ("session", Some("session")),
            ("Fable weekly", Some("fable weekly")),
            ("holiday", Some("holiday")),
            ("usage", None),
        ] {
            assert_eq!(
                limit(&format!("You've hit your {name} limit\n{credits}")),
                Some(is.map(str::to_owned)),
                "{name}"
            );
        }
        let codex = "■ You've hit your usage limit. Upgrade to Pro or try again at 3:45 PM.";
        assert_eq!(limit(codex), Some(None));
        assert_eq!(limit(&format!("You've hit your stride\n{credits}")), None);
    }

    #[test]
    fn a_sign_in_notice_is_over_once_the_agent_goes_on_below_it() {
        let notice = "⏺ Please run /login · API Error: 401 OAuth token has expired.";
        let codex = "■ Your access token could not be refreshed. Please log out and sign in again.";
        for (screen, stands) in [
            (format!("{notice}\n\n❯ go on"), 1),
            (format!("{notice}\n⏺ Ran 1 stop hook (ctrl+o to expand)"), 1),
            (format!("⏺ Bash(ls)\n  ⎿ a\n{notice}"), 1),
            (format!("{notice}\n\n❯ go on\n\n⏺ Bash(git status)"), 0),
            (format!("{notice}\n❯ go on\n⏺ Reading it.\n{notice}"), 2),
            (format!("{codex}\n\n› go on"), 1),
            (
                format!("{codex}\n\n› go on\n\n• Working (3s • esc to interrupt)"),
                0,
            ),
        ] {
            assert_eq!(
                detect_provider_auth_notice(&screen).is_some(),
                stands > 0,
                "{screen}"
            );
            assert_eq!(
                count_provider_auth_notices(&screen),
                stands.max(1),
                "{screen}"
            );
        }
        let above = format!("{notice}\n{}", "  more\n".repeat(20));
        assert_eq!(detect_provider_auth_notice(&above), None);
        assert_eq!(count_provider_auth_notices(&above), 1);
    }

    #[test]
    fn claude_native_rate_limit_options_identify_the_waiting_provider() {
        // Wording read from the installed Claude Code 2.1.291 menu.
        let screen =
            "What do you want to do?\n❯ 1. Wait for limit to reset\n  2. Upgrade to Max 20x";
        let notice = notice_at(screen, datetime!(2026-10-05 14:31:32 +09:00))
            .expect("the CLI's rate-limit-options menu is a structural refusal");
        assert_eq!(notice.provider, Some(UsageProvider::ClaudeCode));
        assert_eq!(notice.resets_at, None);
    }

    /// The words of Claude Code 2.1.358 at the real weekly limit of a plan whose
    /// credits are used up too.
    #[test]
    fn the_limit_menu_of_a_newer_claude_is_a_refusal() {
        let refusal = "You've hit your monthly spend limit · raise it at clau.de/usage-credits\nYour weekly limit resets Dec 31 at 6am (Asia/Tokyo)";
        let menu = "What do you want to do?\n\n❯ 1. Stop and wait for limit to reset\n  2. Wait here, then continue automatically at Dec 31 at 6am\n  3. Add funds to continue with usage credits";
        let now = datetime!(2026-12-29 19:32:00 +09:00);
        let shown = notice_at(&format!("{refusal}\n\n{menu}"), now).expect("the menu");
        assert_eq!(shown.provider, Some(UsageProvider::ClaudeCode));
        let reset = Some("2026-12-30T21:00:00Z".parse().unwrap());
        assert_eq!(shown.resets_at, reset);
        // By itself the screen is no refusal while someone moves in the menu.
        let paying = menu.replace("❯ 1", "  1").replace("  3", "❯ 3");
        assert_eq!(notice_at(&paying, now), None);
        let closed = format!("{refusal}\n/usage-credits to finish what you're working on.\n\n❯ ");
        let closed = notice_at(&closed, now).expect("what is left without the menu");
        assert_eq!(closed.resets_at, reset);
    }

    #[test]
    fn native_refusals_remain_recognizable_when_the_pane_soft_wraps() {
        for (screen, provider) in [
            ("■ You've hit your\nusage limit. Visit https://chatgpt.com/codex/settings/usage\nto purchase more credits or try again at Oct 8, 2026 6am.", UsageProvider::Codex),
            ("You've hit your weekly limit · resets Oct 8 at\n6am (Asia/Tokyo)\n/usage-credits to finish what you're working on.", UsageProvider::ClaudeCode),
        ] {
            let notice = notice_at(screen, datetime!(2026-10-05 14:31:32 +09:00))
                .expect("wrapping preserves the native refusal region");
            assert_eq!(notice.provider, Some(provider));
        }
    }

    #[test]
    fn an_unparseable_reset_still_reports_the_block() {
        let screen = "■ You've hit your usage limit. Visit \
                      https://chatgpt.com/codex/settings/usage to purchase more credits.";

        let notice = notice_at(screen, datetime!(2026-08-16 11:26:00 +09:00))
            .expect("codex notice without a reset instant");

        assert_eq!(notice.resets_at, None);
    }

    #[test]
    fn description_names_the_provider_and_the_reset() {
        assert_eq!(
            describe_provider_limit_notice(
                &ProviderLimitNotice {
                    provider: Some(UsageProvider::Codex),
                    resets_at: Some("2026-08-22T03:46:00Z".parse().unwrap()),
                },
                Some("Codex")
            ),
            "Codex usage limit reached — resumes after 2026-08-22T03:46:00Z"
        );
        assert_eq!(
            describe_provider_limit_notice(
                &ProviderLimitNotice {
                    provider: Some(UsageProvider::ClaudeCode),
                    resets_at: None,
                },
                Some("Claude Code")
            ),
            "Claude Code usage limit reached — reset time unknown"
        );
        assert_eq!(
            describe_provider_limit_notice(
                &ProviderLimitNotice {
                    provider: None,
                    resets_at: None,
                },
                None
            ),
            "Provider usage limit reached — reset time unknown",
            "an unattributed notice must not invent an account"
        );
    }
}
