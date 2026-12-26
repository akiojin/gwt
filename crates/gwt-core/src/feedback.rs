//! Durable feedback intake. No GitHub or human-consent side effects live here.

use std::{
    fs::{self, File, OpenOptions},
    io,
    path::{Path, PathBuf},
    sync::OnceLock,
};

use fs2::FileExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use time::Duration;

use crate::timestamp::UtcTimestamp;

pub mod auto_report;
use auto_report::{
    AutoFeedbackRecord, AutoReason, OwnedAutoAttempt, OwnedAutoMetadata, OwnedAutoOrigin,
    OwnedAutoPhase, OwnedAutoReason, OwnedCancelResult, OwnedCleanupObservation,
    OwnedExitObservation, SafeAutoReport,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FeedbackKind {
    Bug,
    Request,
    Friction,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FeedbackInput {
    pub title: String,
    pub kind: FeedbackKind,
    pub operation: String,
    pub refusal: String,
    pub reproduction: String,
    pub workaround: Option<String>,
    #[serde(default)]
    pub body: String,
    pub error_record_id: Option<String>,
    #[serde(default)]
    pub labels: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedbackContext {
    pub project_root: PathBuf,
    pub project_hash: String,
    pub gwt_version: String,
    pub gwtd_version: String,
    pub os: String,
    pub active_agents: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FeedbackState {
    PendingApproval,
    Queued,
    Sending,
    Sent,
    Declined,
    Failed,
    Uncertain,
    Withheld,
}

/// Who wrote the free text of a report. Receipts without it are agents'.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FeedbackAuthor {
    #[default]
    Agent,
    /// The person at the GUI, who read the public text before sending it.
    User,
}

impl FeedbackAuthor {
    fn is_agent(&self) -> bool {
        *self == Self::Agent
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedbackRecord {
    pub id: String,
    pub created_at: UtcTimestamp,
    pub input: FeedbackInput,
    pub context: FeedbackContext,
    pub state: FeedbackState,
    pub issue_number: Option<u64>,
    pub issue_url: Option<String>,
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "FeedbackAuthor::is_agent")]
    pub author: FeedbackAuthor,
}

impl FeedbackRecord {
    /// A report whose one free text is `input.reproduction`, written at the
    /// GUI. Its title is the first line of the masked text (SPEC
    /// bug-report-sheet FR-003), never of the raw one: cutting the raw line
    /// could leave the start of a secret that no mask recognizes any more.
    pub fn written_by_user(
        id: String,
        input: FeedbackInput,
        context: FeedbackContext,
        created_at: UtcTimestamp,
    ) -> Self {
        let mut record = Self {
            id,
            created_at,
            input,
            context,
            state: FeedbackState::Queued,
            issue_number: None,
            issue_url: None,
            error: None,
            author: FeedbackAuthor::User,
        };
        record.input.title = record.public_snapshot().input.title;
        record
    }

    pub fn marker(&self) -> String {
        format!("<!-- gwt-feedback:{} -->", self.id)
    }

    /// Derive the immutable public preview/send payload. The stored receipt
    /// remains the complete original, including evidence hidden by these masks.
    pub fn public_snapshot(&self) -> PublicFeedback {
        let mut input = self.input.clone();
        let mut privacy = PrivacyMasks::new(self);
        for text in [
            &mut input.title,
            &mut input.operation,
            &mut input.refusal,
            &mut input.reproduction,
        ]
        .into_iter()
        .chain(input.workaround.iter_mut())
        {
            *text = privacy.text(text);
        }
        if self.author == FeedbackAuthor::User {
            input.title = headline(&input.reproduction);
        }
        // These local fields have no role in the upstream diagnostic contract.
        // Never serialize the raw context, arbitrary body, labels or ledger id.
        input.body.clear();
        input.labels.clear();
        input.error_record_id = None;
        PublicFeedback {
            id: self.id.clone(),
            input,
            gwt_version: self.context.gwt_version.clone(),
            gwtd_version: self.context.gwtd_version.clone(),
            os: self.context.os.clone(),
            author: self.author,
            removed: privacy.removed.into_iter().collect(),
        }
    }

    pub fn render_issue(&self) -> String {
        self.public_snapshot().render_issue()
    }
}

/// The first line that says something, short enough for an Issue title.
fn headline(masked: &str) -> String {
    const LIMIT: usize = 100;
    let line = masked
        .lines()
        .map(|line| line.trim().trim_start_matches(['#', '>', '-', '*', ' ']))
        .find(|line| line.chars().any(char::is_alphanumeric))
        .unwrap_or("Bug report");
    if line.chars().count() <= LIMIT {
        return line.to_owned();
    }
    let mut cut: String = line.chars().take(LIMIT - 1).collect();
    // Never leave half of a mask: it would read as the reporter's own words.
    if let Some(open) = cut.rfind('[') {
        if !cut[open..].contains(']') {
            cut.truncate(open);
        }
    }
    format!("{}…", cut.trim_end())
}

/// The only payload accepted by the public sender. Source context cannot be
/// serialized accidentally because it is absent from this transport type.
#[derive(Debug, Clone)]
pub struct PublicFeedback {
    pub id: String,
    pub input: FeedbackInput,
    pub gwt_version: String,
    pub gwtd_version: String,
    pub os: String,
    pub author: FeedbackAuthor,
    pub removed: Vec<&'static str>,
}

fn fence_for(text: &str) -> String {
    "`".repeat(
        text.split(|c| c != '`')
            .map(str::len)
            .max()
            .unwrap_or(0)
            .max(2)
            + 1,
    )
}

impl PublicFeedback {
    pub fn marker(&self) -> String {
        format!("<!-- gwt-feedback:{} -->", self.id)
    }

    pub fn render_issue(&self) -> String {
        let kind = match self.input.kind {
            FeedbackKind::Bug => "bug",
            FeedbackKind::Request => "request",
            FeedbackKind::Friction => "friction",
        };
        if self.author == FeedbackAuthor::User {
            return self.render_user_issue(kind);
        }
        let fence = fence_for(&self.input.refusal);
        let details = serde_json::to_string_pretty(&serde_json::json!({
            "kind": self.input.kind, "operation": self.input.operation,
            "environment": {
                "gwt_version": self.gwt_version,
                "gwtd_version": self.gwtd_version,
                "os": self.os,
            },
            "reproduction": self.input.reproduction,
            "workaround": self.input.workaround,
        }))
        .expect("public feedback metadata serializes");
        format!("{}\n<!-- gwt-feedback-kind:{kind} -->\n\n## Structured report\n\n```json\n{}\n```\n\n## Observed refusal (verbatim except privacy masks)\n\n{}text\n{}\n{}\n",
            self.marker(), details, fence, self.input.refusal, fence)
    }

    fn render_user_issue(&self, kind: &str) -> String {
        let block = |heading: &str, text: &str| {
            let fence = fence_for(text);
            format!("\n## {heading}\n\n{fence}text\n{text}\n{fence}\n")
        };
        let environment = serde_json::to_string_pretty(&serde_json::json!({
            "gwt_version": self.gwt_version,
            "os": self.os,
        }))
        .expect("public feedback metadata serializes");
        let mut body = format!("{}\n<!-- gwt-feedback-kind:{kind} -->\n", self.marker());
        body.push_str(&block("What happened", &self.input.reproduction));
        if !self.input.refusal.trim().is_empty() {
            body.push_str(&block("Error recorded by gwt", &self.input.refusal));
        }
        body.push_str(&format!(
            "\n## Environment\n\n```json\n{environment}\n```\n"
        ));
        body
    }

    /// Identifies the exact public title and body a person reviewed.
    pub fn digest(&self) -> String {
        hex::encode(Sha256::digest(format!(
            "{}\n\n{}",
            self.input.title,
            self.render_issue()
        )))
    }

    /// Masked characters and all characters of the diagnostic text.
    fn mask_counts(&self) -> (usize, usize) {
        let text = format!(
            "{}\n{}\n{}\n{}\n{}",
            self.input.title,
            self.input.operation,
            self.input.refusal,
            self.input.reproduction,
            self.input.workaround.as_deref().unwrap_or("")
        );
        let masks = regex::Regex::new(r"\[REDACTED(?: [A-Z]+)?\]|\*\*\*redacted\*\*\*")
            .expect("privacy masks");
        let masked: usize = masks
            .find_iter(&text)
            .map(|m| m.as_str().chars().count())
            .sum();
        (masked, text.chars().count().max(1))
    }

    /// How much of the diagnostic text the masks replaced, in percent.
    pub fn masked_percent(&self) -> usize {
        let (masked, total) = self.mask_counts();
        masked * 100 / total
    }

    pub fn may_be_unreadable(&self) -> bool {
        let (masked, total) = self.mask_counts();
        masked * 2 > total
    }

    pub fn privacy_summary(&self) -> String {
        let percent = self.masked_percent();
        format!("Removed items: local metadata and unstructured context{}\nPrivacy masks: {percent}% of diagnostic text.{}\nUnknown project-specific names may remain; review the complete report before sending.",
            if self.removed.is_empty() { String::new() } else { format!(", {}", self.removed.join(", ")) },
            if self.may_be_unreadable() { " The report may be unreadable because more than half is masked." } else { "" })
    }
}

struct PrivacyMasks {
    identifiers: Vec<String>,
    root: String,
    removed: std::collections::BTreeSet<&'static str>,
}

impl PrivacyMasks {
    fn new(record: &FeedbackRecord) -> Self {
        let root = &record.context.project_root;
        let mut identifiers = vec![record.context.project_hash.clone()];
        if let Some(name) = root.file_name().and_then(|s| s.to_str()) {
            identifiers.push(name.into());
        }
        if let Some(origin) = crate::repo_hash::repository_local_origin(root) {
            let parts: Vec<_> = origin
                .trim_end_matches('/')
                .trim_end_matches(".git")
                .rsplit(['/', ':'])
                .take(2)
                .collect();
            identifiers.extend(parts.into_iter().map(str::to_owned));
        }
        let dot_git = root.join(".git");
        let git_dir = if dot_git.is_dir() {
            dot_git
        } else {
            fs::read_to_string(&dot_git)
                .ok()
                .and_then(|s| {
                    s.trim()
                        .strip_prefix("gitdir:")
                        .map(str::trim)
                        .map(PathBuf::from)
                })
                .map(|p| if p.is_absolute() { p } else { root.join(p) })
                .unwrap_or_default()
        };
        if let Ok(head) = fs::read_to_string(git_dir.join("HEAD")) {
            if let Some(branch) = head.trim().strip_prefix("ref: refs/heads/") {
                identifiers.push(branch.into());
            }
        }
        identifiers
            .retain(|s| !s.is_empty() && !matches!(s.as_str(), "gwt" | "akiojin" | "github.com"));
        identifiers.sort_by_key(|s| std::cmp::Reverse(s.len()));
        identifiers.dedup();
        Self {
            identifiers,
            root: root.to_string_lossy().into_owned(),
            removed: Default::default(),
        }
    }

    fn text(&mut self, text: &str) -> String {
        use pulldown_cmark::{CodeBlockKind, Event, Parser, Tag};
        use regex::Regex;
        let mut masked = String::new();
        let mut copied = 0;
        for (event, range) in Parser::new(text).into_offset_iter() {
            // Preserve diagnostic literals such as `workspace.update`, status
            // codes and CLI flags. Only source-shaped spans are code masks.
            let source = match &event {
                Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(language)))
                    if !language.is_empty()
                        && !matches!(
                            language.as_ref(),
                            "text" | "log" | "console" | "json" | "sh" | "bash" | "shell"
                        ) =>
                {
                    true
                }
                Event::Start(Tag::CodeBlock(_)) | Event::Code(_) => {
                    looks_like_source(&text[range.clone()])
                }
                _ => false,
            };
            if source && range.start >= copied {
                masked.push_str(&text[copied..range.start]);
                masked.push_str("[REDACTED CODE]");
                masked.extend(
                    text[range.clone()]
                        .chars()
                        .filter(|c| matches!(c, '\r' | '\n')),
                );
                copied = range.end;
                self.removed.insert("source code");
            }
        }
        masked.push_str(&text[copied..]);
        if !self.root.is_empty() && masked.contains(&self.root) {
            masked = masked.replace(&self.root, "[REDACTED PATH]");
            self.removed.insert("file paths");
        }
        for identifier in &self.identifiers {
            let boundary = |c: Option<char>| {
                if c.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                    r"\b"
                } else {
                    ""
                }
            };
            let pattern = Regex::new(&format!(
                "(?i){}{}{}",
                boundary(identifier.chars().next()),
                regex::escape(identifier),
                boundary(identifier.chars().last())
            ))
            .expect("source identifier");
            if pattern.is_match(&masked) {
                masked = pattern
                    .replace_all(&masked, "[REDACTED PROJECT]")
                    .into_owned();
                self.removed.insert("project and repository identifiers");
            }
        }
        static REFS: OnceLock<Regex> = OnceLock::new();
        let refs = REFS.get_or_init(|| Regex::new(r"(?i)\b(?:commit|sha|head(?: stayed at)?)[ \t:=]+[0-9a-f]{7,64}\b|\b[0-9a-f]{40,64}\b|(?:\b(?:issue|pr)[ \t]*|#)#?[0-9]+\b|\b(?:branch|ref)[ \t:=]+[^\s,;`]+" ).expect("source references"));
        if refs.is_match(&masked) {
            masked = refs
                .replace_all(&masked, |c: &regex::Captures<'_>| {
                    if c[0].chars().all(|c| c.is_ascii_digit()) {
                        c[0].to_owned()
                    } else {
                        "[REDACTED REFERENCE]".into()
                    }
                })
                .into_owned();
            self.removed
                .insert("commit hashes, branches and issue references");
        }
        let masked = mask_environment(&masked, &mut self.removed);
        let masked = mask_personal_values(masked, &mut self.removed);
        static BEARER: OnceLock<Regex> = OnceLock::new();
        let bearer =
            BEARER.get_or_init(|| Regex::new(r"(?i)\bBearer[ \t]+[^\s]+").expect("bearer values"));
        static PATHS: OnceLock<Regex> = OnceLock::new();
        let paths = PATHS.get_or_init(|| {
            Regex::new(r#"(?x)["'](?:[A-Za-z]:[\\/]|\\\\|~[\\/]|\.{0,2}/|[\p{L}\p{N}_.-]+[\\/])[^"'\r\n]*["']|[A-Za-z][A-Za-z0-9+.-]*://[^\s<>"'`]+|(?:[A-Za-z]:[\\/]|\\\\|~[\\/]|\.{0,2}/|[\p{L}\p{N}_.-]+[\\/])[^\s<>"'`]*"#).expect("private paths")
        });
        let mut public = String::new();
        for line in masked.split_inclusive(['\r', '\n']) {
            let content_len = line.trim_end_matches(['\r', '\n']).len();
            let (content, ending) = line.split_at(content_len);
            let content = bearer.replace_all(content, "[REDACTED]");
            let hidden = crate::error_ledger::redact_credentials(&content);
            if hidden != content {
                self.removed.insert("credentials");
            }
            if paths.is_match(&hidden) {
                self.removed.insert("file paths and branch paths");
            }
            public.push_str(&paths.replace_all(&hidden, "[REDACTED PATH]"));
            public.push_str(ending);
        }
        public
    }
}

/// Hide credentials and personal values in text that goes to the project's own
/// GitHub Discussions.
///
/// Unlike a feedback report this text stays in the repository it is about, so
/// Issue numbers, branches, relative paths and source stay readable. What the
/// repository's readers must not see is masked: credentials, environment
/// values, mail addresses and paths that carry a person's folder name.
pub fn mask_shared_text(text: &str, project_root: &Path) -> String {
    use regex::Regex;
    static PRIVATE_PATHS: OnceLock<Regex> = OnceLock::new();
    static ENVIRONMENT: OnceLock<Regex> = OnceLock::new();
    static BEARER: OnceLock<Regex> = OnceLock::new();
    let private_paths = PRIVATE_PATHS.get_or_init(|| {
        Regex::new(concat!(
            r"(?P<before>^|[^\p{L}\p{N}_./~-])(?:file://)?",
            r"(?:[A-Za-z]:[\\/]+Users[\\/]+",
            r"|\\\\[\p{L}\p{N}_.$-]+\\",
            r"|/(?:Users|home|Volumes|private|root|var/folders)/",
            r"|~[\p{L}\p{N}_.-]*/)",
            r#"[^\s<>"'`|)\],;]*"#,
        ))
        .expect("private paths")
    });
    // `timeout = 30` is a finding, `API_PASS=x` and `password=x` are not.
    let environment = ENVIRONMENT.get_or_init(|| {
        Regex::new(concat!(
            r"(?P<key>\b(?:[A-Z][A-Z0-9]*(?:_[A-Z0-9]+)+",
            r"|(?i:[a-z0-9_.-]*(?:password|passwd|passphrase|secret|token|pwd|api[_-]?key)))",
            r"[ \t]*=[ \t]*)",
            r#"(?:"(?:\\.|[^"\\\r\n])*"?|'[^'\r\n]*'?|[^\s,;`]+)"#,
        ))
        .expect("environment values")
    });
    let bearer =
        BEARER.get_or_init(|| Regex::new(r"(?i)\bBearer[ \t]+[^\s]+").expect("bearer values"));

    let mut masked = text.to_string();
    let root = project_root.to_string_lossy();
    let root = root.trim_end_matches(['/', '\\']);
    if !root.is_empty() {
        masked = masked
            .replace(&format!("{root}/"), "")
            .replace(&format!("{root}\\"), "");
    }
    let masked = environment.replace_all(&masked, "${key}[REDACTED]");
    let masked = mask_personal_values(masked.into_owned(), &mut Default::default());
    let masked = bearer.replace_all(&masked, "[REDACTED]");
    let masked = crate::error_ledger::redact_credentials(&masked);
    private_paths
        .replace_all(&masked, "${before}[REDACTED PATH]")
        .into_owned()
}

/// Values that only published text has to hide. Local diagnostics keep them, so
/// they do not belong to the shared credential redaction.
fn mask_personal_values(
    text: String,
    removed: &mut std::collections::BTreeSet<&'static str>,
) -> String {
    use regex::{Captures, Regex};
    static PRIVATE_KEYS: OnceLock<Regex> = OnceLock::new();
    static NAMED_SECRETS: OnceLock<Regex> = OnceLock::new();
    static MAIL: OnceLock<Regex> = OnceLock::new();
    let private_keys = PRIVATE_KEYS.get_or_init(|| {
        Regex::new(
            r"(?s)-----BEGIN [A-Z ]*PRIVATE KEY-----.*?(?:-----END [A-Z ]*PRIVATE KEY-----|\z)",
        )
        .expect("private key blocks")
    });
    let named_secrets = NAMED_SECRETS.get_or_init(|| {
        Regex::new(r#"(?i)(?P<key>\b[A-Z0-9_.-]*(?:password|passwd|passphrase|secret|token|credentials?|(?:api|access|private)[_-]?key)["']?[ \t]*:[ \t]*)(?:"(?:\\.|[^"\\\r\n])*"?|'[^'\r\n]*'?|[^\s,;}\]]+)"#)
            .expect("named secret values")
    });
    let mail = MAIL.get_or_init(|| {
        Regex::new(r"[\p{L}\p{N}._%+-]+@[\p{L}\p{N}-]+(?:\.[\p{L}\p{N}-]+)*\.\p{L}{2,}\b")
            .expect("mail addresses")
    });
    let mut text = text;
    if private_keys.is_match(&text) {
        removed.insert("credentials");
        text = private_keys
            .replace_all(&text, |c: &Captures<'_>| {
                let breaks: String = c[0].chars().filter(|c| matches!(c, '\r' | '\n')).collect();
                format!("[REDACTED]{breaks}")
            })
            .into_owned();
    }
    if named_secrets.is_match(&text) {
        removed.insert("credentials");
        text = named_secrets
            .replace_all(&text, "${key}[REDACTED]")
            .into_owned();
    }
    if mail.is_match(&text) {
        removed.insert("mail addresses");
        text = mail.replace_all(&text, "[REDACTED MAIL]").into_owned();
    }
    text
}

fn mask_environment(text: &str, removed: &mut std::collections::BTreeSet<&'static str>) -> String {
    use regex::Regex;
    static ENVIRONMENT: OnceLock<Regex> = OnceLock::new();
    let environment = ENVIRONMENT.get_or_init(|| {
            Regex::new(r#"(?P<key>\b[A-Za-z_][A-Za-z0-9_]*[ \t]*=[ \t]*|["'][A-Z_][A-Z0-9_]*["'][ \t]*:\s*)(?P<value>(?:"(?:\\[\s\S]|[^"\\])*"?|'[^']*'?|(?:\\(?:\r\n|[\s\S])?|[^"'\\\r\n])+)+)"#).expect("environment values")
        });
    let mut public = String::new();
    let mut rest = text;
    while let Some(c) = environment.captures(rest) {
        let span = c.get(0).expect("whole assignment");
        public.push_str(&rest[..span.start()]);
        let key = c["key"].trim().trim_end_matches('=').trim();
        let value = c.name("value").expect("assignment value");
        let token_len = value
            .as_str()
            .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-' | ':')))
            .unwrap_or(value.as_str().len());
        if diagnostic_key(key) && token_len > 0 {
            public.push_str(&rest[span.start()..value.start() + token_len]);
            rest = &rest[value.start() + token_len..];
            continue;
        }
        removed.insert("environment values");
        if matches!(key, "project_hash" | "project_root" | "active_agents") {
            public.push_str("[REDACTED PROJECT]");
        } else {
            public.push_str(&c["key"]);
            public.push_str("[REDACTED]");
        }
        public.extend(value.as_str().chars().filter(|c| matches!(c, '\r' | '\n')));
        rest = &rest[span.end()..];
    }
    public.push_str(rest);
    public
}

fn diagnostic_key(key: &str) -> bool {
    matches!(
        key,
        "http_status"
            | "exit_code"
            | "code"
            | "reason"
            | "status"
            | "state"
            | "operation"
            | "launch_route"
            | "binding_state"
            | "diagnostic_reason"
            | "bridge_reason"
            | "schema_version"
            | "execution_id"
            | "generation_id"
            | "request_id"
            | "timeout_ns"
            | "timeout_ms"
            | "retry_after_ms"
            | "timestamp"
    )
}

fn looks_like_source(text: &str) -> bool {
    let assignment = text.lines().any(|line| {
        line.split_once('=').is_some_and(|(key, _)| {
            let key = key.trim().trim_start_matches('`').trim();
            !key.is_empty()
                && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                && !diagnostic_key(key)
        })
    });
    assignment
        || text.contains("()")
        || text.contains("=>")
        || text.contains("{\n")
        || text.contains("{\r\n")
        || text.lines().any(|line| {
            [
                "fn ",
                "pub fn ",
                "function ",
                "const ",
                "let ",
                "class ",
                "def ",
                "import ",
            ]
            .iter()
            .any(|prefix| line.trim_start().starts_with(prefix))
        })
}

/// Unknown identities also require approval. Global/user configuration never
/// grants the upstream exemption, even when it rewrites a foreign origin.
pub fn requires_approval(project_root: &Path) -> bool {
    let Some(origin) = crate::repo_hash::repository_local_origin(project_root) else {
        return true;
    };
    // Consent authority accepts only canonical upstream clone forms. The
    // general repository-hash normalizer is intentionally more permissive.
    let origin = origin.trim().trim_end_matches('/').to_ascii_lowercase();
    let origin = origin.strip_suffix(".git").unwrap_or(&origin);
    !matches!(
        origin,
        "https://github.com/akiojin/gwt"
            | "ssh://git@github.com/akiojin/gwt"
            | "git@github.com:akiojin/gwt"
    )
}

pub struct FeedbackStore {
    root: PathBuf,
}

/// What became of a report that was sent, as GitHub said it when it was last
/// asked (SPEC bug-report-sheet FR-017).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedbackOutcome {
    pub stage: FeedbackStage,
    /// The Issue the developers work on for this report.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<u64>,
    /// The version that a change for this report went into.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub checked_at: UtcTimestamp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FeedbackStage {
    /// Nobody has taken it up yet.
    Open,
    /// The developers have a task for it.
    Working,
    /// That task is done, and no release holds it yet.
    Finished,
    /// A published version holds a change for it.
    Released,
    /// It was closed, and no release was recorded on it.
    Closed,
}

pub enum StoredFeedback {
    Manual(Box<FeedbackRecord>),
    Auto(AutoFeedbackRecord),
}

impl StoredFeedback {
    fn created_at(&self) -> UtcTimestamp {
        match self {
            Self::Manual(record) => record.created_at,
            Self::Auto(record) => record.created_at,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Receipt {
    id: String,
    created_at: UtcTimestamp,
}

impl FeedbackStore {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn path(&self, id: &str) -> io::Result<PathBuf> {
        uuid::Uuid::parse_str(id).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidInput, "invalid feedback request id")
        })?;
        Ok(self.root.join(format!("{id}.json")))
    }

    pub fn read(&self, id: &str) -> io::Result<FeedbackRecord> {
        let record: FeedbackRecord = serde_json::from_slice(&fs::read(self.path(id)?)?)?;
        if record.id != id {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "feedback receipt identity mismatch",
            ));
        }
        Ok(record)
    }

    /// A tag is never interpreted as a legacy raw receipt, even if invalid.
    pub fn read_entry(&self, id: &str) -> io::Result<StoredFeedback> {
        let bytes = fs::read(self.path(id)?)?;
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid feedback receipt");
        let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        if value.get("mode").is_some() {
            let record: AutoFeedbackRecord =
                serde_json::from_value(value).map_err(|_| invalid())?;
            if record.snapshot.id() != id || !record.valid_owned() {
                return Err(invalid());
            }
            Ok(StoredFeedback::Auto(record))
        } else {
            let record: FeedbackRecord = serde_json::from_value(value).map_err(|_| invalid())?;
            if record.id != id {
                return Err(invalid());
            }
            Ok(StoredFeedback::Manual(Box::new(record)))
        }
    }

    pub fn read_auto(&self, id: &str) -> io::Result<AutoFeedbackRecord> {
        match self.read_entry(id)? {
            StoredFeedback::Auto(record) => Ok(record),
            StoredFeedback::Manual(_) => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "not an automatic feedback receipt",
            )),
        }
    }

    pub fn save_auto(&self, record: &AutoFeedbackRecord) -> io::Result<()> {
        fs::create_dir_all(&self.root)?;
        let _gate = self.dispatch_lock(&record.snapshot.id())?;
        // A legacy caller may have read before a new owner registered. Never
        // permit an unconditional whole-record write to erase owned metadata.
        if record.owned.is_some()
            || (self.path(&record.snapshot.id())?.exists()
                && self.read_auto(&record.snapshot.id())?.owned.is_some())
        {
            return Err(owned_error());
        }
        self.write_auto(record)
    }

    fn write_auto(&self, record: &AutoFeedbackRecord) -> io::Result<()> {
        if !record.valid_owned() {
            return Err(owned_error());
        }
        fs::create_dir_all(&self.root)?;
        durable_write(
            &self.path(&record.snapshot.id())?,
            &serde_json::to_vec_pretty(record)?,
        )
    }

    pub fn submit_auto(
        &self,
        report: SafeAutoReport,
        now: UtcTimestamp,
    ) -> io::Result<(AutoFeedbackRecord, bool)> {
        self.submit_auto_intake(report, now, None, false)
    }

    /// Unavailable authority permits safe local storage, never a sender. Set
    /// the initial state inside the intake lock, before any reader sees it.
    pub fn submit_auto_withheld(
        &self,
        report: SafeAutoReport,
        now: UtcTimestamp,
        reason: AutoReason,
    ) -> io::Result<(AutoFeedbackRecord, bool)> {
        self.submit_auto_intake(report, now, Some(reason), false)
    }

    /// Select the owned format only for a newly created receipt. A deduplicated
    /// legacy receipt is returned unchanged and is never promoted in place.
    pub fn submit_owned_auto(
        &self,
        report: SafeAutoReport,
        now: UtcTimestamp,
    ) -> io::Result<(AutoFeedbackRecord, bool)> {
        self.submit_auto_intake(report, now, None, true)
    }

    pub fn submit_owned_auto_withheld(
        &self,
        report: SafeAutoReport,
        now: UtcTimestamp,
        reason: AutoReason,
    ) -> io::Result<(AutoFeedbackRecord, bool)> {
        self.submit_auto_intake(report, now, Some(reason), true)
    }

    fn submit_auto_intake(
        &self,
        report: SafeAutoReport,
        now: UtcTimestamp,
        withheld: Option<AutoReason>,
        owned: bool,
    ) -> io::Result<(AutoFeedbackRecord, bool)> {
        fs::create_dir_all(self.root.join("fingerprints"))?;
        let lock = self.open_lock("intake")?;
        lock.lock_exclusive()?;
        // No raw fields, source identity, clock or request id enters this key.
        let fingerprint = hex::encode(Sha256::digest(serde_json::to_vec(&report)?));
        let index = self
            .root
            .join("fingerprints")
            .join(format!("auto-{fingerprint}.json"));
        if index.exists() {
            let receipt: Receipt = serde_json::from_slice(&fs::read(&index)?).map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid automatic feedback index",
                )
            })?;
            // Auto snapshots remain deduplicated in every terminal/uncertain
            // state. Only explicit retry can restart a known failed attempt.
            return Ok((self.read_auto(&receipt.id)?, false));
        }
        let mut record = AutoFeedbackRecord::new(report, now);
        if owned {
            record.owned = Some(OwnedAutoMetadata::pending());
        }
        if let Some(reason) = withheld {
            record.state = FeedbackState::Withheld;
            record.error = Some(reason);
        }
        let _gate = self.dispatch_lock(&record.snapshot.id())?;
        self.write_auto(&record)?;
        durable_write(
            &index,
            &serde_json::to_vec(&Receipt {
                id: record.snapshot.id(),
                created_at: now,
            })?,
        )?;
        Ok((record, true))
    }

    /// The supervisor retains this lock for the complete attempt lifetime.
    pub fn try_owner_lock(&self, id: &str) -> io::Result<File> {
        self.path(id)?;
        let lock = self.open_lock(&format!("{id}.owner"))?;
        lock.try_lock_exclusive()?;
        Ok(lock)
    }

    /// Caller already owns the owner lock. Sender admission precedes the short
    /// dispatch gate, so an existing legacy sender cannot be adopted or raced.
    /// `authorize` must be bounded local policy/liveness/deadline checks only.
    pub fn begin_owned_attempt(
        &self,
        id: &str,
        attempt_id: uuid::Uuid,
        authorize: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<AutoFeedbackRecord> {
        let _sender = self.try_sender_lock(id)?;
        self.auto_transaction(id, |record| {
            if attempt_id.is_nil()
                || record.state != FeedbackState::Queued
                || !record.snapshot.report().sendable()
                || record
                    .owned
                    .as_ref()
                    .ok_or_else(owned_error)?
                    .attempt
                    .is_some()
            {
                return Err(owned_error());
            }
            authorize()?;
            record.owned.as_mut().ok_or_else(owned_error)?.attempt = Some(OwnedAutoAttempt {
                id: attempt_id,
                origin: OwnedAutoOrigin::InheritedCliEnvironment,
                phase: OwnedAutoPhase::PreDispatch,
                exit: OwnedExitObservation::Unknown,
                cleanup: OwnedCleanupObservation::Unknown,
                reason: None,
            });
            record.state = FeedbackState::Sending;
            record.error = None;
            Ok(())
        })
        .map(|(record, ())| record)
    }

    /// Linearizes permission to start auth or another remote read. No network
    /// operation, upstream-lock wait, process discovery or exit wait runs here.
    pub fn check_owned_attempt(
        &self,
        id: &str,
        attempt_id: uuid::Uuid,
        authorize: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<AutoFeedbackRecord> {
        self.auto_transaction(id, |record| {
            let attempt = owned_attempt(record, attempt_id)?;
            if attempt.phase != OwnedAutoPhase::PreDispatch
                || attempt.exit != OwnedExitObservation::Unknown
                || attempt.cleanup != OwnedCleanupObservation::Unknown
                || record.state != FeedbackState::Sending
            {
                return Err(owned_error());
            }
            authorize()
        })
        .map(|(record, ())| record)
    }

    /// Cancellation never waits for the sender lock. Acceptance is returned
    /// only after the durable PreDispatch -> CancelAccepted transition.
    pub fn cancel_owned_attempt(
        &self,
        id: &str,
        attempt_id: uuid::Uuid,
        reason: OwnedAutoReason,
    ) -> io::Result<OwnedCancelResult> {
        self.auto_transaction(id, |record| {
            owned_attempt(record, attempt_id)?;
            if matches!(record.state, FeedbackState::Sent | FeedbackState::Uncertain) {
                return Ok(OwnedCancelResult::TooLateOrUnknown);
            }
            let attempt = owned_attempt(record, attempt_id)?;
            match attempt.phase {
                OwnedAutoPhase::PreDispatch => {
                    attempt.phase = OwnedAutoPhase::CancelAccepted;
                    attempt.reason.get_or_insert(reason);
                    if record.state != FeedbackState::Sent {
                        record.state = FeedbackState::Failed;
                        record.error = Some(AutoReason::PreSubmitFailed);
                    }
                    Ok(OwnedCancelResult::Accepted)
                }
                // A prior rename may be visible even when its durability
                // barrier failed. Re-reading it is not a new acceptance witness.
                OwnedAutoPhase::CancelAccepted => Ok(OwnedCancelResult::TooLateOrUnknown),
                OwnedAutoPhase::DispatchCommitted => {
                    attempt.reason.get_or_insert(reason);
                    if record.state != FeedbackState::Sent {
                        record.state = FeedbackState::Uncertain;
                        record.error = Some(AutoReason::RemoteOutcomeUnknown);
                    }
                    Ok(OwnedCancelResult::TooLateOrUnknown)
                }
            }
        })
        .map(|(_, result)| result)
    }

    /// The caller may enter one Issue/Comment mutation only after this durable
    /// commit succeeds. It must release the gate before performing HTTP.
    pub fn commit_owned_attempt(
        &self,
        id: &str,
        attempt_id: uuid::Uuid,
        authorize: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<AutoFeedbackRecord> {
        self.auto_transaction(id, |record| {
            let attempt = owned_attempt(record, attempt_id)?;
            if attempt.phase != OwnedAutoPhase::PreDispatch
                || attempt.exit != OwnedExitObservation::Unknown
                || attempt.cleanup != OwnedCleanupObservation::Unknown
                || record.state != FeedbackState::Sending
            {
                return Err(owned_error());
            }
            authorize()?;
            owned_attempt(record, attempt_id)?.phase = OwnedAutoPhase::DispatchCommitted;
            Ok(())
        })
        .map(|(record, ())| record)
    }

    /// A verified remote fact is independent of local cancellation and cleanup.
    /// Once committed, every unresolved failure stays uncertain and nonretryable.
    pub fn finish_owned_attempt(
        &self,
        id: &str,
        attempt_id: uuid::Uuid,
        outcome: Result<u64, AutoReason>,
    ) -> io::Result<AutoFeedbackRecord> {
        self.auto_transaction(id, |record| {
            let phase = owned_attempt(record, attempt_id)?.phase;
            if record.state == FeedbackState::Sent {
                return Ok(());
            }
            match outcome {
                Ok(number) => {
                    record.state = FeedbackState::Sent;
                    record.issue_number = Some(number);
                    record.error = None;
                }
                Err(reason) => {
                    if record.state == FeedbackState::Uncertain {
                        return Ok(());
                    }
                    record.state = if phase == OwnedAutoPhase::DispatchCommitted
                        || matches!(
                            reason,
                            AutoReason::RemoteOutcomeUnknown | AutoReason::SenderInterrupted
                        ) {
                        FeedbackState::Uncertain
                    } else if matches!(
                        reason,
                        AutoReason::PolicyUnavailable
                            | AutoReason::PolicyRevoked
                            | AutoReason::InsufficientInformation
                    ) {
                        FeedbackState::Withheld
                    } else {
                        FeedbackState::Failed
                    };
                    record.error = Some(reason);
                    if phase == OwnedAutoPhase::PreDispatch {
                        owned_attempt(record, attempt_id)?.phase = OwnedAutoPhase::CancelAccepted;
                    }
                }
            }
            Ok(())
        })
        .map(|(record, ())| record)
    }

    /// Only the exact Child/Job owner supplies these observations. Handle close
    /// or lock disappearance is not an observation, and facts never regress.
    pub fn observe_owned_exit(
        &self,
        id: &str,
        attempt_id: uuid::Uuid,
        exit: OwnedExitObservation,
        cleanup: OwnedCleanupObservation,
        reason: Option<OwnedAutoReason>,
    ) -> io::Result<AutoFeedbackRecord> {
        self.auto_transaction(id, |record| {
            let attempt = owned_attempt(record, attempt_id)?;
            if (attempt.exit != OwnedExitObservation::Unknown && attempt.exit != exit)
                || (attempt.cleanup == OwnedCleanupObservation::Confirmed
                    && cleanup != OwnedCleanupObservation::Confirmed)
                || (cleanup == OwnedCleanupObservation::Confirmed
                    && exit == OwnedExitObservation::Unknown)
                || (exit == OwnedExitObservation::NotStarted
                    && attempt.phase == OwnedAutoPhase::DispatchCommitted)
            {
                return Err(owned_error());
            }
            attempt.exit = exit;
            attempt.cleanup = cleanup;
            if reason.is_some() {
                attempt.reason = reason;
            }
            if record.state != FeedbackState::Sent
                && matches!(
                    reason,
                    Some(OwnedAutoReason::ExitDeadline | OwnedAutoReason::CleanupUnobserved)
                )
                && (exit == OwnedExitObservation::Unknown
                    || cleanup == OwnedCleanupObservation::Unknown)
            {
                record.state = FeedbackState::Uncertain;
                record.error = Some(AutoReason::SenderInterrupted);
            }
            Ok(())
        })
        .map(|(record, ())| record)
    }

    pub fn retry_owned_auto(
        &self,
        id: &str,
        authorize: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<AutoFeedbackRecord> {
        let _owner = self.try_owner_lock(id)?;
        let _sender = self.try_sender_lock(id)?;
        self.auto_transaction(id, |record| {
            if !matches!(
                record.state,
                FeedbackState::Failed | FeedbackState::Withheld
            ) {
                return Err(owned_error());
            }
            let owned = record.owned.as_ref().ok_or_else(owned_error)?;
            if let Some(attempt) = &owned.attempt {
                if attempt.cleanup != OwnedCleanupObservation::Confirmed
                    || !(attempt.exit == OwnedExitObservation::NotStarted
                        || (attempt.phase == OwnedAutoPhase::CancelAccepted
                            && attempt.exit == OwnedExitObservation::Confirmed))
                {
                    return Err(owned_error());
                }
            }
            if !record.snapshot.report().sendable() {
                return Err(owned_error());
            }
            authorize()?;
            record.owned.as_mut().ok_or_else(owned_error)?.attempt = None;
            record.state = FeedbackState::Queued;
            record.error = None;
            Ok(())
        })
        .map(|(record, ())| record)
    }

    /// Losing a lock owner is not proof of child exit. Fence a late startup
    /// without changing attempt identity or inventing cleanup observations.
    pub fn reconcile_owned_auto(&self, id: &str) -> io::Result<AutoFeedbackRecord> {
        let _owner = match self.try_owner_lock(id) {
            Ok(lock) => lock,
            Err(error) if lock_busy(&error) => return self.read_auto(id),
            Err(error) => return Err(error),
        };
        let _sender = match self.try_sender_lock(id) {
            Ok(lock) => lock,
            Err(error) if lock_busy(&error) => return self.read_auto(id),
            Err(error) => return Err(error),
        };
        self.auto_transaction(id, |record| {
            let owned = record.owned.as_mut().ok_or_else(owned_error)?;
            let cleanup_unknown = owned.attempt.as_ref().is_some_and(|attempt| {
                attempt.exit == OwnedExitObservation::Unknown
                    || attempt.cleanup == OwnedCleanupObservation::Unknown
            });
            if matches!(record.state, FeedbackState::Queued | FeedbackState::Sending)
                || (matches!(
                    record.state,
                    FeedbackState::Failed | FeedbackState::Withheld
                ) && cleanup_unknown)
            {
                record.state = FeedbackState::Uncertain;
                record.error = Some(AutoReason::SenderInterrupted);
                if let Some(attempt) = &mut owned.attempt {
                    attempt
                        .reason
                        .get_or_insert(OwnedAutoReason::OwnerUnavailable);
                }
            }
            Ok(())
        })
        .map(|(record, ())| record)
    }

    fn dispatch_lock(&self, id: &str) -> io::Result<File> {
        self.path(id)?;
        let lock = self.open_lock(&format!("{id}.dispatch"))?;
        lock.lock_exclusive()?;
        Ok(lock)
    }

    fn auto_transaction<T>(
        &self,
        id: &str,
        change: impl FnOnce(&mut AutoFeedbackRecord) -> io::Result<T>,
    ) -> io::Result<(AutoFeedbackRecord, T)> {
        let _gate = self.dispatch_lock(id)?;
        let mut record = self.read_auto(id)?;
        let original = record.clone();
        let result = change(&mut record)?;
        if record != original {
            self.write_auto(&record)?;
        }
        Ok((record, result))
    }

    pub fn save(&self, record: &FeedbackRecord) -> io::Result<()> {
        fs::create_dir_all(&self.root)?;
        let path = self.path(&record.id)?;
        durable_write(&path, &serde_json::to_vec_pretty(record)?)
    }

    /// Intake holds only a short filesystem lock, never a human/network wait.
    /// Repeats return their existing receipt without starting another sender.
    pub fn submit(
        &self,
        input: FeedbackInput,
        context: FeedbackContext,
        now: UtcTimestamp,
    ) -> io::Result<(FeedbackRecord, bool)> {
        if input.title.trim().is_empty()
            || input.operation.trim().is_empty()
            || input.reproduction.trim().is_empty()
        {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "feedback requires title, operation, and reproduction (use unconfirmed when unknown)"));
        }
        fs::create_dir_all(self.root.join("fingerprints"))?;
        let lock = self.open_lock("intake")?;
        lock.lock_exclusive()?;
        let fingerprint = hex::encode(Sha256::digest(serde_json::to_vec(&(
            &input.kind,
            input.title.to_lowercase(),
            &input.operation,
            &input.refusal,
            &input.reproduction,
            &input.workaround,
            &input.body,
            &input.error_record_id,
            &input.labels,
            &context,
        ))?));
        let index = self
            .root
            .join("fingerprints")
            .join(format!("{fingerprint}.json"));
        if index.exists() {
            let receipt: Receipt = serde_json::from_slice(&fs::read(&index)?)?;
            if now.signed_duration_since(receipt.created_at) < Duration::hours(1) {
                return Ok((self.read(&receipt.id)?, false));
            }
        }
        let state = if requires_approval(&context.project_root) {
            FeedbackState::PendingApproval
        } else {
            FeedbackState::Queued
        };
        let record = FeedbackRecord {
            id: uuid::Uuid::new_v4().to_string(),
            created_at: now,
            input,
            context,
            state,
            issue_number: None,
            issue_url: None,
            error: None,
            author: FeedbackAuthor::Agent,
        };
        self.save(&record)?;
        durable_write(
            &index,
            &serde_json::to_vec(&Receipt {
                id: record.id.clone(),
                created_at: now,
            })?,
        )?;
        Ok((record, true))
    }

    /// Store a report its author reviewed. The id was chosen with the review,
    /// so pressing Send twice finds the first receipt instead of a new one.
    pub fn submit_reviewed(&self, record: FeedbackRecord) -> io::Result<(FeedbackRecord, bool)> {
        fs::create_dir_all(&self.root)?;
        let lock = self.open_lock("intake")?;
        lock.lock_exclusive()?;
        if self.path(&record.id)?.exists() {
            return Ok((self.read(&record.id)?, false));
        }
        self.save(&record)?;
        Ok((record, true))
    }

    /// The newest receipts first. A receipt that cannot be read is left out:
    /// it is never deleted, and one damaged file must not hide the others.
    pub fn list(&self, limit: usize) -> io::Result<Vec<StoredFeedback>> {
        let files = match fs::read_dir(&self.root) {
            Ok(files) => files,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let mut entries: Vec<_> = files
            .filter_map(Result::ok)
            .filter_map(|file| {
                let name = file.file_name();
                self.read_entry(name.to_str()?.strip_suffix(".json")?).ok()
            })
            .collect();
        entries.sort_by_key(|entry| std::cmp::Reverse(entry.created_at()));
        entries.truncate(limit);
        Ok(entries)
    }

    fn outcomes_path(&self) -> PathBuf {
        self.root.join("outcomes.json")
    }

    /// By report. Kept beside the receipts, which stay as they were sent.
    pub fn outcomes(&self) -> io::Result<std::collections::BTreeMap<String, FeedbackOutcome>> {
        match fs::read(self.outcomes_path()) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Default::default()),
            Err(error) => Err(error),
        }
    }

    pub fn save_outcome(&self, id: &str, outcome: FeedbackOutcome) -> io::Result<()> {
        self.path(id)?;
        let lock = self.open_lock("outcomes")?;
        lock.lock_exclusive()?;
        let mut outcomes = self.outcomes()?;
        outcomes.insert(id.to_owned(), outcome);
        durable_write(
            &self.outcomes_path(),
            &serde_json::to_vec_pretty(&outcomes)?,
        )
    }

    pub fn try_sender_lock(&self, id: &str) -> io::Result<File> {
        self.path(id)?;
        let lock = self.open_lock(id)?;
        lock.try_lock_exclusive()?;
        Ok(lock)
    }

    fn open_lock(&self, name: &str) -> io::Result<File> {
        OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.root.join(format!("{name}.lock")))
    }
}

fn owned_error() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid owned feedback transition",
    )
}

fn lock_busy(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::WouldBlock
        || error.raw_os_error() == fs2::lock_contended_error().raw_os_error()
}

fn owned_attempt(
    record: &mut AutoFeedbackRecord,
    attempt_id: uuid::Uuid,
) -> io::Result<&mut OwnedAutoAttempt> {
    record
        .owned
        .as_mut()
        .and_then(|owned| owned.attempt.as_mut())
        .filter(|attempt| attempt.id == attempt_id)
        .ok_or_else(owned_error)
}

fn durable_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    crate::atomic_file::write_atomic(path, bytes)?;
    // Windows FlushFileBuffers requires write access; preserve the payload.
    OpenOptions::new().write(true).open(path)?.sync_all()?;
    #[cfg(unix)]
    if let Some(parent) = path.parent() {
        File::open(parent)?.sync_all()?;
    }
    Ok(())
}

#[cfg(test)]
mod shared_text_tests {
    use super::mask_shared_text;
    use std::path::Path;

    #[test]
    fn shared_text_hides_secrets_and_personal_values_but_stays_readable() {
        let root = Path::new("/Users/someone/work/app");
        let github_token = format!("ghp_{}", "a1".repeat(18));
        for (text, expected) in [
            (
                "Fixed #8151 in /Users/someone/work/app/crates/a.rs:10 (branch feat/x)",
                "Fixed #8151 in crates/a.rs:10 (branch feat/x)",
            ),
            (
                "log at /Users/someone/Library/x.log, home ~/notes and C:\\Users\\me\\a",
                "log at [REDACTED PATH], home [REDACTED PATH] and [REDACTED PATH]",
            ),
            (
                "API_PASS=hunter2 timeout = 30",
                "API_PASS=[REDACTED] timeout = 30",
            ),
            ("password=hunter2 count=3", "password=[REDACTED] count=3"),
            ("mail a.b@example.com now", "mail [REDACTED MAIL] now"),
            ("GET /api/users returns 200", "GET /api/users returns 200"),
            (
                "Authorization uses Bearer abc.def",
                "Authorization uses [REDACTED]",
            ),
        ] {
            assert_eq!(mask_shared_text(text, root), expected);
        }
        let masked = mask_shared_text(&format!("used {github_token} here"), root);
        assert!(!masked.contains(&github_token), "{masked}");
        let key = "-----BEGIN PRIVATE KEY-----\nabc\n-----END PRIVATE KEY-----";
        assert!(!mask_shared_text(key, root).contains("abc"));
    }
}
