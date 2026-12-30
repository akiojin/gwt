//! Secret redaction for process console lines.
//!
//! `ProcessConsoleHub` runs every stdout / stderr line through
//! [`redact_line`] before pushing it to the ring buffer or broadcasting
//! to subscribers (SPEC-1924 FR-041). The redaction targets the token
//! shapes that gh, git, and docker can echo into diagnostic output
//! when running in verbose / debug mode:
//!
//! - `Authorization: <anything>` headers (case-insensitive)
//! - URL userinfo (`scheme://user:password@host`)
//! - `token=<value>` URL parameters
//! - GitHub classic token prefixes (`ghp_` / `gho_` / `ghs_` / `ghu_` / `ghr_`) followed by 16+ alphanumerics
//! - GitHub fine-grained tokens (`github_pat_`)
//! - provider keys that carry a published prefix (see `API_TOKEN_SHAPES`)
//! - JSON Web Tokens and single-line PEM private keys
//!
//! Replacement is `***redacted***`. The function returns the raw line
//! unchanged when it does not match any pattern, so callers can compare
//! the input and output cheaply.

use std::sync::OnceLock;

use regex::Regex;

/// Replacement string used for every redacted pattern.
pub const REDACTED: &str = "***redacted***";

/// Credential shapes recognizable from the value alone. Every entry starts
/// with a prefix its issuer publishes, or has a form that nothing else has,
/// so ordinary text stays readable.
const API_TOKEN_SHAPES: &[&str] = &[
    r"gh[pousr]_[A-Za-z0-9]{16,}",
    r"github_pat_[A-Za-z0-9_]{16,}",
    // OpenAI, Anthropic, OpenRouter and compatible services share `sk-`.
    r"\bsk-[A-Za-z0-9_-]{16,}",
    // Z.ai: an id and a secret with a dot between them, without a prefix.
    r"\b[0-9A-Fa-f]{32}\.[A-Za-z0-9]{12,}",
    // Stripe
    r"\b[rs]k_(?:live|test)_[A-Za-z0-9]{16,}",
    // xAI, Groq, Hugging Face, npm, GitLab
    r"\bxai-[A-Za-z0-9_-]{20,}",
    r"\bgsk_[A-Za-z0-9]{20,}",
    r"\bhf_[A-Za-z0-9]{20,}",
    r"\bnpm_[A-Za-z0-9]{30,}",
    r"\bglpat-[A-Za-z0-9_-]{16,}",
    // Google
    r"\bAIza[A-Za-z0-9_-]{30,}",
    r"\bya29\.[A-Za-z0-9_-]{16,}",
    r"\bGOCSPX-[A-Za-z0-9_-]{16,}",
    // AWS access key IDs
    r"\b(?:AKIA|ASIA)[A-Z0-9]{16}\b",
    // Slack
    r"\bxox[abeoprs]-[A-Za-z0-9-]{10,}",
    r"\bxapp-[A-Za-z0-9-]{10,}",
    // JSON Web Tokens
    r"\beyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}(?:\.[A-Za-z0-9_-]*)?",
    // PEM private keys; the body may already be flattened to one line.
    r"(?s)-----BEGIN [A-Z ]*PRIVATE KEY-----.*?(?:-----END [A-Z ]*PRIVATE KEY-----|\z)",
];

/// Apply every redaction pattern to `line`.
///
/// Returns a `String` because the regex crate cannot guarantee an
/// in-place replace. When no pattern matches, the result is byte-equal
/// to the input.
pub fn redact_line(line: &str) -> String {
    let mut out = line.to_string();
    out = authorization_re().replace_all(&out, REDACTED).into_owned();
    out = url_userinfo_re()
        .replace_all(&out, format!("${{1}}{REDACTED}@"))
        .into_owned();
    out = url_token_re().replace_all(&out, REDACTED).into_owned();
    out = api_token_re().replace_all(&out, REDACTED).into_owned();
    out
}

/// What the Console keeps of one line that a command printed: no control
/// sequence and no secret. All files of a worktree (`git ls-files -z`) are one
/// line of megabytes, and the Logs window shows 2,000 characters of a line at
/// most, so of a long list that NUL separates only the first entries are kept.
///
/// Any other line stays whole. The window hides more than this does, by the
/// names in a JSON answer for example, and half an answer has no such names.
pub fn console_text(line: &str) -> String {
    const LOOKED_AT: usize = 8000;
    // With what is said of the rest this stays below 2,000.
    const KEPT: usize = 1900;
    let clean = |text| redact_line(&super::strip_ansi(text));
    let long = line.char_indices().nth(LOOKED_AT);
    let Some((start, rest)) = long
        .map(|(end, _)| line.split_at(end))
        .filter(|(start, _)| start.contains('\0'))
    else {
        return clean(line);
    };
    let mut text = clean(start);
    let kept = text
        .char_indices()
        .nth(KEPT)
        .map_or(text.len(), |(at, _)| at);
    // Part of an entry could be part of a secret, which looks like none.
    let cut = text[..kept].rfind('\0').map_or(0, |at| at + 1);
    let left_out = text[cut..].chars().count() + rest.chars().count();
    text.truncate(cut);
    text.push_str(&format!("… ({left_out} more characters left out)"));
    text
}

/// Whether `text` holds a token or a private key, going by its own shape.
pub fn holds_a_key(text: &str) -> bool {
    api_token_re().is_match(text)
}

fn url_userinfo_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)\b([a-z][a-z0-9+.-]*://)[^/@\s]+@").expect("URL userinfo regex")
    })
}

fn authorization_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)Authorization\s*:\s*[^\r\n]+").expect("authorization regex"))
}

fn url_token_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)\btoken=[^\s&\r\n]+").expect("url token regex"))
}

fn api_token_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(&API_TOKEN_SHAPES.join("|")).expect("API token regex"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_console_keeps_the_start_of_a_very_long_line() {
        assert_eq!(console_text("\x1b[31mred\x1b[0m"), "red");
        let short = "x".repeat(8000);
        assert_eq!(console_text(&short), short);
        let files = "100644 0123 0\tあ.jsonl\0".repeat(100_000);
        let kept = console_text(&files);
        let (start, rest) = kept.split_once('…').unwrap();
        assert!(files.starts_with(start) && kept.chars().count() < 2000);
        let left_out = files.chars().count() - start.chars().count();
        assert_eq!(rest, format!(" ({left_out} more characters left out)"));
    }

    /// Cut before it is looked for, a secret would no longer look like one.
    #[test]
    fn no_part_of_an_entry_stays_where_a_list_is_cut() {
        // Nobody can tell the second one from a file name.
        for secret in [format!("ghp_{}", "S".repeat(36)), "S".repeat(3000)] {
            for before in (1850..1950).chain(7950..8050) {
                for colour in ["", "\x1b[31m"] {
                    let coloured = colour.repeat(before / 6);
                    let plain = "x\0".repeat((before - coloured.len()) / 2);
                    let line = format!("{coloured}{plain}{secret}\0{}", "y\0".repeat(9000));
                    let kept = console_text(&line);
                    let whole = kept.contains(&secret) && !secret.starts_with("ghp_");
                    assert!(whole || !kept.contains('S'), "{before}");
                    assert!(kept.chars().count() < 2000);
                }
            }
        }
    }

    #[test]
    fn a_long_answer_in_one_line_stays_whole() {
        let answer = format!("{{\"rows\":[{}0]}}", "1,".repeat(9000));
        assert_eq!(console_text(&answer), answer);
    }

    #[test]
    fn redacts_authorization_header() {
        let line = "Authorization: Bearer ghp_abcdef0123456789abcdef";
        let out = redact_line(line);
        assert_eq!(out, REDACTED);
    }

    #[test]
    fn redacts_lowercase_authorization_header() {
        let line = "  authorization: bearer x  ";
        let out = redact_line(line);
        assert!(out.contains(REDACTED));
        assert!(!out.contains("bearer x"));
    }

    #[test]
    fn redacts_url_token_param() {
        let line = "GET /api/v3/user?token=secretvalue123 HTTP/1.1";
        let out = redact_line(line);
        assert!(out.contains(REDACTED));
        assert!(!out.contains("secretvalue123"));
        assert!(out.contains("/api/v3/user"));
    }

    #[test]
    fn redacts_url_userinfo_credentials() {
        let line = "fetch https://build-user:password-sentinel@example.test/repository";
        let out = redact_line(line);

        assert!(out.contains("https://***redacted***@example.test/repository"));
        assert!(!out.contains("build-user"));
        assert!(!out.contains("password-sentinel"));
    }

    #[test]
    fn redacts_github_personal_access_token() {
        let line = "got ghp_abcdef0123456789ABCDEF from env";
        let out = redact_line(line);
        assert!(out.contains(REDACTED));
        assert!(!out.contains("ghp_abcdef0123456789ABCDEF"));
    }

    #[test]
    fn redacts_other_api_token_prefixes() {
        for prefix in ["gho_", "ghs_", "ghu_", "github_pat_", "sk-proj-"] {
            let token = format!("{prefix}{}", "X".repeat(20));
            let line = format!("token is {token} here");
            let out = redact_line(&line);
            assert!(
                out.contains(REDACTED),
                "{prefix} should be redacted, got: {out}"
            );
            assert!(!out.contains(&token));
        }
    }

    #[test]
    fn redacts_provider_keys_that_appear_without_a_name() {
        // Assembled at runtime so no credential-shaped literal is committed.
        let body = "0aB1".repeat(10);
        for prefix in [
            "ghr_",
            "sk-",
            "sk-ant-api03-",
            "sk-svcacct-",
            "sk-or-v1-",
            "sk_live_",
            "rk_live_",
            "xai-",
            "gsk_",
            "hf_",
            "npm_",
            "glpat-",
            "AIza",
            "ya29.",
            "GOCSPX-",
            "xoxb-",
            "xapp-",
        ] {
            let key = format!("{prefix}{body}");
            let out = redact_line(&format!("request failed with {key}, retry"));
            assert_eq!(
                out,
                format!("request failed with {REDACTED}, retry"),
                "{prefix} should be redacted"
            );
        }
        let zai = format!("{}.{}", "0a1b".repeat(8), "Ab3D".repeat(4));
        assert_eq!(
            redact_line(&format!("request failed with {zai}, retry")),
            format!("request failed with {REDACTED}, retry")
        );
        let aws = format!("AKIA{}", "A1B2".repeat(4));
        assert_eq!(redact_line(&aws), REDACTED);
        let jwt = format!("eyJ{body}.{body}.{body}");
        assert_eq!(redact_line(&jwt), REDACTED);
        let pem = format!(
            "-----BEGIN {0}-----\n{body}\n-----END {0}-----",
            "PRIVATE KEY"
        );
        assert_eq!(
            redact_line(&format!("a {pem} b")),
            format!("a {REDACTED} b")
        );
    }

    #[test]
    fn keeps_ordinary_words_that_resemble_key_prefixes() {
        for line in [
            "task-scheduler-control-commit-retry stopped",
            "disk-usage-report-for-the-project-root",
            "npm_config_registry and npm_lifecycle_event",
            "sk-learn failed to import",
            "commit 0a1b0a1b0a1b0a1b0a1b0a1b0a1b0a1b0a1b0a1b.",
            "cache/0a1b0a1b0a1b0a1b0a1b0a1b0a1b0a1b.json",
        ] {
            assert_eq!(redact_line(line), line);
        }
    }

    #[test]
    fn passes_through_clean_line() {
        let line = "fatal: could not find object";
        assert_eq!(redact_line(line), line);
    }

    #[test]
    fn does_not_redact_short_token_prefixes() {
        // Short prefix examples are ordinary text, not credential-shaped values.
        let line = "ghi_short gh_abc github_pat_example sk-proj-example are not tokens";
        let out = redact_line(line);
        assert_eq!(out, line);
    }

    #[test]
    fn redacts_multiple_secrets_in_one_line() {
        let line =
            "Authorization: Bearer ghp_abcdef0123456789abcdef; token=secretvalue123 ghs_short";
        let out = redact_line(line);
        assert!(!out.contains("ghp_abcdef0123456789abcdef"));
        assert!(!out.contains("secretvalue123"));
    }
}
