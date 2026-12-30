//! YAML frontmatter validation for SKILL.md files.
//!
//! `crates/gwt-core/build.rs` includes this file to validate SKILL.md
//! frontmatter at compile time; the same functions are the testable public API.

/// Extract the YAML frontmatter block (between `---` delimiters) from a
/// markdown file. Returns `None` if no frontmatter is found.
pub fn extract_frontmatter(content: &str) -> Option<&str> {
    let content = content.trim_start();
    if !content.starts_with("---") {
        return None;
    }
    let after_first = &content[3..];
    let end = after_first.find("\n---")?;
    Some(&after_first[..end])
}

/// Validate that the YAML frontmatter of a SKILL.md string is syntactically
/// correct. Returns `Ok(())` if valid or no frontmatter present, `Err` with
/// the parse error otherwise.
pub fn validate_frontmatter(content: &str) -> Result<(), String> {
    parse_frontmatter(content).map(|_| ())
}

fn parse_frontmatter(content: &str) -> Result<Option<serde_yaml::Value>, String> {
    extract_frontmatter(content)
        .map(|fm| serde_yaml::from_str::<serde_yaml::Value>(fm).map_err(|e| e.to_string()))
        .transpose()
}

/// Validate a SKILL.md frontmatter under the gwt build rule: it must be valid
/// YAML and set non-empty `name` and `description` strings. gwt ships the same
/// skills to Claude Code and Codex, and Codex requires both fields.
pub fn validate_skill_frontmatter(content: &str) -> Result<(), String> {
    let frontmatter =
        parse_frontmatter(content)?.ok_or_else(|| "missing YAML frontmatter".to_string())?;
    for field in ["name", "description"] {
        match frontmatter.get(field).and_then(serde_yaml::Value::as_str) {
            Some(text) if !text.trim().is_empty() => {}
            _ => return Err(format!("frontmatter must set a non-empty `{field}` string")),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_frontmatter_with_name_and_description_is_ok() {
        let content = "---\nname: test\ndescription: Use when testing.\n---\n# Body";
        assert_eq!(validate_skill_frontmatter(content), Ok(()));
    }

    #[test]
    fn skill_frontmatter_rejects_missing_or_empty_fields() {
        for (content, field) in [
            ("# Just markdown", "frontmatter"),
            ("---\n---\n# Body", "name"),
            ("---\nname: test\n---\n# Body", "description"),
            (
                "---\nname: test\ndescription: \"  \"\n---\n# Body",
                "description",
            ),
            ("---\nname: [a]\ndescription: d\n---\n# Body", "name"),
        ] {
            let error = validate_skill_frontmatter(content).unwrap_err();
            assert!(error.contains(field), "{content:?}: {error}");
        }
    }

    #[test]
    fn skill_frontmatter_reports_yaml_errors_like_validate_frontmatter() {
        let content = "---\nname: test\n  bad indent: [\n---\n# Body";
        assert_eq!(
            validate_skill_frontmatter(content),
            validate_frontmatter(content)
        );
        assert!(validate_frontmatter(content).is_err());
    }

    #[test]
    fn extract_valid_frontmatter() {
        let content = "---\nname: test\ndescription: hello\n---\n# Body";
        let fm = extract_frontmatter(content).unwrap();
        assert!(fm.contains("name: test"));
    }

    #[test]
    fn extract_no_frontmatter() {
        assert!(extract_frontmatter("# Just markdown").is_none());
    }

    #[test]
    fn extract_unclosed_frontmatter() {
        assert!(extract_frontmatter("---\nname: test\n# no closing").is_none());
    }

    #[test]
    fn validate_valid_yaml() {
        let content = "---\nname: test\ndescription: \"hello world\"\n---\n# Body";
        assert!(validate_frontmatter(content).is_ok());
    }

    #[test]
    fn validate_malformed_yaml_returns_error() {
        let content = "---\nname: test\n  bad indent: [\n---\n# Body";
        let result = validate_frontmatter(content);
        assert!(result.is_err(), "expected error for malformed YAML");
    }

    #[test]
    fn validate_malformed_yaml_reports_the_parser_message() {
        let content = "---\nname: test\n  bad indent: [\n---\n# Body";
        let parser = serde_yaml::from_str::<serde_yaml::Value>("\nname: test\n  bad indent: [")
            .unwrap_err()
            .to_string();
        assert_eq!(validate_frontmatter(content), Err(parser));
    }

    #[test]
    fn validate_no_frontmatter_is_ok() {
        assert!(validate_frontmatter("# Just markdown").is_ok());
    }

    #[test]
    fn validate_empty_frontmatter_is_ok() {
        assert!(validate_frontmatter("---\n---\n# Body").is_ok());
    }

    #[test]
    fn validate_real_skill_frontmatter() {
        let content = r#"---
name: gwt-manage-pr
description: "This skill should be used when the user asks to open a PR."
allowed-tools: Bash, Read, Glob, Grep
argument-hint: "[optional context]"
---
# Body"#;
        assert!(validate_frontmatter(content).is_ok());
    }
}
