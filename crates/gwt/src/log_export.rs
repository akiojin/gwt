//! The log records of one list as a file the user can hand to somebody else
//! (logs-window FR-023).
//!
//! The log on this computer keeps what it was given. A file leaves the
//! computer, so everything that opens an account or names a person is taken
//! out here, whatever the writer of the record already hid.

use std::{borrow::Cow, path::Path, sync::OnceLock};

use gwt_core::{logging::LogEvent, timestamp::UtcTimestamp};
use regex::{Captures, Regex};
use serde_json::{json, Map, Value};

const HIDDEN: &str = "[REDACTED]";

/// Where the records of a file come from. The project is not named: the file
/// can end up in a public report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogSource {
    Project,
    Machine,
}

/// One JSON object per line: first what the file holds, then every record.
pub fn export_text(
    entries: &[LogEvent],
    source: LogSource,
    project_root: &Path,
    now: UtcTimestamp,
) -> String {
    let head = json!({
        "gwt_diagnostics": 1,
        "gwt_version": env!("CARGO_PKG_VERSION"),
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "exported_at": now.to_rfc3339_seconds(),
        "logs": match source {
            LogSource::Project => "project",
            LogSource::Machine => "gwt",
        },
        "records": entries.len(),
    });
    let mut text = format!("{head}\n");
    for entry in entries {
        let mask = |value: &str| masked_text(value, project_root);
        let mut record = json!({
            "timestamp": entry.timestamp,
            "level": entry.severity,
            "source": mask(&entry.source),
            "message": mask(&entry.message),
        });
        if let Some(detail) = &entry.detail {
            record["detail"] = mask(detail).into();
        }
        if !entry.fields.is_empty() {
            record["fields"] = Value::Object(masked_fields(&entry.fields, project_root));
        }
        text.push_str(&format!("{record}\n"));
    }
    text
}

/// `gwt-diagnostics-2026-12-26T08-20-11Z.jsonl`
pub fn file_name(now: UtcTimestamp) -> String {
    format!(
        "gwt-diagnostics-{}.jsonl",
        now.to_rfc3339_seconds().replace(':', "-")
    )
}

fn masked_fields(fields: &Map<String, Value>, project_root: &Path) -> Map<String, Value> {
    fields
        .iter()
        .map(|(key, value)| {
            let open = match value {
                Value::Null | Value::Bool(_) => true,
                Value::Number(_) => !holds_secret(key) || counts_tokens(key),
                _ => !holds_secret(key),
            };
            let value = if open {
                masked_value(value, project_root)
            } else {
                HIDDEN.into()
            };
            (masked_text(key, project_root), value)
        })
        .collect()
}

fn masked_value(value: &Value, project_root: &Path) -> Value {
    match value {
        Value::String(text) => masked_text(text, project_root).into(),
        Value::Array(values) => values
            .iter()
            .map(|value| masked_value(value, project_root))
            .collect(),
        Value::Object(fields) => Value::Object(masked_fields(fields, project_root)),
        other => other.clone(),
    }
}

/// Whether a field of this name can hold a key, a token or a sign-in value.
fn holds_secret(key: &str) -> bool {
    static SECRET: OnceLock<Regex> = OnceLock::new();
    SECRET
        .get_or_init(|| {
            Regex::new(concat!(
                r"(?i)(?:password|passwd|passphrase|passcode|pwd|secret|token|credential|cookie|",
                r"authorization|bearer|(?:api|access|private|signing|encryption|auth|license)[_.-]?key|",
                r"signature|jwt|(?:^|[_.-])(?:auth|otp|pin|sig)$)",
            ))
            .expect("secret field names")
        })
        .is_match(key)
}

/// A model's tokens are counted often in a log, and a count opens nothing.
fn counts_tokens(key: &str) -> bool {
    static COUNT: OnceLock<Regex> = OnceLock::new();
    COUNT
        .get_or_init(|| {
            Regex::new(r"(?i)(?:^|[_.-])tokens(?:$|[_.-])|token[_.-]count$").expect("token counts")
        })
        .is_match(key)
}

/// `text` without what opens an account or names a person, as in a file.
pub fn shared_text(text: &str) -> String {
    masked_text(text, Path::new(""))
}

fn masked_text(text: &str, project_root: &Path) -> String {
    // Records carry JSON of other programs, where a quoted name and its value
    // hide from the rules for plain text.
    if let Ok(value @ (Value::Object(_) | Value::Array(_))) = serde_json::from_str(text) {
        return masked_value(&value, project_root).to_string();
    }
    let text = command_values(text);
    let text = gwt_core::feedback::mask_shared_text(&text, project_root);
    unnamed_values(&text)
}

/// What names a secret without `=` or `:` right before the value, and what the
/// shared rules do not name before a `:`.
fn command_values(text: &str) -> String {
    static HEADERS: OnceLock<Regex> = OnceLock::new();
    static FLAGS: OnceLock<Regex> = OnceLock::new();
    static QUERIES: OnceLock<Regex> = OnceLock::new();
    static USERS: OnceLock<Regex> = OnceLock::new();
    static SETTINGS: OnceLock<Regex> = OnceLock::new();
    let headers = HEADERS.get_or_init(|| {
        Regex::new(
            r#"(?i)\b(?P<key>(?:set-)?cookie|(?:proxy-)?authorization|x-[a-z0-9-]*(?:key|token|auth|secret|signature)[a-z0-9-]*)["']?[ \t]*[:=][^\r\n]+"#,
        )
        .expect("header values")
    });
    // The quoted value first: it can hold spaces.
    let flags = FLAGS.get_or_init(|| {
        Regex::new(concat!(
            r"(?i)(?P<key>--?[a-z0-9-]*(?:password|passwd|passphrase|secret|token|credentials?|cookie|auth|key)",
            r#")(?P<gap>[ \t]+|=)(?:"[^"\r\n]*"?|'[^'\r\n]*'?|[^\s"'-][^\s]*)"#,
        ))
        .expect("command flags")
    });
    let users = USERS.get_or_init(|| {
        Regex::new(
            r#"(?P<key>(?:^|\s)(?:-u|--user|--proxy-user)(?:[ \t]+|=)["']?[^\s:"']+:)[^\s"']+"#,
        )
        .expect("user and password")
    });
    // Settings in the way of YAML. Any key in capitals counts: `project_key`
    // names a project, `APP_KEY` opens an app.
    let settings = SETTINGS.get_or_init(|| {
        Regex::new(concat!(
            r"(?P<key>\b(?:[A-Z][A-Z0-9_]*_KEY(?:_BASE)?",
            r"|(?i:[a-z0-9_.-]*(?:pwd|passcode|[_.-](?:pass|auth|otp|pin)",
            r"|(?:signing|encryption|auth|license|master|session)[_.-]?key(?:_base)?)))",
            r#"["']?[ \t]*:[ \t]*)(?:"[^"\r\n]*"?|'[^'\r\n]*'?|[^\s,;}\]"']+)"#,
        ))
        .expect("named settings")
    });
    // Signed links open what they point at.
    let queries = QUERIES.get_or_init(|| {
        Regex::new(r#"(?i)(?P<link>\b[a-z][a-z0-9+.-]*://[^\s?#"'<>`]+)[?#][^\s"'<>`]+"#)
            .expect("link queries")
    });
    let text = headers.replace_all(text, |found: &Captures<'_>| {
        format!("{}: {HIDDEN}", &found["key"])
    });
    let text = users.replace_all(&text, format!("${{key}}{HIDDEN}"));
    let text = flags.replace_all(&text, format!("${{key}}${{gap}}{HIDDEN}"));
    let text = settings.replace_all(&text, format!("${{key}}{HIDDEN}"));
    queries
        .replace_all(&text, format!("${{link}}?{HIDDEN}"))
        .into_owned()
}

/// Long runs of mixed letters and digits are keys nobody named. Commit hashes,
/// UUIDs and code names use one case of letters, and stay readable.
fn unnamed_values(text: &str) -> String {
    static RUNS: OnceLock<Regex> = OnceLock::new();
    let runs = RUNS.get_or_init(|| Regex::new(r"[A-Za-z0-9_+=-]{24,}").expect("long runs"));
    runs.replace_all(text, |found: &Captures<'_>| {
        let run = &found[0];
        let has = |kind: fn(&char) -> bool| run.chars().any(|letter| kind(&letter));
        let key = has(char::is_ascii_uppercase)
            && has(char::is_ascii_lowercase)
            && has(char::is_ascii_digit);
        if key {
            Cow::Borrowed(HIDDEN)
        } else {
            Cow::Owned(run.to_string())
        }
    })
    .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gwt_core::logging::LogLevel;

    /// A value no reader may find, in the shape a log could carry it.
    fn secret(parts: &[&str]) -> String {
        parts.concat()
    }

    fn exported(message: &str, detail: &str, fields: Value) -> String {
        let mut entry = LogEvent::new(LogLevel::Error, "gwt::launch", message);
        entry.detail = Some(detail.to_string());
        entry.fields = fields.as_object().cloned().unwrap_or_default();
        export_text(
            &[entry],
            LogSource::Project,
            Path::new("/Users/someone/work/app"),
            UtcTimestamp::now(),
        )
    }

    #[test]
    fn a_file_holds_what_happened_and_no_project_name() {
        let text = exported(
            "The agent did not start",
            "openpty: Device not configured in /Users/someone/work/app/src/main.rs",
            json!({"exit_code": 125, "kind": "agent", "duration_ms": 1240, "ready": false,
                "commit": "8fc8bbaa3f0321e36185e8635df9f589c77e7c91",
                "session": "7c1a3e5e-31a4-4b1e-9d6f-2f3f0a9b8c7d",
                "input_tokens": 1200, "tokens_per_minute": 30, "token_count": 9}),
        );
        let lines: Vec<Value> = text
            .lines()
            .map(|line| serde_json::from_str(line).expect("one object per line"))
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["records"], 1);
        assert_eq!(lines[0]["logs"], "project");
        assert_eq!(lines[0]["gwt_version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(lines[1]["level"], "Error");
        assert_eq!(lines[1]["message"], "The agent did not start");
        assert_eq!(
            lines[1]["detail"],
            "openpty: Device not configured in src/main.rs"
        );
        let fields = &lines[1]["fields"];
        assert_eq!(fields["exit_code"], 125);
        assert_eq!(fields["ready"], false);
        assert_eq!(fields["commit"], "8fc8bbaa3f0321e36185e8635df9f589c77e7c91");
        assert_eq!(fields["session"], "7c1a3e5e-31a4-4b1e-9d6f-2f3f0a9b8c7d");
        assert_eq!(fields["input_tokens"], 1200, "a count opens nothing");
        assert_eq!(fields["tokens_per_minute"], 30);
        assert_eq!(fields["token_count"], 9);
        assert!(!text.contains("someone"), "{text}");
    }

    /// Every way a key, a token or a sign-in value reaches a record. None of
    /// the values may be in the file, wherever in the record it stood.
    #[test]
    fn no_key_token_or_sign_in_value_reaches_the_file() {
        let plain = "correct-horse-battery";
        let mixed = secret(&["wJalrXUtnFEMI", "K7MDENGbPxRfiCY", "EXAMPLEKEY9"]);
        let github = secret(&["gh", "p_", "0123456789abcdefghijABCDEFGHIJ012345"]);
        let openai = secret(&["sk", "-proj-", "abcdefghijklmnopqrstuvwx0123"]);
        let anthropic = secret(&["sk", "-ant-api03-", "abcdefghijklmnopqrstuvwx0123"]);
        let jwt = secret(&[
            "ey",
            "JhbGciOiJIUzI1NiJ9",
            ".eyJzdWIiOiIxMjM0NTY3ODkwIn0.abc-def_ghi",
        ]);
        let pem = secret(&[
            "-----BEGIN PRIVATE",
            " KEY-----\nMIIEvQIBADANBgkqh\n-----END PRIVATE",
            " KEY-----",
        ]);
        let cases = [
            (github.clone(), github.clone()),
            (openai.clone(), openai.clone()),
            (anthropic.clone(), anthropic.clone()),
            (jwt.clone(), jwt.clone()),
            (pem, "MIIEvQIBADANBgkqh".into()),
            (format!("Authorization: Bearer {plain}"), plain.into()),
            (format!("authorization: Basic {plain}"), plain.into()),
            (format!("Proxy-Authorization: Digest {plain}"), plain.into()),
            (format!("sent with bearer {plain}"), plain.into()),
            (format!("Cookie: session={plain}; theme=dark"), plain.into()),
            (format!("Set-Cookie: sid={plain}; Path=/"), plain.into()),
            (format!("x-api-key: {plain}"), plain.into()),
            (format!("X-Goog-Api-Key = {plain}"), plain.into()),
            (format!("X-Hub-Signature-256: sha256={plain}"), plain.into()),
            (format!("OPENAI_API_KEY={plain}"), plain.into()),
            (format!("export DB_PASS='{plain} two'"), plain.into()),
            (format!("AWS_SECRET_ACCESS_KEY=\"{plain}\""), plain.into()),
            (format!("password={plain}"), plain.into()),
            (format!("client_secret: {plain}"), plain.into()),
            (format!("the token is token: {plain}"), plain.into()),
            (format!("gh auth login --token {plain}"), plain.into()),
            (format!("tool --api-key={plain} run"), plain.into()),
            (format!("tool --password \"{plain} two\" run"), plain.into()),
            (format!("curl -u me:{plain} example.test"), plain.into()),
            (
                format!("curl --user 'me:{plain}' example.test"),
                plain.into(),
            ),
            (
                format!("https://me:{plain}@example.test/repo.git"),
                plain.into(),
            ),
            (
                format!("https://example.test/file?X-Amz-Signature={plain}&x=1"),
                plain.into(),
            ),
            (
                format!("https://example.test/cb?code={plain}"),
                plain.into(),
            ),
            (
                format!("https://example.test/cb#access_token={plain}"),
                plain.into(),
            ),
            (
                format!("{{\"apiKey\":\"{plain}\",\"model\":\"x\"}}"),
                plain.into(),
            ),
            (
                format!("{{\"outer\":[{{\"refresh_token\":\"{plain}\"}}]}}"),
                plain.into(),
            ),
            (
                format!("answer was {{\"password\": \"{plain}\"}}"),
                plain.into(),
            ),
            (format!("unnamed {mixed} in a line"), mixed.clone()),
            (format!("DB_PASS: {plain}"), plain.into()),
            (format!("MYSQL_PWD: \"{plain} two\""), plain.into()),
            (format!("  REDIS_AUTH: {plain}"), plain.into()),
            (format!("APP_KEY: base64:{plain}"), plain.into()),
            (format!("SECRET_KEY_BASE: {plain}"), plain.into()),
            (format!("ENCRYPTION_KEY: {plain}"), plain.into()),
            (format!("signing_key: '{plain}'"), plain.into()),
            (format!("{{db_pass: {plain}, port: 1}}"), plain.into()),
        ];
        for (carrier, value) in &cases {
            let nested = json!({ "request": { "lines": ["first", carrier] } });
            for text in [
                exported(carrier, "", Value::Null),
                exported("m", carrier, Value::Null),
                exported("m", "", json!({ "output": carrier })),
                exported("m", "", nested.clone()),
                exported("m", "", json!({ (carrier.as_str()): 1 })),
            ] {
                assert!(!text.contains(value.as_str()), "{carrier:?} left {text}");
                for line in text.lines() {
                    serde_json::from_str::<Value>(line).expect("still JSON");
                }
            }
        }
        for key in [
            "token",
            "access_token",
            "GITHUB_TOKEN",
            "apiKey",
            "api_key",
            "x-api-key",
            "password",
            "client_secret",
            "credentials",
            "cookie",
            "authorization",
            "auth",
            "private_key",
            "signature",
            "jwt",
            "otp",
            "pin",
            "hook_token",
        ] {
            for value in [
                json!(plain),
                json!([plain]),
                json!({ "value": plain }),
                json!(739201),
            ] {
                let text = exported("m", "", json!({ "nested": { key: value } }));
                assert!(
                    !text.contains(plain) && !text.contains("739201"),
                    "{key} left {text}"
                );
            }
        }
    }

    #[test]
    fn what_only_looks_like_a_secret_name_stays_readable() {
        for line in [
            "project_key: 8fc8bbaa",
            "bypass: on",
            "KEY: Enter",
            "3 pass: ok",
        ] {
            assert!(shared_text(line).contains(line), "{}", shared_text(line));
        }
    }

    #[test]
    fn a_field_that_counts_tokens_can_still_hold_one() {
        let text = exported("m", "", json!({ "tokens": "plain-value", "used": 3 }));
        assert!(!text.contains("plain-value"), "{text}");
        assert!(text.contains(r#""used":3"#));
    }

    #[test]
    fn personal_values_stay_out() {
        let text = exported(
            "mail someone@example.test failed",
            "see /home/someone/.ssh/config and C:\\Users\\someone\\gwt.log",
            json!({ "cwd": "/Users/someone/other", "home": "~someone/x" }),
        );
        assert!(!text.contains("someone"), "{text}");
    }

    #[test]
    fn a_file_name_works_on_every_system() {
        let name = file_name(UtcTimestamp::now());
        assert!(name.starts_with("gwt-diagnostics-2") && name.ends_with("Z.jsonl"));
        assert!(!name.contains(':'));
    }
}
