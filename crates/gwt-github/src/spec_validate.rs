//! SPEC body validation for `gwt-register-issue` (SPEC-2784).
//!
//! Pure validation of a SPEC body string against the 7-section canonical
//! contract. Returns a list of issues rather than `Result<_, _>` so the
//! caller can present every problem at once instead of fix-one-then-rerun.

use serde::{Deserialize, Serialize};

/// Severity of a single validation finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Severity {
    /// Cannot be processed downstream without a manual fix.
    Structural,
    /// Processable but does not meet the project's format convention.
    Format,
}

/// One validation finding. `location` is either `"title"`, the section
/// heading (`"## 機能要件"`), or a free-form line / span hint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidationIssue {
    pub severity: Severity,
    pub location: String,
    pub message: String,
}

/// Validation configuration. `default_rules()` returns the canonical
/// 8-section / FR-NNN rule set used by `gwt-register-issue`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationRules {
    pub title_prefix: &'static str,
    /// Each heading as the template has it, then the ones that may stand for it.
    pub required_sections: &'static [&'static [&'static str]],
    pub frbidden_marker: &'static str,
}

const BACKGROUND: &[&str] = &["## 背景", "## Background"];
const SCENARIOS: &[&str] = &[
    "## ユーザーシナリオと受け入れシナリオ",
    "## User Scenarios and Acceptance Scenarios",
    "## User Stories",
];
const REQUIREMENTS: &[&str] = &["## 機能要件", "## Functional Requirements"];
const SUCCESS: &[&str] = &["## 成功基準", "## Success Criteria"];

/// Canonical rules: `SPEC: ` prefix, 8 sections, no `[NEEDS CLARIFICATION]`.
pub fn default_rules() -> ValidationRules {
    ValidationRules {
        title_prefix: "SPEC: ",
        required_sections: &[
            BACKGROUND,
            &["## ユビキタス言語", "## Ubiquitous Language", "## Terms"],
            SCENARIOS,
            REQUIREMENTS,
            SUCCESS,
            &["## 受け入れ基準", "## Acceptance Criteria"],
            &["## Out of Scope", "## 対象外"],
            &["## Related Artifacts", "## 関連資料"],
        ],
        frbidden_marker: "[NEEDS CLARIFICATION]",
    }
}

/// The rules for a body rendered from the structured input, which has no field
/// for the other sections.
pub fn structured_rules() -> ValidationRules {
    ValidationRules {
        required_sections: &[BACKGROUND, SCENARIOS, REQUIREMENTS, SUCCESS],
        ..default_rules()
    }
}

/// Refuse a SPEC that is not complete, with everything that is missing at once
/// (spec-registration-skill AC-002, AC-003).
pub fn refuse_incomplete_spec(
    body: &str,
    title: &str,
    rules: &ValidationRules,
) -> Result<(), String> {
    let issues = validate_spec_body(body, title, rules);
    if issues.is_empty() {
        return Ok(());
    }
    let list: String = issues
        .iter()
        .map(|issue| format!("\n- {}: {}", issue.location, issue.message))
        .collect();
    Err(format!(
        "the SPEC is not complete, so no Issue was created. Put these right and send issue.spec.create again with the whole spec body:{list}"
    ))
}

/// Validate the body against the rules. Empty `Vec` means PASS.
pub fn validate_spec_body(
    body: &str,
    title: &str,
    rules: &ValidationRules,
) -> Vec<ValidationIssue> {
    let mut issues = Vec::new();

    if !title.starts_with(rules.title_prefix) || title.len() <= rules.title_prefix.len() {
        issues.push(ValidationIssue {
            severity: Severity::Structural,
            location: "title".into(),
            message: format!(
                "title must match `^{}.+$`, got: {}",
                rules.title_prefix, title
            ),
        });
    }

    let expected_h1 = format!("# {title}");
    // The structured input is rendered under the title without its label.
    let plain_h1 = format!(
        "# {}",
        crate::spec_structured::normalize_spec_heading_from_title(title)
    );
    let first_h1 = body
        .lines()
        .find(|line| line.starts_with("# "))
        .unwrap_or("");
    if first_h1.trim_end() != expected_h1 && first_h1.trim_end() != plain_h1 {
        issues.push(ValidationIssue {
            severity: Severity::Structural,
            location: "h1".into(),
            message: format!("body H1 must equal `{expected_h1}`, got: `{first_h1}`"),
        });
    }

    for names in rules.required_sections {
        if !body
            .lines()
            .any(|line| names.iter().any(|name| is_heading(line, name)))
        {
            issues.push(ValidationIssue {
                severity: Severity::Structural,
                location: names[0].into(),
                message: format!("required section `{}` is missing", names.join("` or `")),
            });
        }
    }

    let fr_section = extract_section(body, REQUIREMENTS);
    let fr_numbers = collect_fr_numbers(&fr_section);
    if fr_numbers.is_empty() {
        issues.push(ValidationIssue {
            severity: Severity::Structural,
            location: "## 機能要件".into(),
            message: "at least one `- **FR-NNN**: ...` line is required".into(),
        });
    } else {
        for (i, &n) in fr_numbers.iter().enumerate() {
            let expected = (i + 1) as u32;
            if n != expected {
                issues.push(ValidationIssue {
                    severity: Severity::Format,
                    location: "## 機能要件".into(),
                    message: format!(
                        "FR identifiers must be contiguous starting at FR-001; \
                         expected FR-{expected:03}, found FR-{n:03}"
                    ),
                });
                break;
            }
        }
    }

    if body.contains(rules.frbidden_marker) {
        issues.push(ValidationIssue {
            severity: Severity::Structural,
            location: "body".into(),
            message: format!(
                "`{}` markers must be resolved before registration",
                rules.frbidden_marker
            ),
        });
    }

    issues
}

/// A remark in parentheses may follow the name, as in `## Out of Scope (v1)`.
fn is_heading(line: &str, name: &str) -> bool {
    line.trim_end()
        .strip_prefix(name)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(" ("))
}

fn extract_section(body: &str, names: &[&str]) -> String {
    let mut out = String::new();
    let mut inside = false;
    for line in body.lines() {
        if inside {
            if line.starts_with("## ") {
                break;
            }
            out.push_str(line);
            out.push('\n');
        } else if names.iter().any(|name| is_heading(line, name)) {
            inside = true;
        }
    }
    out
}

fn collect_fr_numbers(section: &str) -> Vec<u32> {
    let mut numbers = Vec::new();
    for line in section.lines() {
        let trimmed = line.trim_start();
        let rest = match trimmed.strip_prefix("- **FR-") {
            Some(rest) => rest,
            None => continue,
        };
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.is_empty() {
            continue;
        }
        if let Ok(n) = digits.parse::<u32>() {
            numbers.push(n);
        }
    }
    numbers
}

#[cfg(test)]
mod tests {
    use super::*;

    fn good_body() -> String {
        r#"# SPEC: Demo Feature

## 背景

The why.

## ユビキタス言語

- **Term**: meaning

## ユーザーシナリオと受け入れシナリオ

### Primary User Story

A story.

### Acceptance Scenarios

1. Scenario one.

## 機能要件

- **FR-001**: first
- **FR-002**: second

## 成功基準

- All tests pass.

## 受け入れ基準

- [ ] AC-1: `cargo test -p gwt-github` is GREEN

## Out of Scope (v1)

- nothing

## Related Artifacts

- none
"#
        .to_string()
    }

    #[test]
    fn passes_a_well_formed_body() {
        let issues = validate_spec_body(&good_body(), "SPEC: Demo Feature", &default_rules());
        assert!(issues.is_empty(), "expected no issues, got: {issues:#?}");
    }

    #[test]
    fn flags_title_without_spec_prefix() {
        let issues = validate_spec_body(&good_body(), "feat: missing prefix", &default_rules());
        assert!(issues
            .iter()
            .any(|i| i.location == "title" && i.severity == Severity::Structural));
    }

    #[test]
    fn flags_h1_mismatch() {
        let issues = validate_spec_body(&good_body(), "SPEC: Different Title", &default_rules());
        assert!(issues
            .iter()
            .any(|i| i.location == "h1" && i.severity == Severity::Structural));
    }

    #[test]
    fn flags_missing_section() {
        let body = good_body().replace("## Out of Scope (v1)", "## OutOfScope (typo)");
        let issues = validate_spec_body(&body, "SPEC: Demo Feature", &default_rules());
        assert!(issues.iter().any(|i| i.location.contains("Out of Scope")));
    }

    #[test]
    fn flags_missing_acceptance_criteria_section() {
        // Issue #3873 AC-4: `## 受け入れ基準` is a canonical section, so a body
        // that only has `## 成功基準` is Structural-invalid.
        let body = good_body().replace("## 受け入れ基準", "## Acceptance (misnamed)");
        let issues = validate_spec_body(&body, "SPEC: Demo Feature", &default_rules());
        assert!(issues
            .iter()
            .any(|i| i.location == "## 受け入れ基準" && i.severity == Severity::Structural));
    }

    #[test]
    fn flags_no_fr_lines() {
        let body = good_body().replace("- **FR-001**: first\n- **FR-002**: second", "- something");
        let issues = validate_spec_body(&body, "SPEC: Demo Feature", &default_rules());
        assert!(issues
            .iter()
            .any(|i| i.location == "## 機能要件" && i.severity == Severity::Structural));
    }

    #[test]
    fn flags_non_contiguous_fr_numbers() {
        let body = good_body().replace("- **FR-002**: second", "- **FR-003**: third");
        let issues = validate_spec_body(&body, "SPEC: Demo Feature", &default_rules());
        assert!(
            issues
                .iter()
                .any(|i| i.severity == Severity::Format && i.location == "## 機能要件"),
            "expected Format issue for FR gap, got: {issues:#?}"
        );
    }

    #[test]
    fn flags_needs_clarification_marker() {
        let body = good_body().replace("The why.", "The why. [NEEDS CLARIFICATION]");
        let issues = validate_spec_body(&body, "SPEC: Demo Feature", &default_rules());
        assert!(issues
            .iter()
            .any(|i| i.message.contains("NEEDS CLARIFICATION")));
    }

    #[test]
    fn empty_body_reports_multiple_issues() {
        let issues = validate_spec_body("", "SPEC: Empty", &default_rules());
        // At least missing H1 + every required section + missing FR.
        assert!(issues.len() >= 8, "expected many issues, got: {issues:#?}");
    }

    #[test]
    fn out_of_scope_without_version_suffix_passes() {
        let body = good_body().replace("## Out of Scope (v1)", "## Out of Scope");
        let issues = validate_spec_body(&body, "SPEC: Demo Feature", &default_rules());
        assert!(
            issues.is_empty(),
            "`## Out of Scope` alone should pass, got: {issues:#?}"
        );
    }

    #[test]
    fn an_english_spec_and_the_structured_form_pass() {
        let mut english = good_body();
        for (japanese, name) in [
            ("## 背景", "## Background"),
            ("## ユビキタス言語", "## Ubiquitous Language"),
            ("## ユーザーシナリオと受け入れシナリオ", "## User Stories"),
            ("## 機能要件", "## Functional Requirements"),
            ("## 成功基準", "## Success Criteria"),
            ("## 受け入れ基準", "## Acceptance Criteria"),
        ] {
            english = english.replace(japanese, name);
        }
        assert_eq!(
            refuse_incomplete_spec(&english, "SPEC: Demo Feature", &default_rules()),
            Ok(())
        );

        let structured = crate::spec_structured::parse_structured_spec_json(
            r#"{"background": "Why.", "user_stories": [{"title": "Search", "statement": "As a user, I search."}],
                "functional_requirements": ["First"], "success_criteria": ["It works"]}"#,
        )
        .unwrap();
        let body = crate::spec_structured::render_structured_spec("Demo", &structured);
        assert_eq!(
            refuse_incomplete_spec(&body, "SPEC: Demo", &structured_rules()),
            Ok(())
        );
        let refusal = refuse_incomplete_spec("", "Demo", &structured_rules()).unwrap_err();
        for missing in ["title", "## 背景", "## 機能要件"] {
            assert!(refusal.contains(&format!("\n- {missing}:")), "{refusal}");
        }
    }
}
