//! What a change says about the specifications (spec-management FR-044).
//!
//! ```text
//! Spec: specs/monitor/launch-resolver.md FR-012, FR-014
//! Spec unchanged: only moves the parser to its own file
//! ```
//!
//! The first line is the one an implementation Issue has had since
//! spec-management FR-018. The second is for a change that alters nothing a
//! specification says.

use std::collections::BTreeSet;

use crate::spec_file::id_of_path;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Statement {
    /// IDs of the specifications the change keeps to.
    pub specs: BTreeSet<String>,
    /// Why no specification changes.
    pub unchanged: Option<String>,
}

impl Statement {
    /// Reads the text of a pull request, a commit or an Issue.
    pub fn parse(text: &str) -> Self {
        let mut statement = Self::default();
        for line in crate::spec::prose(text) {
            let line = line
                .trim()
                .trim_start_matches(['-', '*', '>', ' '])
                .replace(['`', '*'], "");
            let Some((key, value)) = line.split_once([':', '：']) else {
                continue;
            };
            let value = value.trim();
            match key.trim().to_ascii_lowercase().as_str() {
                "spec" | "specs" | "仕様" => statement.specs.extend(
                    value
                        .split(|c: char| c.is_whitespace() || matches!(c, ',' | '、' | '(' | ')'))
                        .filter_map(id_of_path)
                        .map(str::to_string),
                ),
                "spec unchanged" | "specs unchanged" | "仕様の変更なし" if is_reason(value) =>
                {
                    statement.unchanged = Some(value.to_string());
                }
                _ => {}
            }
        }
        statement
    }

    /// Reads a pull request, its title on the first line. The kinds that alter
    /// nothing the program does say so with the title.
    pub fn of_pull_request(text: &str) -> Self {
        let mut statement = Self::parse(text);
        let title = text.lines().next().unwrap_or_default();
        let kind = title
            .split_once(':')
            .map(|(kind, _)| kind.split('(').next().unwrap_or_default().trim());
        let still = ["refactor", "test", "style", "ci", "build", "docs", "chore"];
        if let Some(kind) = kind.filter(|kind| still.contains(kind)) {
            statement
                .unchanged
                .get_or_insert_with(|| format!("the title says `{kind}`"));
        }
        statement
    }

    pub fn is_empty(&self) -> bool {
        self.specs.is_empty() && self.unchanged.is_none()
    }
}

/// A reason is a sentence, not a filled-in blank such as `n/a`, nor
/// the `{reason}` of a template.
pub fn is_reason(text: &str) -> bool {
    !text.starts_with('{') && text.chars().filter(|c| c.is_alphanumeric()).count() >= 8
}
