use crate::{
    daemon_runtime::{RuntimeHookEvent, RuntimeHookEventKind},
    persistence::WindowState,
    preset::WindowPreset,
};
use gwt_terminal::PaneStatus;

/// Provider family whose current rendered screen can be classified for a
/// human tool-approval prompt. Unsupported providers deliberately fail open:
/// a false positive is more disruptive than leaving an unknown prompt Idle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalPromptProvider {
    ClaudeCode,
    Codex,
    Unsupported,
}

/// Return a privacy-safe identity for a fully rendered provider approval
/// prompt. The classifier is anchored to the bottom of the current vt100
/// screen and requires the provider's ordered title, affirmative choice,
/// reject choice, and footer. Whitespace is removed so terminal soft wrapping
/// at different widths does not change the result. Selection glyphs are also
/// excluded from the hash so arrow-key navigation remains the same prompt.
pub fn approval_prompt_fingerprint(provider: ApprovalPromptProvider, screen: &str) -> Option<u64> {
    if provider == ApprovalPromptProvider::Unsupported {
        return None;
    }

    let normalized = normalize_approval_screen(screen);
    let (titles, accepts, reject, footer): (&[&str], &[&str], &str, &str) = match provider {
        ApprovalPromptProvider::Codex => (
            &[
                "wouldyouliketorunthefollowingcommand?",
                "wouldyouliketograntthesepermissions?",
                "wouldyouliketomakethefollowingedits?",
                "needsyourapproval.",
            ],
            &["1.yes,proceed", "yes,proceed"],
            "no,andtellcodexwhattododifferently",
            "pressentertoconfirmoresctocancel",
        ),
        ApprovalPromptProvider::ClaudeCode => (
            &[
                "doyouwanttoproceed?",
                "doyouwanttomakethiseditto",
                "doyouwanttoallowclaudetofetchthiscontent?",
            ],
            &[
                "1.yes",
                "yes,duringthissession",
                "yes,allow",
                "yes,anddon'taskagain",
                "yes,anddon’taskagain",
            ],
            "no,andtellclaudewhattododifferently",
            "entertoconfirm·esctocancel",
        ),
        ApprovalPromptProvider::Unsupported => return None,
    };

    if !normalized.ends_with(footer) {
        return None;
    }
    let (title, title_start, title_end) = titles
        .iter()
        .filter_map(|title| {
            normalized
                .rfind(title)
                .map(|start| (*title, start, start + title.len()))
        })
        .max_by_key(|(_, start, _)| *start)?;
    let accept_end = accepts
        .iter()
        .filter_map(|accept| {
            normalized[title_end..]
                .find(accept)
                .map(|start| title_end + start + accept.len())
        })
        .min()?;
    let reject_end = normalized[accept_end..]
        .find(reject)
        .map(|start| accept_end + start + reject.len())?;
    let footer_start = normalized[reject_end..]
        .find(footer)
        .map(|start| reject_end + start)?;
    if footer_start + footer.len() != normalized.len() {
        return None;
    }
    if !has_selected_choice_in_latest_block(screen, title, &normalized[title_end..footer_start]) {
        return None;
    }

    Some(fnv1a64(
        match provider {
            ApprovalPromptProvider::Codex => b"codex:".as_slice(),
            ApprovalPromptProvider::ClaudeCode => b"claude-code:".as_slice(),
            ApprovalPromptProvider::Unsupported => return None,
        },
        &normalized.as_bytes()[title_start..],
    ))
}

/// Claude Code 2.1.333+ can require consent to move a conversation to a
/// different account. Match only the active choice block, never its account
/// labels, which must not be copied into a public status or a permission event.
pub(crate) fn claude_account_dialog(provider: ApprovalPromptProvider, screen: &str) -> bool {
    if provider != ApprovalPromptProvider::ClaudeCode
        || !screen
            .lines()
            .any(|line| selected_choice_body(line).is_some())
    {
        return false;
    }
    const TITLE: &str = "thissessionbelongstoanotheraccount";
    let normalized = normalize_approval_screen(screen);
    let Some((_, block)) = normalized.rsplit_once(TITLE) else {
        return false;
    };
    let Some((_, destination)) = block.split_once("1.exitclaudecode2.changelogin3.copyto") else {
        return false;
    };
    let Some((account, tail)) = destination.split_once("andcontinue") else {
        return false;
    };
    // Newer versions offer an additional per-account-pair choice.
    const FOOTER: &str = "entertoconfirm·esctocancel";
    let tail = tail.strip_suffix(FOOTER).unwrap_or(tail);
    let remember =
        (tail.starts_with("4.don'taskagainfor") || tail.starts_with("4.don’taskagainfor"))
            && !tail.contains(FOOTER)
            && screen.trim_end().lines().next_back().is_some_and(|last| {
                last.contains('→') || normalize_approval_screen(last) == FOOTER
            });
    !account.is_empty()
        && (tail.is_empty() || remember)
        && has_selected_choice_in_latest_block(screen, TITLE, block)
}

/// Return a privacy-safe identity only for Codex's fully rendered directory
/// trust onboarding prompt. This is intentionally separate from tool approval:
/// a managed launch blocked here needs a terminal human handoff, while ordinary
/// approvals remain a resumable `Waiting` state.
pub fn directory_trust_prompt_fingerprint(
    provider: ApprovalPromptProvider,
    screen: &str,
) -> Option<u64> {
    if provider != ApprovalPromptProvider::Codex {
        return None;
    }
    if let Some(fingerprint) = folder_access_prompt_fingerprint(screen) {
        return Some(fingerprint);
    }

    const TITLE: &str = "doyoutrustthecontentsofthisdirectory?";
    const TITLE_START: &str = "doyoutrustthecontents";
    const ACCEPT: &str = "1.yes,continue";
    const REJECT: &str = "2.no,quit";
    const FOOTERS: &[&str] = &[
        "pressentertocontinueandcreateasandbox...",
        "pressentertocontinue",
    ];

    let lines = screen.lines().collect::<Vec<_>>();
    let title_line = lines
        .iter()
        .rposition(|line| normalize_directory_trust_screen(line).starts_with(TITLE_START))?;
    let context_line = lines[..title_line]
        .iter()
        .rposition(|line| directory_trust_context_path(line).is_some())?;
    let prompt_lines = &lines[context_line..];
    let normalized = normalize_directory_trust_screen(&prompt_lines.join("\n"));
    let title_start =
        normalize_directory_trust_screen(&lines[context_line..title_line].join("\n")).len();
    if !normalized[title_start..].starts_with(TITLE) {
        return None;
    }
    let title_end = title_start + TITLE.len();
    let accept_end = normalized[title_end..]
        .find(ACCEPT)
        .map(|start| title_end + start + ACCEPT.len())?;
    let reject_end = normalized[accept_end..]
        .find(REJECT)
        .map(|start| accept_end + start + REJECT.len())?;
    let footer = FOOTERS
        .iter()
        .copied()
        .find(|footer| normalized.ends_with(footer))?;
    let footer_start = normalized.len().checked_sub(footer.len())?;
    if footer_start < reject_end
        || !has_selected_choice_in_latest_block(
            &prompt_lines.join("\n"),
            TITLE,
            &normalized[title_end..footer_start],
        )
    {
        return None;
    }

    // The platform-specific footer is a rendering detail, not a different
    // prompt. Excluding it also keeps the identity stable as the selection
    // moves between the two choices.
    Some(fnv1a64(
        b"codex-directory-trust:",
        &normalized.as_bytes()[..footer_start],
    ))
}

/// The same question as Codex asks it since 0.156: "Folder access", the
/// folder, "Trust this folder?" and two choices. A folder the person marked as
/// untrusted is asked about in other words.
fn folder_access_prompt_fingerprint(screen: &str) -> Option<u64> {
    [
        ("trustthisfolder?", "1.trustandcontinue"),
        ("config,hooks,andexecpolicies", "1.openrestricted"),
    ]
    .into_iter()
    .find_map(|(title, accept)| folder_access_question(screen, title, accept))
}

fn folder_access_question(screen: &str, title: &str, accept: &str) -> Option<u64> {
    const HEADING: &str = "folderaccess";
    // The second one since 0.180.
    const REJECTS: &[&str] = &["2.quit", "2.backtoagentcommandcenter"];
    const FOOTERS: &[&str] = &[
        "entercontinue·escquit",
        "entercontinue·escback",
        "pressentertocontinue",
    ];

    let lines = screen.lines().collect::<Vec<_>>();
    let normalized_line = |line: &&str| normalize_directory_trust_screen(line);
    let title_line = lines
        .iter()
        .rposition(|line| normalized_line(line).starts_with(title))?;
    let heading_line = lines[..title_line]
        .iter()
        .rposition(|line| normalized_line(line) == HEADING)?;
    // Nothing but the folder stands between them.
    let folder = normalize_directory_trust_screen(&lines[heading_line + 1..title_line].join("\n"));
    if folder.is_empty() {
        return None;
    }
    let block = lines[title_line..].join("\n");
    let normalized = normalize_directory_trust_screen(&block);
    let accepted = normalized.find(accept)? + accept.len();
    let reject = REJECTS
        .iter()
        .find(|reject| normalized[accepted..].starts_with(**reject))?;
    let reject_end = accepted + reject.len();
    // A key that quits may follow.
    let rest = normalized[reject_end..]
        .rsplit_once('·')
        .filter(|(before, last)| before.contains("·esc") && last.ends_with("quit"))
        .map_or(&normalized[reject_end..], |(before, _)| before);
    if !(rest.is_empty() || FOOTERS.contains(&rest))
        || !has_selected_choice_in_latest_block(&block, title, &normalized[..reject_end])
    {
        return None;
    }
    Some(fnv1a64(
        b"codex-directory-trust:",
        format!("{folder}\n{}", &normalized[..reject_end]).as_bytes(),
    ))
}

/// Boolean compatibility wrapper for callers that do not need prompt
/// identity.
pub fn detect_approval_prompt(provider: ApprovalPromptProvider, screen: &str) -> bool {
    approval_prompt_fingerprint(provider, screen).is_some()
}

/// Whether an incomplete screen still carries provider-specific approval UI
/// evidence. This deliberately recognizes only distinctive title, reject, or
/// footer phrases; ordinary command output must not keep a stale wait latched.
pub fn has_approval_prompt_evidence(provider: ApprovalPromptProvider, screen: &str) -> bool {
    let normalized = normalize_approval_screen(screen);
    let evidence: &[&str] = match provider {
        ApprovalPromptProvider::Codex => &[
            "wouldyouliketorunthefollowingcommand?",
            "wouldyouliketograntthesepermissions?",
            "wouldyouliketomakethefollowingedits?",
            "needsyourapproval.",
            "no,andtellcodexwhattododifferently",
            "pressentertoconfirmoresctocancel",
        ],
        ApprovalPromptProvider::ClaudeCode => &[
            "doyouwanttoproceed?",
            "doyouwanttomakethiseditto",
            "doyouwanttoallowclaudetofetchthiscontent?",
            "no,andtellclaudewhattododifferently",
            "entertoconfirm·esctocancel",
        ],
        ApprovalPromptProvider::Unsupported => return false,
    };
    evidence.iter().any(|phrase| normalized.ends_with(phrase))
}

/// Whether the current screen takes the keyboard for a choice: a permission, a
/// question, a plan to approve. Only keys from the terminal answer it.
///
/// Claude Code and Codex mark both their composer and the selected choice with
/// a pointer, and the lowest one takes the keys. Other tools are not known to,
/// so there the closing hint has to say it too.
pub fn choice_is_open(provider: ApprovalPromptProvider, screen: &str) -> bool {
    let number = |body: &str| {
        let digits = body.len() - body.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        body[digits..]
            .starts_with('.')
            .then(|| body[..digits].parse::<u32>().ok())
            .flatten()
    };
    // Some versions draw the question in a box.
    let rows: Vec<&str> = screen
        .lines()
        .map(|row| row.trim_matches(|c: char| c.is_whitespace() || matches!(c, '│' | '┃')))
        .filter(|row| !row.is_empty())
        .collect();
    let selected = rows
        .iter()
        .rev()
        .find_map(|row| row.strip_prefix(['›', '❯', '▸', '▶', '>']))
        .and_then(|body| number(body.trim_start()));
    let numbered = selected.is_some_and(|selected| {
        rows.iter()
            .filter_map(|row| number(row))
            .any(|other| other.abs_diff(selected) == 1)
    });
    let closing: Vec<String> = rows
        .iter()
        .rev()
        .take(3)
        .map(|row| normalize_approval_screen(row))
        .collect();
    let hint = |phrases: &[&str]| {
        closing
            .iter()
            .any(|row| phrases.iter().any(|phrase| row.contains(phrase)))
    };
    const ENTER: &[&str] = &[
        "entertoconfirm",
        "entertoselect",
        "entertosubmit",
        "entertocontinue",
    ];
    if provider == ApprovalPromptProvider::Unsupported {
        return numbered && (hint(ENTER) || hint(&["esctocancel"]));
    }
    numbered || hint(ENTER)
}

/// Whether Codex rests at its input line: it works on nothing and asks nothing.
/// The input line is the lowest row that starts with its pointer.
pub fn codex_rests_at_its_input(provider: ApprovalPromptProvider, screen: &str) -> bool {
    provider == ApprovalPromptProvider::Codex
        && screen.lines().any(|row| row.trim_start().starts_with('›'))
        && !choice_is_open(provider, screen)
        && !gwt_core::usage::limit_notice::shows_work(screen)
}

fn normalize_approval_screen(screen: &str) -> String {
    screen
        .lines()
        .map(|line| selected_choice_body(line).unwrap_or(line))
        .flat_map(str::chars)
        .filter(|character| {
            !character.is_whitespace() && !matches!(character, '›' | '❯' | '▸' | '▶')
        })
        .flat_map(char::to_lowercase)
        .collect()
}

fn normalize_directory_trust_screen(screen: &str) -> String {
    screen
        .lines()
        .map(directory_trust_line_body)
        .flat_map(str::chars)
        .filter(|character| {
            !character.is_whitespace() && !matches!(character, '›' | '❯' | '▸' | '▶')
        })
        .flat_map(char::to_lowercase)
        .collect()
}

fn directory_trust_line_body(line: &str) -> &str {
    let trimmed = line.trim_start();
    trimmed
        .strip_prefix(['›', '❯', '▸', '▶', '>'])
        .map(str::trim_start)
        .unwrap_or(trimmed)
}

fn directory_trust_context_path(line: &str) -> Option<&str> {
    let body = directory_trust_line_body(line);
    let path = body.strip_prefix("You are in")?;
    path.chars()
        .next()
        .is_some_and(char::is_whitespace)
        .then_some(path.trim())
        .filter(|path| !path.is_empty())
}

fn has_selected_choice_in_latest_block(
    screen: &str,
    normalized_title: &str,
    normalized_block: &str,
) -> bool {
    let lines = screen.lines().collect::<Vec<_>>();
    let title_line = (0..lines.len()).rev().find(|start| {
        normalize_approval_screen(&lines[*start..].join("\n")).contains(normalized_title)
    });
    let Some(title_line) = title_line else {
        return false;
    };
    lines[title_line..].iter().any(|line| {
        let Some(rest) = selected_choice_body(line) else {
            return false;
        };
        let normalized_choice = normalize_approval_screen(rest);
        !normalized_choice.is_empty() && normalized_block.contains(&normalized_choice)
    })
}

fn selected_choice_body(line: &str) -> Option<&str> {
    let trimmed = line.trim_start();
    let rest = trimmed.strip_prefix(['›', '❯', '▸', '▶', '>'])?;
    let rest = rest.trim_start();
    if matches!(rest.as_bytes(), [b'0'..=b'9', b'.', ..]) {
        Some(rest)
    } else {
        None
    }
}

fn fnv1a64(prefix: &[u8], value: &[u8]) -> u64 {
    let mut hash = 0xcbf29ce484222325_u64;
    for byte in prefix.iter().chain(value) {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// Whether one byte-exact terminal input resolves the currently selected
/// approval choice. Arrow/function-key escape sequences and ordinary typing
/// must not clear the wait overlay.
pub fn is_approval_resolution_input(data: &str) -> bool {
    data == "\u{1b}" || data.ends_with('\r') || data.ends_with('\n')
}

pub fn compose_window_state(
    pty_state: WindowState,
    preset: WindowPreset,
    hook_state: Option<WindowState>,
) -> WindowState {
    compose_window_state_with_active_session(pty_state, preset, hook_state, false)
}

pub fn compose_window_state_with_active_session(
    pty_state: WindowState,
    preset: WindowPreset,
    hook_state: Option<WindowState>,
    has_active_agent_session: bool,
) -> WindowState {
    if pty_state == WindowState::Error && has_active_agent_session && uses_agent_hook_state(preset)
    {
        if let Some(hook_state) = hook_state.filter(|state| is_live_agent_hook_state(*state)) {
            return hook_state;
        }
    }
    if matches!(
        pty_state,
        WindowState::Stopped | WindowState::Error | WindowState::Interrupted
    ) {
        return pty_state;
    }
    if uses_agent_hook_state(preset) {
        return hook_state.unwrap_or(if has_active_agent_session {
            WindowState::Idle
        } else {
            WindowState::Starting
        });
    }
    pty_state
}

/// Compose the transient approval overlay without overwriting the underlying
/// hook state. Terminal lifecycle evidence remains authoritative; otherwise a
/// supported live Agent prompt projects through the existing Waiting state.
pub fn compose_window_state_with_approval_wait(
    pty_state: WindowState,
    preset: WindowPreset,
    hook_state: Option<WindowState>,
    has_active_agent_session: bool,
    approval_waiting: bool,
) -> WindowState {
    if approval_waiting
        && matches!(
            pty_state,
            WindowState::Stopped | WindowState::Error | WindowState::Interrupted
        )
    {
        return pty_state;
    }
    let composed = compose_window_state_with_active_session(
        pty_state,
        preset,
        hook_state,
        has_active_agent_session,
    );
    if approval_waiting
        && uses_agent_hook_state(preset)
        && !matches!(
            composed,
            WindowState::Stopped | WindowState::Error | WindowState::Interrupted
        )
    {
        WindowState::Waiting
    } else {
        composed
    }
}

/// Issue #3616: present a quota-blocked agent pane as waiting.
///
/// Every other projection of this situation lies. `Stopped` renders as `DONE`,
/// claiming the work completed; `Error` claims the agent broke; and `Idle` —
/// what a Claude pane reports, because its process never exits — claims a
/// healthy agent between turns. None happened: the account ran out and the
/// conversation is intact. `Waiting` is the existing state for "this pane needs
/// something from outside before it can continue".
///
/// Applied to whatever the pane composed to, because both observed shapes need
/// it: Codex exits (terminal states) and Claude does not (live states).
pub fn apply_provider_quota_block(composed: WindowState, quota_blocked: bool) -> WindowState {
    if quota_blocked {
        WindowState::Waiting
    } else {
        composed
    }
}

/// Issue #4584: present a pane whose turn died on a provider API error as
/// waiting.
///
/// The failure leaves no trace in anything else the runtime watches. The
/// process is still alive, so no exit or status event fires; the hook state
/// stays on whatever the turn was last doing, because the turn ended without
/// reaching its `Stop` hook. The pane therefore keeps reporting `running`
/// while it sits at its prompt — which is how two windows in this Issue's
/// report burned twenty minutes each before anyone read them.
///
/// `Waiting` is reused rather than given a new value: it already means "this
/// pane needs something from outside before it can continue", which is
/// exactly true here, and the PM contract already routes it.
///
/// Unlike [`apply_provider_quota_block`] this does not override `Stopped`,
/// `Interrupted`, or `Error`. A quota hold has to, because the account is out
/// for hours whether or not the process survived. Here the process surviving *is* the observed
/// shape, and a pane that genuinely ended is better described by its own
/// terminal state than by a projection guessing at it.
pub fn apply_provider_api_error_block(composed: WindowState, api_error: bool) -> WindowState {
    if api_error
        && !matches!(
            composed,
            WindowState::Stopped | WindowState::Error | WindowState::Interrupted
        )
    {
        WindowState::Waiting
    } else {
        composed
    }
}

pub fn is_live_agent_hook_state(state: WindowState) -> bool {
    matches!(
        state,
        WindowState::Running | WindowState::Waiting | WindowState::Idle
    )
}

pub fn runtime_hook_window_state(event: &RuntimeHookEvent) -> Option<WindowState> {
    if event.kind != RuntimeHookEventKind::RuntimeState {
        return None;
    }
    let source_event = event.source_event.as_deref();
    if source_event == Some("SessionStart") {
        return Some(WindowState::Idle);
    }
    let status_state = event.status.as_deref().and_then(parse_runtime_status);
    if source_event == Some("Stop") && status_state == Some(WindowState::Waiting) {
        return Some(WindowState::Idle);
    }
    status_state.or_else(|| source_event.and_then(window_state_for_hook_event))
}

pub fn window_state_from_pane_status(status: &PaneStatus) -> WindowState {
    match status {
        PaneStatus::Running => WindowState::Running,
        PaneStatus::Completed(0) => WindowState::Stopped,
        PaneStatus::Completed(_) | PaneStatus::Error(_) => WindowState::Error,
    }
}

pub fn uses_agent_hook_state(preset: WindowPreset) -> bool {
    matches!(
        preset,
        WindowPreset::Agent | WindowPreset::Claude | WindowPreset::Codex
    )
}

pub fn window_state_for_hook_event(event: &str) -> Option<WindowState> {
    match event {
        "SessionStart" | "Stop" | "Interrupt" => Some(WindowState::Idle),
        "UserPromptSubmit" | "PreToolUse" | "PostToolUse" => Some(WindowState::Running),
        _ => None,
    }
}

fn parse_runtime_status(status: &str) -> Option<WindowState> {
    match status.trim().to_ascii_lowercase().as_str() {
        "running" | "ready" => Some(WindowState::Running),
        "starting" | "notstarted" | "not_started" | "not-started" | "not started" => {
            Some(WindowState::Starting)
        }
        "idle" => Some(WindowState::Idle),
        "waiting" | "waitinginput" | "waiting_input" => Some(WindowState::Waiting),
        "stopped" | "exited" => Some(WindowState::Stopped),
        "error" => Some(WindowState::Error),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        approval_prompt_fingerprint, choice_is_open, codex_rests_at_its_input,
        compose_window_state, compose_window_state_with_active_session,
        compose_window_state_with_approval_wait, detect_approval_prompt,
        directory_trust_prompt_fingerprint, has_approval_prompt_evidence,
        is_approval_resolution_input, runtime_hook_window_state, window_state_from_pane_status,
        ApprovalPromptProvider,
    };
    use crate::{
        daemon_runtime::{RuntimeHookEvent, RuntimeHookEventKind},
        persistence::WindowState,
        preset::WindowPreset,
    };
    use gwt_terminal::PaneStatus;

    fn runtime_event(status: Option<&str>, source_event: Option<&str>) -> RuntimeHookEvent {
        RuntimeHookEvent {
            kind: RuntimeHookEventKind::RuntimeState,
            source_event: source_event.map(str::to_string),
            gwt_session_id: Some("session-1".to_string()),
            continuation_readiness_nonce: None,
            native_prompt_id: None,
            turn_failure: None,
            agent_session_id: Some("agent-1".to_string()),
            project_root: Some("E:/gwt/test".to_string()),
            branch: Some("feature/runtime".to_string()),
            status: status.map(str::to_string),
            tool_name: None,
            message: None,
            occurred_at: "2026-04-22T00:00:00Z".to_string(),
        }
    }

    #[test]
    fn compose_window_state_prefers_hook_state_for_live_agent_windows() {
        assert_eq!(
            compose_window_state(
                WindowState::Running,
                WindowPreset::Agent,
                Some(WindowState::Waiting),
            ),
            WindowState::Waiting
        );
        assert_eq!(
            compose_window_state(
                WindowState::Running,
                WindowPreset::Claude,
                Some(WindowState::Running),
            ),
            WindowState::Running
        );
    }

    #[test]
    fn compose_window_state_follows_pty_and_preset_rules() {
        assert_eq!(
            compose_window_state(
                WindowState::Stopped,
                WindowPreset::Agent,
                Some(WindowState::Waiting),
            ),
            WindowState::Stopped
        );
        assert_eq!(
            compose_window_state(WindowState::Running, WindowPreset::Agent, None),
            WindowState::Starting
        );
        assert_eq!(
            compose_window_state(
                WindowState::Running,
                WindowPreset::Shell,
                Some(WindowState::Waiting),
            ),
            WindowState::Running
        );
    }

    #[test]
    fn runtime_hook_window_state_maps_runtime_events_to_running_and_idle() {
        assert_eq!(
            runtime_hook_window_state(&runtime_event(Some("Running"), Some("PreToolUse"))),
            Some(WindowState::Running)
        );
        assert_eq!(
            serde_json::to_string(
                &runtime_hook_window_state(&runtime_event(Some("Idle"), Some("Stop"))).unwrap()
            )
            .unwrap(),
            "\"idle\""
        );
        assert_eq!(
            serde_json::to_string(
                &runtime_hook_window_state(&runtime_event(None, Some("SessionStart"))).unwrap()
            )
            .unwrap(),
            "\"idle\""
        );
        assert_eq!(
            serde_json::to_string(
                &runtime_hook_window_state(&runtime_event(None, Some("Stop"))).unwrap()
            )
            .unwrap(),
            "\"idle\""
        );
    }

    #[test]
    fn model_response_wait_stays_running_until_turn_returns_to_prompt() {
        for event in ["UserPromptSubmit", "PreToolUse", "PostToolUse", "Stop"] {
            let hook = runtime_hook_window_state(&runtime_event(None, Some(event)));
            let state = compose_window_state(WindowState::Running, WindowPreset::Codex, hook);
            assert_eq!(
                state,
                if event == "Stop" {
                    WindowState::Idle
                } else {
                    WindowState::Running
                },
                "only a completed turn returning to its prompt is idle: {event}"
            );
        }
    }

    #[test]
    fn compose_window_state_defaults_live_agent_without_hook_state_to_starting() {
        let composed = compose_window_state(WindowState::Running, WindowPreset::Agent, None);

        assert_eq!(composed, WindowState::Starting);
        assert_eq!(serde_json::to_string(&composed).unwrap(), "\"starting\"");
    }

    #[test]
    fn compose_window_state_defaults_active_agent_without_hook_state_to_idle() {
        let composed = compose_window_state_with_active_session(
            WindowState::Running,
            WindowPreset::Agent,
            None,
            true,
        );

        assert_eq!(composed, WindowState::Idle);
        assert_eq!(serde_json::to_string(&composed).unwrap(), "\"idle\"");
    }

    #[test]
    fn compose_window_state_recovers_active_agent_from_stale_pty_error_state() {
        assert_eq!(
            compose_window_state_with_active_session(
                WindowState::Error,
                WindowPreset::Codex,
                Some(WindowState::Running),
                true,
            ),
            WindowState::Running
        );
    }

    #[test]
    fn compose_window_state_keeps_pty_terminal_state_for_active_agent_recovery() {
        assert_eq!(
            compose_window_state_with_active_session(
                WindowState::Stopped,
                WindowPreset::Claude,
                Some(WindowState::Waiting),
                true,
            ),
            WindowState::Stopped
        );
        assert_eq!(
            compose_window_state_with_active_session(
                WindowState::Interrupted,
                WindowPreset::Codex,
                Some(WindowState::Running),
                true,
            ),
            WindowState::Interrupted
        );
        assert_eq!(
            compose_window_state_with_active_session(
                WindowState::Stopped,
                WindowPreset::Agent,
                Some(WindowState::Idle),
                true,
            ),
            WindowState::Stopped
        );
    }

    #[test]
    fn compose_window_state_keeps_pty_terminal_state_without_active_agent_recovery() {
        assert_eq!(
            compose_window_state_with_active_session(
                WindowState::Error,
                WindowPreset::Shell,
                Some(WindowState::Running),
                true,
            ),
            WindowState::Error
        );
        assert_eq!(
            compose_window_state_with_active_session(
                WindowState::Error,
                WindowPreset::Codex,
                Some(WindowState::Running),
                false,
            ),
            WindowState::Error
        );
        assert_eq!(
            compose_window_state_with_active_session(
                WindowState::Error,
                WindowPreset::Codex,
                Some(WindowState::Error),
                true,
            ),
            WindowState::Error
        );
    }

    #[test]
    fn runtime_hook_window_state_ignores_non_runtime_events() {
        let mut event = runtime_event(Some("Running"), Some("PreToolUse"));
        event.kind = RuntimeHookEventKind::Forward;
        assert_eq!(runtime_hook_window_state(&event), None);
    }

    #[test]
    fn pane_status_running_maps_to_running_window_state() {
        assert_eq!(
            window_state_from_pane_status(&PaneStatus::Running),
            WindowState::Running
        );
        assert_eq!(
            window_state_from_pane_status(&PaneStatus::Completed(0)),
            WindowState::Stopped
        );
        assert_eq!(
            window_state_from_pane_status(&PaneStatus::Completed(1)),
            WindowState::Error
        );
        assert_eq!(
            window_state_from_pane_status(&PaneStatus::Error("boom".to_string())),
            WindowState::Error
        );
    }

    #[test]
    fn a_choice_that_takes_the_keyboard_is_told_from_the_composer() {
        use ApprovalPromptProvider::{ClaudeCode, Codex, Unsupported};
        let asking = [
            (
                ClaudeCode,
                "Do you want to proceed?\n❯ 1. Yes\n  2. No\n\nEsc to cancel · Tab to amend",
            ),
            (
                ClaudeCode,
                "❯ build it\n\nWould you like to proceed?\n  1. Yes, and auto-accept edits\n❯ 2. Yes, and approve each edit\n  3. Type here to say what to change\n\nctrl-g to edit",
            ),
            (
                ClaudeCode,
                "Which storage?\n❯ 1. [ ] JSON\n     Keep it as it is\n  2. [ ] SQLite\n\nEnter to select · ↑/↓ to navigate · Esc to cancel",
            ),
            (
                ClaudeCode,
                "│ Do you want to make this edit to a.rs? │\n│ ❯ 1. Yes                               │\n│   2. No                                │\n╰────╯",
            ),
            (ClaudeCode, "Trust this folder?\n❯ Yes\n  No\n\nEnter to confirm"),
            (
                Codex,
                "› 1. Yes, proceed (y)\n  2. No (esc)\n\n  Press enter to confirm or esc to cancel",
            ),
            (Codex, "Pick one\n  1. A\n› 2. B"),
            (Unsupported, "> 1. Allow\n  2. Deny\nEsc to cancel"),
        ];
        for (provider, screen) in asking {
            assert!(choice_is_open(provider, screen), "{screen}");
        }
        let composing = [
            (ClaudeCode, ""),
            (ClaudeCode, "● Done.\n────\n❯ \n────\n  ? for shortcuts"),
            (
                ClaudeCode,
                "❯ 1. fix the tests\n  2. push\n\n● Both are done:\n  1. fixed\n  2. pushed\n────\n❯ \n────\n  esc to interrupt",
            ),
            (ClaudeCode, "● Steps:\n  1. build\n  2. test\n❯ go on"),
            (
                Codex,
                "› 1. fix it\n  2. push\n\n• Done\n\n› Ask Codex to do anything\n\n  ? for shortcuts",
            ),
            // The words of a person above a composer that has no pointer.
            (Unsupported, "> 1. fix it\n  2. push\n\nDone.\nType a message"),
        ];
        for (provider, screen) in composing {
            assert!(!choice_is_open(provider, screen), "{screen}");
        }
    }

    #[test]
    fn approval_prompt_classifier_requires_complete_codex_prompt_structure() {
        let prompt = r#"
Would you like to run the following command?

  cargo test -p gwt window_state

› 1. Yes, proceed
  2. Yes, and don't ask again for commands that start with `cargo test`
  3. No, and tell Codex what to do differently

Press enter to confirm or esc to cancel
"#;

        assert!(detect_approval_prompt(
            ApprovalPromptProvider::Codex,
            prompt
        ));
        assert!(!detect_approval_prompt(
            ApprovalPromptProvider::Codex,
            "The docs say: Would you like to run the following command? Yes, proceed."
        ));
        assert!(!detect_approval_prompt(
            ApprovalPromptProvider::Codex,
            "Would you like to run the following command?\n› 1. Yes, proceed"
        ));
    }

    #[test]
    fn approval_prompt_classifier_requires_complete_claude_prompt_structure() {
        let prompt = r#"
Bash command

  cargo test -p gwt window_state

Do you want to proceed?
❯ 1. Yes
  2. Yes, and don't ask again for cargo test commands in this project
  3. No, and tell Claude what to do differently

Enter to confirm · Esc to cancel
"#;

        assert!(detect_approval_prompt(
            ApprovalPromptProvider::ClaudeCode,
            prompt
        ));
        assert!(!detect_approval_prompt(
            ApprovalPromptProvider::ClaudeCode,
            "Do you want to proceed?"
        ));
        assert!(!detect_approval_prompt(
            ApprovalPromptProvider::ClaudeCode,
            "Do you want to proceed?\nYes\nNo"
        ));
    }

    #[test]
    fn approval_prompt_classifier_does_not_cross_provider_boundaries() {
        let codex_prompt = r#"
Would you like to make the following edits?
› 1. Yes, proceed
  2. No, and tell Codex what to do differently
Press enter to confirm or esc to cancel
"#;

        assert!(!detect_approval_prompt(
            ApprovalPromptProvider::ClaudeCode,
            codex_prompt
        ));
        assert!(!detect_approval_prompt(
            ApprovalPromptProvider::Unsupported,
            codex_prompt
        ));
    }

    #[test]
    fn codex_directory_trust_prompt_requires_the_complete_bottom_anchored_structure() {
        let prompt = "You are in /Users/alice/project\n\n\
            Do you trust the contents of this directory? Working with untrusted contents comes with higher\n\
            risk of prompt injection. Trusting the directory allows project-local config, hooks, and exec\n\
            policies to load.\n\n\
            › 1. Yes, continue\n  2. No, quit\n\n  Press enter to continue";
        let wrapped = prompt
            .replace("contents of this directory", "contents of this\n directory")
            .replace("Yes, continue", "Yes,\n continue");
        let reject_selected = prompt
            .replace("› 1. Yes", "  1. Yes")
            .replace("  2. No", "› 2. No");
        let windows_footer = prompt.replace(
            "Press enter to continue",
            "Press enter to continue and create a sandbox...",
        );

        let fingerprint = directory_trust_prompt_fingerprint(ApprovalPromptProvider::Codex, prompt)
            .expect("complete Codex directory-trust prompt");
        assert_eq!(
            directory_trust_prompt_fingerprint(ApprovalPromptProvider::Codex, &wrapped),
            Some(fingerprint),
            "terminal soft wrapping must not change prompt identity"
        );
        assert_eq!(
            directory_trust_prompt_fingerprint(ApprovalPromptProvider::Codex, &reject_selected),
            Some(fingerprint),
            "selection movement must not change prompt identity"
        );
        assert_eq!(
            directory_trust_prompt_fingerprint(ApprovalPromptProvider::Codex, &windows_footer),
            Some(fingerprint),
            "the Windows sandbox footer must preserve prompt identity"
        );
    }

    #[test]
    fn codex_rests_only_at_an_input_line_with_nothing_else_going_on() {
        let rests = |provider, screen| codex_rests_at_its_input(provider, screen);
        let codex = ApprovalPromptProvider::Codex;
        let resumed = "• Everything is merged.\n\n› Ask Codex to do anything\n\n  gpt-6 · 82% left      2 warnings";
        assert!(rests(codex, resumed));
        for (other, screen) in [
            ("still drawing", "OpenAI Codex\n\nLoading"),
            (
                "at work",
                "• Working (12s • esc to interrupt)\n\n› Ask Codex to do anything",
            ),
            (
                "asks",
                "Update available!\n\n› 1. Update now\n  2. Skip\n\nPress enter to continue",
            ),
        ] {
            assert!(!rests(codex, screen), "{other}");
        }
        assert!(!rests(ApprovalPromptProvider::ClaudeCode, resumed));
        assert!(!rests(ApprovalPromptProvider::Unsupported, resumed));
    }

    /// The wording of Codex since 0.156, seen on 0.179.
    #[test]
    fn codex_folder_access_prompt_is_the_same_directory_trust_question() {
        let prompt = "  Folder access\n  /Users/alice/project/work/20261227-1127\n\n\
            \x20 Trust this folder? Codex can read, edit, and run files here, subject to your\n\
            \x20 permission settings.\n\n\
            \x20 Folder settings can run code automatically, even without a model request.\n\
            \x20 Continue only if you trust these files. Your trust decision will be saved.\n\n\
            › 1. Trust and continue\n  2. Quit\n\n  enter continue · esc quit";
        let codex = |screen: &str| {
            directory_trust_prompt_fingerprint(ApprovalPromptProvider::Codex, screen)
        };
        let fingerprint = codex(prompt).expect("the whole question");
        for same in [
            prompt.replace("› 1.", "  1.").replace("  2.", "› 2."),
            prompt.replace("\n\n  enter continue · esc quit", ""),
            prompt.replace("Trust and continue", "Trust and\n continue"),
            format!("$ codex\n{prompt}"),
        ] {
            assert_eq!(codex(&same), Some(fingerprint), "{same}");
        }
        assert_ne!(codex(&prompt.replace("1127", "1128")), Some(fingerprint));
        for (other, screen) in [
            (
                "partial",
                prompt.split("  2. Quit").next().unwrap().to_string(),
            ),
            ("no choice", prompt.replace('›', " ")),
            ("answered", format!("{prompt}\nCodex works on the task.")),
            (
                "no folder",
                prompt.replace("  /Users/alice/project/work/20261227-1127\n", ""),
            ),
            (
                "prose",
                "The docs ask: Trust this folder?\n› 1. Trust and continue\n  2. Quit".to_string(),
            ),
        ] {
            assert_eq!(codex(&screen), None, "{other}");
        }
        assert_eq!(
            directory_trust_prompt_fingerprint(ApprovalPromptProvider::ClaudeCode, prompt),
            None
        );
    }

    /// The other wordings in Codex 0.180: a folder the person marked as
    /// untrusted, and a start from its list of agents. Taken from its texts, not
    /// from a screen.
    #[test]
    fn codex_folder_access_prompt_has_other_wordings() {
        let codex = |screen: &str| {
            directory_trust_prompt_fingerprint(ApprovalPromptProvider::Codex, screen)
        };
        let trust =
            "Trust this folder? Codex can read, edit, and run files here, subject to your\n\
            \x20 permission settings.\n\n\
            › 1. Trust and continue\n";
        let restricted = "Config, hooks, and exec policies from untrusted folders stay disabled.\n\
            \x20 Opening will not change saved trust.\n\n\
            › 1. Open restricted\n";
        let quit = "  2. Quit\n\n  enter continue · esc quit";
        let back = "  2. Back to Agent Command Center\n\n  enter continue · esc back · ctrl+c quit";
        let mut seen = std::collections::BTreeSet::new();
        for (body, end) in [
            (trust, quit),
            (trust, back),
            (restricted, quit),
            (restricted, back),
        ] {
            let prompt = format!("  Folder access\n  /w/work/20261227-1127\n\n  {body}{end}");
            let fingerprint = codex(&prompt).unwrap_or_else(|| panic!("{prompt}"));
            assert!(seen.insert(fingerprint), "a question of its own: {prompt}");
            let moved = prompt.replace("› 1.", "  1.").replace("  2.", "› 2.");
            assert_eq!(codex(&moved), Some(fingerprint), "{moved}");
            let (unfinished, _) = prompt.split_once("  2. ").unwrap();
            for other in [
                unfinished.to_string(),
                prompt.replace('›', " "),
                format!("{prompt}\nCodex works on the task."),
                prompt.replace("Folder access", "The docs say"),
            ] {
                assert_eq!(codex(&other), None, "{other}");
            }
        }
    }

    #[test]
    fn codex_directory_trust_prompt_rejects_partial_prose_history_tool_and_non_codex_frames() {
        let prompt = "You are in /Users/alice/project\n\n\
            Do you trust the contents of this directory? Working with untrusted contents comes with higher\n\
            risk of prompt injection. Trusting the directory allows project-local config, hooks, and exec\n\
            policies to load.\n\n\
            › 1. Yes, continue\n  2. No, quit\n\n  Press enter to continue";
        let partial = "Do you trust the contents of this directory?\n› 1. Yes, continue";
        let missing_context = "Do you trust the contents of this directory? Working with untrusted contents comes with higher\n\
            risk of prompt injection. Trusting the directory allows project-local config, hooks, and exec policies to load.\n\n\
            > 1. Yes, continue\n2. No, quit\nPress enter to continue";
        let prose = "The documentation asks: Do you trust the contents of this directory?\n\
            > 1. Yes, continue\n2. No, quit\nPress enter to continue";
        let wrong_order = "You are in /Users/alice/project\n\n\
            Do you trust the contents of this directory?\n\n\
            > 2. No, quit\n1. Yes, continue\n\nPress enter to continue";
        let history = format!("{prompt}\nCodex is now working on the task.");
        let tool_approval = "Would you like to run the following command?\n\
            › 1. Yes, proceed\n 2. No, and tell Codex what to do differently\n\
            Press enter to confirm or esc to cancel";

        for (case, provider, screen) in [
            ("partial", ApprovalPromptProvider::Codex, partial),
            (
                "missing working-directory context",
                ApprovalPromptProvider::Codex,
                missing_context,
            ),
            ("prose", ApprovalPromptProvider::Codex, prose),
            (
                "wrong choice order",
                ApprovalPromptProvider::Codex,
                wrong_order,
            ),
            ("history", ApprovalPromptProvider::Codex, history.as_str()),
            (
                "tool approval",
                ApprovalPromptProvider::Codex,
                tool_approval,
            ),
            ("Claude", ApprovalPromptProvider::ClaudeCode, prompt),
            ("unsupported", ApprovalPromptProvider::Unsupported, prompt),
        ] {
            assert_eq!(
                directory_trust_prompt_fingerprint(provider, screen),
                None,
                "{case} must not become a directory-trust failure"
            );
        }
    }

    #[test]
    fn approval_prompt_classifier_is_bottom_anchored_and_ignores_selection_movement() {
        let selected_accept = "Would you like to run the following command?\n\n  cargo test\n\n\
            › 1. Yes, proceed\n  2. No, and tell Codex what to do differently\n\n\
            Press enter to confirm or esc to cancel";
        let selected_reject = selected_accept
            .replace("› 1. Yes", "  1. Yes")
            .replace("  2. No", "› 2. No");
        let quoted_history = format!("{selected_accept}\n\nThe command completed successfully.");

        let accept_fingerprint =
            approval_prompt_fingerprint(ApprovalPromptProvider::Codex, selected_accept)
                .expect("complete bottom prompt");
        let reject_fingerprint =
            approval_prompt_fingerprint(ApprovalPromptProvider::Codex, &selected_reject)
                .expect("selection may move");
        let shifted_history = format!("unrelated output scrolled above\n{selected_accept}");
        let shifted_fingerprint =
            approval_prompt_fingerprint(ApprovalPromptProvider::Codex, &shifted_history)
                .expect("history above the prompt is not prompt identity");
        let ascii_selection = selected_accept.replace('›', ">");
        let ascii_fingerprint =
            approval_prompt_fingerprint(ApprovalPromptProvider::Codex, &ascii_selection)
                .expect("ASCII selection glyph");

        assert_eq!(accept_fingerprint, reject_fingerprint);
        assert_eq!(accept_fingerprint, shifted_fingerprint);
        assert_eq!(accept_fingerprint, ascii_fingerprint);
        assert!(
            approval_prompt_fingerprint(ApprovalPromptProvider::Codex, &quoted_history).is_none()
        );
    }

    #[test]
    fn approval_prompt_classifier_normalizes_soft_wraps_and_rejects_custom_provider_names() {
        let narrow_claude = "Do you want to make this edit\n to src/main.rs?\n\n\
            ❯ 1. Yes, allow\n  2. No, and tell Claude what to do\n differently\n\n\
            Enter to confirm · Esc to cancel";

        assert!(detect_approval_prompt(
            ApprovalPromptProvider::ClaudeCode,
            narrow_claude
        ));
        assert!(!detect_approval_prompt(
            ApprovalPromptProvider::Unsupported,
            narrow_claude
        ));
    }

    #[test]
    fn approval_prompt_classifier_handles_sanitized_width_and_title_variants() {
        let codex_160 = "Would you like to grant these permissions?\n allow network for tests\n\
            › 1. Yes, proceed\n 2. No, and tell Codex what to do differently\n\
            Press enter to confirm or esc to cancel";
        let codex_80 = codex_160
            .replace("grant these permissions", "grant these\n permissions")
            .replace("what to do differently", "what to do\n differently");
        let codex_40 = codex_160
            .replace(
                "Would you like to grant these permissions?",
                "Would you like to\n grant these\n permissions?",
            )
            .replace(
                "tell Codex what to do differently",
                "tell Codex what\n to do differently",
            );

        let fingerprints = [codex_160, codex_80.as_str(), codex_40.as_str()].map(|screen| {
            approval_prompt_fingerprint(ApprovalPromptProvider::Codex, screen)
                .expect("width variant")
        });
        assert_eq!(fingerprints[0], fingerprints[1]);
        assert_eq!(fingerprints[0], fingerprints[2]);

        for title in [
            "Would you like to make the following edits?",
            "The shell command needs your approval.",
        ] {
            let prompt = format!(
                "{title}\n details\n› 1. Yes, proceed\n\
                 2. No, and tell Codex what to do differently\n\
                 Press enter to confirm or esc to cancel"
            );
            assert!(detect_approval_prompt(
                ApprovalPromptProvider::Codex,
                &prompt
            ));
        }
    }

    #[test]
    fn approval_prompt_selection_must_belong_to_the_bottom_prompt_block() {
        let prose = "> 1. Yes, proceed\n\
            Would you like to run the following command?\n command\n\
            1. Yes, proceed\n 2. No, and tell Codex what to do differently\n\
            Press enter to confirm or esc to cancel";

        assert!(!detect_approval_prompt(
            ApprovalPromptProvider::Codex,
            prose
        ));
    }

    #[test]
    fn approval_evidence_is_bottom_anchored_not_scattered_history() {
        let historical = "Would you like to run the following command?\n\
            output\nNo, and tell Codex what to do differently\n\
            Press enter to confirm or esc to cancel\nRunning tests...";
        let scattered = "Would you like to run the following command?\n\
            unrelated output\nRunning tests...\n\
            No, and tell Codex what to do differently\nStill running...";

        assert!(!has_approval_prompt_evidence(
            ApprovalPromptProvider::Codex,
            historical
        ));
        assert!(!has_approval_prompt_evidence(
            ApprovalPromptProvider::Codex,
            scattered
        ));
    }

    #[test]
    fn approval_wait_overlay_precedes_live_hook_state_but_not_terminal_state() {
        assert_eq!(
            compose_window_state_with_approval_wait(
                WindowState::Running,
                WindowPreset::Codex,
                Some(WindowState::Running),
                true,
                true,
            ),
            WindowState::Waiting
        );
        assert_eq!(
            compose_window_state_with_approval_wait(
                WindowState::Running,
                WindowPreset::Shell,
                None,
                false,
                true,
            ),
            WindowState::Running
        );
        assert_eq!(
            compose_window_state_with_approval_wait(
                WindowState::Stopped,
                WindowPreset::Codex,
                Some(WindowState::Running),
                true,
                true,
            ),
            WindowState::Stopped
        );
        assert_eq!(
            compose_window_state_with_approval_wait(
                WindowState::Error,
                WindowPreset::Codex,
                Some(WindowState::Running),
                true,
                true,
            ),
            WindowState::Error
        );
        for (pty, hook) in [
            (WindowState::Interrupted, WindowState::Running),
            (WindowState::Running, WindowState::Interrupted),
        ] {
            assert_eq!(
                compose_window_state_with_approval_wait(
                    pty,
                    WindowPreset::Codex,
                    Some(hook),
                    true,
                    true,
                ),
                WindowState::Interrupted
            );
        }
    }

    /// Issue #4584 AC-1: the whole defect is that this pane reads `running`.
    /// A turn that died on a provider API error left an agent sitting at its
    /// prompt, so every live state it could otherwise compose to is a claim
    /// that work is still happening.
    #[test]
    fn provider_api_error_projects_a_live_pane_as_waiting() {
        for live in [
            WindowState::Running,
            WindowState::Idle,
            WindowState::Starting,
            WindowState::Waiting,
        ] {
            assert_eq!(
                super::apply_provider_api_error_block(live, true),
                WindowState::Waiting,
                "{live:?} must not keep reading as work in progress"
            );
            assert_eq!(
                super::apply_provider_api_error_block(live, false),
                live,
                "{live:?} must be untouched with no error"
            );
        }
    }

    /// Unlike a quota hold, this does not override a terminal state. A pane
    /// whose process actually ended is reporting something this projection
    /// does not know better than, and the observed shape of this failure is a
    /// live pane back at its prompt.
    #[test]
    fn provider_api_error_leaves_a_terminal_pane_alone() {
        for terminal in [
            WindowState::Stopped,
            WindowState::Error,
            WindowState::Interrupted,
        ] {
            assert_eq!(
                super::apply_provider_api_error_block(terminal, true),
                terminal
            );
        }
    }

    #[test]
    fn approval_resolution_input_only_accepts_submit_or_standalone_cancel() {
        assert!(is_approval_resolution_input("\r"));
        assert!(is_approval_resolution_input("\n"));
        assert!(is_approval_resolution_input("\r\n"));
        assert!(is_approval_resolution_input("\u{1b}"));
        assert!(!is_approval_resolution_input("1"));
        assert!(!is_approval_resolution_input("\u{1b}[A"));
        assert!(is_approval_resolution_input("1\r"));
        assert!(is_approval_resolution_input("yes\n"));
        assert!(!is_approval_resolution_input("yes"));
    }
}
