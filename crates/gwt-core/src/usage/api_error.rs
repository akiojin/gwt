//! Recognize the provider API error a CLI prints when it gives up on a turn
//! (Issue #4584).
//!
//! Quota exhaustion already surfaces through [`super::limit_notice`], and a
//! crashed process surfaces through its exit. A transient provider error is
//! neither: the CLI writes one line, abandons the turn, and returns to its
//! prompt with the process and the conversation both intact. Nothing else in
//! the runtime changes, so without reading this line the pane is
//! indistinguishable from one still working.
//!
//! Detection is anchored to a line that *starts* with the renderer's own
//! prefix, within the tail of the screen. A transcript can legitimately
//! discuss the sentence — the panes that produced the report for this Issue
//! were later told about it in prose, and that prose must not read as a
//! second outage.

/// A provider API error that ended a turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderApiError {
    /// The HTTP status the provider reported, when the line carried one. Many
    /// real turn-enders are transport failures with no status at all, so
    /// `None` is ordinary and never means "healthy".
    pub http_status: Option<u16>,
    /// The error text, collapsed to one line and trimmed to a readable length.
    pub summary: String,
    /// Whether the cause is one a retry can clear on its own. `false` marks the
    /// errors that stay broken until a person acts — expired credentials above
    /// all — so a reader can tell "nudge it" from "go fix the account".
    pub transient: bool,
}

/// How many trailing non-empty lines may carry the error.
///
/// Measured against real panes rather than guessed: a healthy Claude screen
/// ends with about five lines of prompt furniture (rule, input box, rule,
/// status bar) and the CLI writes its "done" line under the error too, so the
/// error itself sits six or seven lines up before it has even wrapped. Eight
/// would clear that by nothing at all.
pub(super) const TAIL_LINES: usize = 16;

/// The longest summary worth carrying into a status row.
const SUMMARY_MAX_CHARS: usize = 160;

/// The renderer prefixes every turn-ending provider failure with this.
const PREFIX: &str = "api error";

/// Classify the tail of `screen` as a turn-ending provider API error.
///
/// Returns `None` for a screen that merely mentions one, for a quota notice
/// (that is [`super::detect_provider_limit_notice`]'s call to make, and it
/// carries a reset instant this does not), and for an error that has already
/// scrolled out of the tail.
pub fn detect_provider_api_error(screen: &str) -> Option<ProviderApiError> {
    let lines = readable_lines(screen);
    let start = lines.len().saturating_sub(TAIL_LINES);
    // Last wins: a pane that failed twice is reporting the newer failure.
    let (line, rest) = lines[start..].iter().rev().find_map(|line| {
        split_prefix(line.text)
            .or_else(|| line.native.then(|| split_codex_stop(line.text)).flatten())
            .map(|rest| (line.text, rest))
    })?;

    if is_quoted_mention(line, rest) {
        return None;
    }
    let summary = summarize(rest);
    if summary.is_empty() {
        return None;
    }
    if describes_a_quota_block(&summary.to_ascii_lowercase()) {
        return None;
    }
    let http_status = parse_http_status(&summary);
    Some(ProviderApiError {
        transient: is_transient(http_status, &summary.to_ascii_lowercase()),
        http_status,
        summary,
    })
}

/// A line of the screen that says something.
pub(super) struct ReadableLine<'a> {
    pub raw: &'a str,
    /// Without the signs that the CLI draws before it.
    pub text: &'a str,
    /// It starts at the edge of the screen, outside a code block.
    pub native: bool,
}

pub(super) fn readable_lines(screen: &str) -> Vec<ReadableLine<'_>> {
    screen
        .lines()
        .scan(None::<(char, usize)>, |fence, raw| {
            let line = strip_gutter(raw.trim());
            // A fence allows up to three spaces, never renderer/tool gutters.
            let fence_line = raw.trim_start_matches(' ');
            if let Some(marker @ ('`' | '~')) = fence_line
                .chars()
                .next()
                .filter(|_| raw.len() - fence_line.len() <= 3)
            {
                let count = fence_line.chars().take_while(|ch| *ch == marker).count();
                if count >= 3 {
                    match *fence {
                        None => *fence = Some((marker, count)),
                        Some((opened, minimum))
                            if marker == opened
                                && count >= minimum
                                && fence_line[count..].trim().is_empty() =>
                        {
                            *fence = None;
                        }
                        _ => {}
                    }
                }
            }
            Some(ReadableLine {
                raw,
                text: line,
                native: fence.is_none() && raw.trim_end() == line,
            })
        })
        .filter(|line| !line.text.is_empty())
        .collect()
}

/// Render one line for a reader who will not see the pane, naming the account
/// when the caller knows it.
pub fn describe_provider_api_error(error: &ProviderApiError, provider: Option<&str>) -> String {
    let mut out = String::from(if error.is_codex_interrupted() {
        "Turn stopped"
    } else {
        "Provider API error"
    });
    if let Some(provider) = provider.filter(|provider| !provider.is_empty()) {
        out.push_str(&format!(" ({provider})"));
    }
    if let Some(status) = error.http_status {
        out.push_str(&format!(" HTTP {status}"));
    }
    out.push_str(": ");
    out.push_str(&error.summary);
    out.push_str(if error.transient {
        " — the turn ended and the pane is waiting for input; it resumes when told to continue."
    } else {
        " — the turn ended and the pane cannot resume until a person clears the cause."
    });
    out
}

/// Remove the glyphs a CLI draws in the left gutter so the prefix can be
/// anchored to the start of the message itself.
///
/// Only the renderer's own furniture is stripped. Markdown bullets (`-`,
/// `*`) and the input prompt (`>`) are deliberately left in place: prose
/// listing an error and a message typed or pasted into the prompt both put
/// the sentence at the start of a line, and stripping those markers would
/// turn a description of an outage into a report of one.
fn strip_gutter(line: &str) -> &str {
    line.trim_start_matches(|ch: char| {
        matches!(ch, '⎿' | '│' | '╰' | '╭' | '•' | '·' | '✻' | '⏺') || ch.is_whitespace()
    })
}

/// Split a line on the renderer's prefix, returning what follows it. Both
/// `API Error:` and `API Error (…)` are produced in the wild.
pub(super) fn split_prefix(line: &str) -> Option<&str> {
    let lowered = line.to_ascii_lowercase();
    if !lowered.starts_with(PREFIX) {
        return None;
    }
    let rest = line[PREFIX.len()..].trim_start();
    rest.strip_prefix(':')
        .map(str::trim_start)
        .or_else(|| rest.starts_with('(').then_some(rest))
}

const CODEX_AT_CAPACITY: &str = "Selected model is at capacity";
const CODEX_INTERRUPTED: &str = "Conversation interrupted";

/// Codex says in a line of its own why a turn stopped before its end.
fn split_codex_stop(line: &str) -> Option<&str> {
    let message = line.strip_prefix("■ ")?;
    let whole = |sentence: &str, ends: &[char]| {
        message
            .strip_prefix(sentence)
            .is_some_and(|rest| rest.is_empty() || rest.trim_start().starts_with(ends))
    };
    (whole(CODEX_AT_CAPACITY, &['.', ',']) || whole(CODEX_INTERRUPTED, &['.', '-', '–', '—']))
        .then_some(message)
}

impl ProviderApiError {
    /// The provider had too much to do, whatever this account has left.
    pub fn is_a_crowd(&self) -> bool {
        let summary = self.summary.to_ascii_lowercase();
        self.http_status.is_some()
            || ["rejected (429)", "temporarily limiting", "high load"]
                .iter()
                .any(|words| summary.contains(words))
    }

    /// A retry later is enough.
    pub fn is_codex_at_capacity(&self) -> bool {
        self.transient && self.summary.starts_with(CODEX_AT_CAPACITY)
    }

    /// The turn was cut off and nothing goes on by itself.
    pub fn is_codex_interrupted(&self) -> bool {
        self.summary.starts_with(CODEX_INTERRUPTED)
    }
}

/// A turn whose CLI told gwt that an error ended it, and which error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnFailure {
    pub error: ProviderApiError,
    /// The cause passes by itself, so the agent can be told once to go on.
    pub passes: bool,
    /// What it said, where that is the usage limit of the plan, as its screen
    /// shows it. The words need not stand there any more.
    pub plan_limit: Option<String>,
    /// What the key lacks, where the turn ran on a key of another company.
    pub company_refusal: Option<super::company_refusal::CompanyRefusal>,
    /// Whose words these are for a plan of which nothing is left. They count
    /// only for a turn of that tool.
    pub used_up: Option<super::UsageProvider>,
}

impl TurnFailure {
    /// `cause` is the `error` of Claude Code's `StopFailure`, and `said` what it
    /// shows the person.
    pub fn new(cause: &str, said: Option<&str>) -> Self {
        let said = said.unwrap_or_default();
        let plan_limit = describes_a_quota_block(&said.to_ascii_lowercase());
        let shown = detect_provider_api_error(said);
        let words = summarize(said);
        let summary = match &shown {
            Some(error) => error.summary.clone(),
            None if !words.is_empty() && !plan_limit => words,
            None => match cause {
                "rate_limit" => "The provider refuses requests for now",
                "authentication_failed" => "The provider did not accept the sign-in",
                "oauth_org_not_allowed" => "The organization does not allow this sign-in",
                "account_on_hold" => "The account is on hold",
                "billing_error" => "The provider reported a problem with the payment",
                "invalid_request" => "The provider did not accept the request",
                "model_not_found" => "The model is not available",
                "server_error" => "The provider had an error",
                "max_output_tokens" => "The answer reached its longest length",
                "cloud_credential_error" => "The cloud credentials were not accepted",
                _ => "An error that the tool did not name",
            }
            .to_string(),
        };
        let passes = matches!(cause, "rate_limit" | "server_error" | "max_output_tokens");
        let needs_a_person = matches!(
            cause,
            "authentication_failed"
                | "oauth_org_not_allowed"
                | "account_on_hold"
                | "billing_error"
                | "invalid_request"
                | "model_not_found"
                | "cloud_credential_error"
        );
        let http_status = shown.and_then(|error| error.http_status);
        Self {
            error: ProviderApiError {
                transient: passes
                    || !needs_a_person && is_transient(http_status, &summary.to_ascii_lowercase()),
                http_status,
                summary,
            },
            passes: passes && !plan_limit,
            company_refusal: super::company_refusal::in_report(cause, said),
            used_up: says_used_up(said),
            // On a screen this line tells a refusal from talk about one, and a
            // report does not carry it.
            plan_limit: plan_limit.then(|| format!("{}\n/usage-credits ", said.trim())),
        }
    }
}

/// Whether Grok Build says that its plan or its credits are used up, or
/// Antigravity CLI that the quota of the account is. gwt reads no time in
/// either. What only a busy server also says is left out, such as Grok Build's
/// "You've hit the rate limit for your plan".
fn says_used_up(said: &str) -> Option<super::UsageProvider> {
    let said = said.to_lowercase().replace('\u{2019}', "'");
    let grok = [
        "usage balance exhausted",
        "run out of credits",
        "ran out of credits",
        "out of credits",
        "spending limit",
        "spending-limit",
        "grok build usage limit",
    ];
    if grok.iter().any(|words| said.contains(words)) {
        return Some(super::UsageProvider::GrokBuild);
    }
    let google = ["quota reached", "quota will reset"];
    (google.iter().any(|words| said.contains(words))).then_some(super::UsageProvider::Antigravity)
}

/// Whether this line is prose *about* an error rather than the error itself.
///
/// The give-away is what sits immediately before the prefix: the renderer
/// writes it at the start of its own line, so anything quoting it has to open
/// a quote or a code span first.
pub(super) fn is_quoted_mention(line: &str, rest: &str) -> bool {
    let opened = line
        .len()
        .checked_sub(rest.len())
        .and_then(|cut| line[..cut].chars().next_back());
    matches!(opened, Some('`' | '"' | '\'' | '「' | '“' | '‘'))
}

/// Collapse the message to one readable line.
fn summarize(rest: &str) -> String {
    let mut out = String::with_capacity(rest.len().min(SUMMARY_MAX_CHARS));
    let mut pending_space = false;
    for ch in rest.chars() {
        if ch.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(ch);
    }
    while out.chars().count() > SUMMARY_MAX_CHARS {
        out.pop();
    }
    out.trim_end_matches(['.', ',', '—', '-', ' '])
        .trim()
        .to_string()
}

/// A three-digit HTTP status, taken only from the head of the message where
/// the renderer puts it. Scanning the whole line would pick digits out of the
/// prose that follows.
fn parse_http_status(summary: &str) -> Option<u16> {
    let token = summary.split_whitespace().next()?;
    let digits: String = token.chars().take_while(char::is_ascii_digit).collect();
    if digits.len() != 3 {
        return None;
    }
    digits
        .parse()
        .ok()
        .filter(|status| (400..=599).contains(status))
}

/// Quota exhaustion is a different diagnosis with a different remedy and its
/// own detector, so it is declined here even when it arrives wearing a status.
fn describes_a_quota_block(summary: &str) -> bool {
    // "Server is temporarily limiting requests (not your usage limit)".
    let summary = summary.replace("not your usage limit", "");
    // "You've hit your session limit", "… Opus limit", "… individual spend limit".
    summary.starts_with("you've hit your ")
        || summary.contains("usage limit")
        || summary.contains("weekly limit")
        || summary.contains("spend limit")
        || summary.contains("limit reached")
        || summary.contains("resets at")
        || summary.contains("purchase more credits")
}

/// Whether waiting is enough. Authentication and authorization failures are
/// the ones that never clear on their own.
fn is_transient(http_status: Option<u16>, summary: &str) -> bool {
    if matches!(http_status, Some(401 | 403)) {
        return false;
    }
    !(summary.contains("re-authenticate")
        || summary.contains("reauthenticate")
        || summary.contains("access token has expired")
        || summary.contains("invalid api key")
        || summary.contains("authentication"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The words are those of Grok Build's own source.
    #[test]
    fn grok_build_tells_a_used_up_plan_from_a_short_pause() {
        let used_up = |said: &str| {
            let used_up = TurnFailure::new("unknown", Some(said)).used_up;
            used_up == Some(crate::usage::UsageProvider::GrokBuild)
        };
        for said in [
            "Turn failed: Request failed (402): Grok Build usage balance exhausted",
            "Turn failed: status 403: run out of credits",
            "You\u{2019}ve reached your free Grok Build usage limit for now. Get SuperGrok for much higher limits, or try again later",
        ] {
            assert!(used_up(said), "{said}");
        }
        for said in [
            "You\u{2019}ve hit the rate limit for your plan. Upgrade your account or try again later.",
            "Turn failed: API error (status 500 Internal Server Error)",
            "",
        ] {
            assert!(!used_up(said), "{said}");
        }
    }

    #[test]
    fn antigravity_tells_a_used_up_quota_from_a_busy_server() {
        let used_up = |said: &str| TurnFailure::new("rate_limit", Some(said)).used_up;
        let google = Some(crate::usage::UsageProvider::Antigravity);
        assert_eq!(used_up("Individual quota reached. Resets in 6h."), google);
        assert_eq!(used_up("RESOURCE_EXHAUSTED (code 429): no capacity"), None);
    }

    /// skill-system-and-hooks FR-237.
    #[test]
    fn the_cause_a_cli_names_says_whether_the_turn_can_go_on() {
        let overloaded = TurnFailure::new(
            "server_error",
            Some("API Error: 529 Overloaded. This is a server-side issue."),
        );
        assert!(overloaded.passes && overloaded.error.transient);
        assert_eq!(overloaded.error.http_status, Some(529));
        assert!(overloaded.error.summary.contains("Overloaded"));

        for cause in ["rate_limit", "max_output_tokens"] {
            assert!(TurnFailure::new(cause, None).passes, "{cause}");
        }
        // Both are for a moment, says the maker's list of errors.
        for said in [
            "API Error: Server is temporarily limiting requests (not your usage limit) · Rate limited",
            "API Error: Request rejected (429) · this may be a temporary capacity issue",
        ] {
            let crowd = TurnFailure::new("rate_limit", Some(said));
            assert!(crowd.passes && crowd.error.is_a_crowd(), "{said}");
            assert_eq!(crowd.plan_limit, None);
        }
        for cause in [
            "authentication_failed",
            "oauth_org_not_allowed",
            "account_on_hold",
            "billing_error",
            "invalid_request",
            "model_not_found",
            "cloud_credential_error",
        ] {
            let failure = TurnFailure::new(cause, Some("API Error: 500 try again later"));
            assert!(!failure.passes && !failure.error.transient, "{cause}");
        }
        // Nobody knows whether it passes, so nothing is sent.
        for cause in ["unknown", "of_a_later_version"] {
            let failure = TurnFailure::new(cause, Some("API Error: Connection error."));
            assert!(!failure.passes && failure.error.transient, "{cause}");
        }
        // The limit of a plan comes as the same cause as a crowd.
        for (words, name) in [
            ("You've hit your weekly limit", "weekly"),
            (
                "You've hit your monthly spend limit · raise it at clau.de/usage-credits",
                "monthly",
            ),
            ("You've hit your session limit", "session"),
            ("You've hit your Opus limit", "Opus"),
        ] {
            let limit = TurnFailure::new("rate_limit", Some(words));
            assert!(!limit.passes);
            let refusal = limit.plan_limit.expect("the words of the limit");
            let now = crate::timestamp::UtcTimestamp::now();
            let notice = crate::usage::detect_provider_limit_notice(&refusal, now).expect(words);
            assert_eq!(
                notice.provider,
                Some(crate::usage::UsageProvider::ClaudeCode)
            );
            assert!(crate::usage::detect_provider_limit_notice(words, now).is_none());
            assert!(!limit.error.summary.contains(name));
        }
        assert_eq!(overloaded.plan_limit, None);
    }

    /// pm-agent FR-3431-R7.
    #[test]
    fn an_interrupted_codex_turn_is_a_stop_and_talk_about_it_is_not() {
        for native in [
            "■ Conversation interrupted - use /feedback if something went wrong",
            "■ Conversation interrupted - tell the model what to do differently.",
            "■ Conversation interrupted",
        ] {
            let stopped = detect_provider_api_error(&pane(native)).expect(native);
            assert!(stopped.is_codex_interrupted() && !stopped.is_codex_at_capacity());
            let told = describe_provider_api_error(&stopped, Some("codex"));
            assert!(told.starts_with("Turn stopped (codex): Conversation interrupted"));
            assert!(told.contains("resumes when told to continue"));
        }
        for prose in [
            "Conversation interrupted - use /feedback if something went wrong",
            "⏺ ■ Conversation interrupted - use /feedback",
            "■ Conversation interrupted twice today, says the log",
        ] {
            assert_eq!(detect_provider_api_error(&pane(prose)), None, "{prose}");
        }
    }

    #[test]
    fn codex_capacity_turn_end_is_native_not_quoted_prose() {
        let native = "■ Selected model is at capacity. Please try again later.";
        let detected = detect_provider_api_error(&pane(native)).expect("native capacity error");
        assert_eq!(detected.http_status, None);
        assert!(detected.transient);
        assert_eq!(
            detected.summary,
            native.trim_start_matches("■ ").trim_end_matches('.')
        );
        for quoted in [
            format!("    {native}"),
            format!("│ {native}"),
            format!("⏺ {native}"),
            format!("- {native}"),
            format!("> {native}"),
            format!("`{native}`"),
            format!("The pane displayed {native}"),
            format!("~~~text\n```\n{native}\n```\n~~~"),
            format!("````text\n```\n{native}\n```\n````"),
            format!("```text\n    ```\n{native}\n```"),
            format!("```text\n│ ```\n{native}\n```"),
            format!(
                "```text\n{}\n{native}\n```",
                "quoted output\n".repeat(TAIL_LINES)
            ),
        ] {
            assert_eq!(detect_provider_api_error(&quoted), None, "{quoted}");
        }
    }

    /// The renderer draws the error, then its own prompt furniture underneath.
    fn pane(error: &str) -> String {
        format!(
            "⏺ Running the verification matrix now.\n\n{error}\n\n\
             ╭──────────────────────────────────────╮\n\
             │ >                                    │\n\
             ╰──────────────────────────────────────╯\n\
             ? for shortcuts\n"
        )
    }

    /// Issue #4584: every wording observed ending a real turn on this machine.
    /// The HTTP family the Issue names is only part of it — the transport
    /// failures end the turn identically and carry no status at all.
    #[test]
    fn detects_every_turn_ending_error_in_the_observed_corpus() {
        let cases: [(&str, Option<u16>, bool); 8] = [
            (
                "API Error: 529 Overloaded. This is a server-side issue, usually temporary — try again in a moment.",
                Some(529),
                true,
            ),
            (
                "API Error: 429 Too Many Requests",
                Some(429),
                true,
            ),
            (
                "API Error: 500 Internal server error",
                Some(500),
                true,
            ),
            (
                "API Error: 503 Service Unavailable",
                Some(503),
                true,
            ),
            (
                "API Error: 401 OAuth access token has expired. Re-authenticate to continue.",
                Some(401),
                false,
            ),
            (
                "API Error: Can't reach the API server — check your internet or DNS (ENOTFOUND)",
                None,
                true,
            ),
            (
                "API Error: Connection dropped (ECONNRESET)",
                None,
                true,
            ),
            (
                "API Error: Your computer went to sleep mid-response. The response above may be incomplete.",
                None,
                true,
            ),
        ];

        for (line, status, transient) in cases {
            let detected = detect_provider_api_error(&pane(line))
                .unwrap_or_else(|| panic!("no detection for {line:?}"));
            assert_eq!(detected.http_status, status, "status for {line:?}");
            assert_eq!(detected.transient, transient, "transient for {line:?}");
            assert!(
                !detected.summary.is_empty(),
                "summary must carry the body for {line:?}"
            );
        }
    }

    /// AC-2 wants the status and the body, not just the fact of an error.
    #[test]
    fn summary_carries_the_body_the_status_row_must_show() {
        let detected = detect_provider_api_error(&pane(
            "API Error: 529 Overloaded. This is a server-side issue, usually temporary",
        ))
        .expect("detected");
        assert_eq!(
            detected.summary,
            "529 Overloaded. This is a server-side issue, usually temporary"
        );
        assert!(describe_provider_api_error(&detected, Some("claude")).contains("HTTP 529"));
    }

    /// AC-3: the description has to separate "nudge it" from "go fix it".
    #[test]
    fn description_distinguishes_a_nudge_from_an_intervention() {
        let transient = detect_provider_api_error(&pane("API Error: 529 Overloaded.")).unwrap();
        let permanent = detect_provider_api_error(&pane(
            "API Error: 401 OAuth access token has expired. Re-authenticate to continue.",
        ))
        .unwrap();
        assert!(describe_provider_api_error(&transient, None).contains("resumes when told"));
        assert!(describe_provider_api_error(&permanent, None).contains("until a person"));
    }

    /// The panes in this Issue's own evidence were later sent prose quoting the
    /// error. Reading that back as a fresh outage would re-report a pane that
    /// had already recovered.
    #[test]
    fn rejects_prose_that_merely_quotes_the_error() {
        let quoted = "⏺ 直前のターンは `API Error: 529 Overloaded` で終了していました。作業を再開します。\n\n> ";
        assert_eq!(detect_provider_api_error(quoted), None);
    }

    /// A PM writing *about* an outage reaches for a bullet list, and a nudge
    /// pasted into the prompt sits at the bottom of the screen where a real
    /// error would. Neither is the renderer reporting a failure.
    #[test]
    fn rejects_bulleted_prose_and_text_at_the_input_prompt() {
        for line in [
            "- API Error: 529 Overloaded stopped two windows this morning",
            "* API Error: 401 needs a re-auth, see the runbook",
            "> API Error: 529 Overloaded で止まっていたので再開してください",
        ] {
            assert_eq!(
                detect_provider_api_error(&format!("⏺ earlier work\n{line}\n")),
                None,
                "{line:?} describes an error, it is not one"
            );
        }
    }

    /// The error has to be the last thing written. Once work resumes it
    /// scrolls away, and that is what releases the pane's projected state.
    #[test]
    fn rejects_an_error_that_scrolled_out_of_the_tail() {
        let mut screen = String::from("API Error: 529 Overloaded.\n");
        for step in 0..TAIL_LINES {
            screen.push_str(&format!("⏺ resumed work, step {step}\n"));
        }
        assert_eq!(detect_provider_api_error(&screen), None);

        // One line fewer and it is still the pane's current state: the
        // boundary is what releases the hold, so pin both sides of it.
        let mut still_visible = String::from("API Error: 529 Overloaded.\n");
        for step in 0..TAIL_LINES - 1 {
            still_visible.push_str(&format!("⏺ resumed work, step {step}\n"));
        }
        assert!(detect_provider_api_error(&still_visible).is_some());
    }

    /// Quota exhaustion has its own detector, its own reset instant, and its
    /// own remedy. Two holds for one cause would fight over the same pane.
    #[test]
    fn declines_a_quota_block_to_the_limit_notice_detector() {
        let screen = pane("API Error: 429 usage limit reached. resets at 3pm");
        assert_eq!(detect_provider_api_error(&screen), None);
    }

    /// A healthy pane must never produce a hold.
    #[test]
    fn ignores_a_screen_with_no_error() {
        assert_eq!(
            detect_provider_api_error("⏺ All 44 tests passed.\n\n> "),
            None
        );
    }

    /// A pane that failed twice is reporting the newer failure.
    #[test]
    fn reports_the_most_recent_error_on_screen() {
        let screen = "API Error: 500 Internal server error\n\
                      ⏺ retrying\n\
                      API Error: 529 Overloaded.\n> ";
        let detected = detect_provider_api_error(screen).expect("detected");
        assert_eq!(detected.http_status, Some(529));
    }
}
