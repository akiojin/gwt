use std::{env, fs, path::PathBuf};

// Share the frontmatter rules with gwt-skills instead of keeping a copy here.
// The build uses only part of the shared module.
#[allow(dead_code)]
#[path = "../gwt-skills/src/validate.rs"]
mod validate;

fn main() {
    let manifest_dir = env::var("CARGO_MANIFEST_DIR").unwrap();
    let workspace_root = PathBuf::from(&manifest_dir).join("..").join("..");
    let skills_dir = PathBuf::from(&manifest_dir)
        .join("..")
        .join("..")
        .join(".claude")
        .join("skills");

    // Trigger rebuild when skill/command/hook files change.
    println!("cargo:rerun-if-changed=../../.claude/skills");
    println!("cargo:rerun-if-changed=../../.claude/commands");

    // Validate YAML frontmatter in all SKILL.md files at build time.
    match fs::metadata(&skills_dir) {
        Ok(metadata) if metadata.is_dir() => {
            validate_skill_frontmatter(&workspace_root, &skills_dir);
        }
        Ok(_) => {}
        Err(e) if is_absent(&e) => {}
        Err(e) => scan_failure(&skills_dir, &e),
    }
}

/// Validate that every SKILL.md has syntactically correct YAML frontmatter
/// with non-empty `name` and `description`. gwt ships the same skills to
/// Claude Code and Codex, and Codex requires both fields.
///
/// gwt does not interpret skill content at runtime — files are treated as
/// opaque blobs. This validation catches authoring errors at compile time
/// so that malformed skills never reach worktrees.
fn validate_skill_frontmatter(workspace_root: &std::path::Path, skills_dir: &std::path::Path) {
    for skill_md in tracked_skill_markdowns(workspace_root, skills_dir) {
        let content = match fs::read_to_string(&skill_md) {
            Ok(content) => content,
            // A tracked file deleted from the worktree is not distributed.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => panic!("failed to read {}: {}", skill_md.display(), e),
        };
        if let Err(e) = validate::validate_skill_frontmatter(&content) {
            panic!("YAML frontmatter error in {}: {}", skill_md.display(), e);
        }
    }
}

fn tracked_skill_markdowns(
    workspace_root: &std::path::Path,
    skills_dir: &std::path::Path,
) -> Vec<PathBuf> {
    // Build scripts run at compile time with a console already attached (no GUI
    // window-flash risk) and cannot depend on gwt-core's hidden_command helper.
    #[allow(clippy::disallowed_methods)]
    let git_output = std::process::Command::new("git")
        .arg("-C")
        .arg(workspace_root)
        .args(["ls-files", "-z", "--", ".claude/skills/*/SKILL.md"])
        .output();

    if let Ok(output) = git_output {
        if output.status.success() {
            // `-z` keeps paths verbatim; without it git quotes non-ASCII names.
            return output
                .stdout
                .split(|byte| *byte == 0)
                .filter(|path| !path.is_empty())
                .map(|path| workspace_root.join(String::from_utf8_lossy(path).as_ref()))
                .collect();
        }
    }

    scanned_skill_markdowns(skills_dir)
}

fn scanned_skill_markdowns(skills_dir: &std::path::Path) -> Vec<PathBuf> {
    // Skip only what is really absent; fail on anything that cannot be checked.
    let entries = match fs::read_dir(skills_dir) {
        Ok(entries) => entries,
        Err(e) if is_absent(&e) => return Vec::new(),
        Err(e) => scan_failure(skills_dir, &e),
    };

    let mut skill_markdowns = Vec::new();
    for entry in entries {
        let entry = entry.unwrap_or_else(|e| scan_failure(skills_dir, &e));
        let path = entry.path();
        let ft = entry
            .file_type()
            .unwrap_or_else(|e| scan_failure(&path, &e));
        // Follow symlinks (Codex skills may be symlinked)
        if !ft.is_dir() && !ft.is_symlink() {
            continue;
        }
        let skill_md = path.join("SKILL.md");
        match fs::metadata(&skill_md) {
            Ok(_) => skill_markdowns.push(skill_md),
            Err(e) if is_absent(&e) => {}
            Err(e) => scan_failure(&skill_md, &e),
        }
    }
    skill_markdowns
}

/// Not found, or a link that does not lead to a directory.
fn is_absent(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
    )
}

fn scan_failure(path: &std::path::Path, error: &std::io::Error) -> ! {
    panic!("failed to scan {}: {}", path.display(), error)
}
