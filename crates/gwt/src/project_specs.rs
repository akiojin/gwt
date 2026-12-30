//! The Specs screen of a project (SPEC specs-screen): the project's
//! `specs/<area>/<id>.json` files, and `.md` ones from before, read-only.
//!
//! The files are read as Git objects of the integration branch as it was last
//! fetched, never from a checkout, so an agent's unfinished edit is not shown
//! as the current spec. Nothing is fetched and nothing is stored.

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use gwt_git::blob::{read_blob, read_blobs_batch, regular_tree_files, TreeBlobEntry};
use gwt_spec_links::{is_json, read_json, spec_name, Header};
use serde::{Deserialize, Serialize};

use crate::{
    board_remote::markdown_tree::{markdown_to_tree, MarkdownBlock},
    spec_assignments::{claims_of, CriterionProgress, SpecClaims},
};

const SPECS_DIRECTORY: &str = "specs/";
const PURPOSE_HEADING: &str = "目的と対象範囲";
const REQUIREMENTS_HEADING: &str = "機能要件";
const ACCEPTANCE_HEADING: &str = "受け入れ基準";
const NON_FUNCTIONAL_HEADING: &str = "非機能要件";

/// The commit the specs were read from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SpecSource {
    /// The integration branch, or `None` when the repository has no fetched
    /// remote branch and its own `HEAD` was read.
    pub branch: Option<String>,
    pub commit: String,
    /// RFC 3339.
    pub committed_at: String,
}

/// What the Specs screen lists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SpecsView {
    pub source: SpecSource,
    pub specs: Vec<SpecSummary>,
    /// Files in the place of a spec that could not be read as one.
    pub unreadable: Vec<UnreadableSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SpecSummary {
    pub id: String,
    pub title: String,
    pub area: String,
    pub version: u64,
    pub revision: u64,
    pub status: String,
    pub issues: Vec<u64>,
    pub depends_on: Vec<String>,
    #[serde(skip)]
    pub supersedes_issues: Vec<u64>,
    /// The purpose section as it is written, for the screen's search.
    pub purpose: String,
    pub requirements: usize,
    pub acceptance: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnreadableSpec {
    pub path: String,
    pub reason: String,
}

/// One spec in full.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SpecDetailView {
    pub source: SpecSource,
    pub spec: SpecSummary,
    /// The file on GitHub, when the commit came from a GitHub branch.
    pub url: Option<String>,
    pub sections: Vec<SpecSection>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SpecSection {
    pub kind: SpecSectionKind,
    /// The heading as the file has it; `None` above the first heading.
    pub heading: Option<String>,
    pub entries: Vec<SpecEntry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SpecSectionKind {
    Purpose,
    Requirements,
    Acceptance,
    NonFunctional,
    /// Any other section, and the text above the first one.
    Other,
}

impl SpecSectionKind {
    fn of(heading: &str) -> Self {
        match heading {
            PURPOSE_HEADING => Self::Purpose,
            REQUIREMENTS_HEADING => Self::Requirements,
            ACCEPTANCE_HEADING => Self::Acceptance,
            NON_FUNCTIONAL_HEADING => Self::NonFunctional,
            _ => Self::Other,
        }
    }

    /// Whether the numbered items of the section are the spec's criteria.
    fn holds_criteria(self) -> bool {
        matches!(
            self,
            Self::Requirements | Self::Acceptance | Self::NonFunctional
        )
    }
}

/// A numbered item, or (without an id) the text between them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SpecEntry {
    pub id: Option<String>,
    pub nodes: Vec<MarkdownBlock>,
    /// How far a criterion has come (SPEC spec-progress-view); `None` for
    /// everything that is not a criterion.
    pub progress: Option<CriterionProgress>,
}

/// A spec an Issue takes criteria on from, with only those criteria.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ClaimedSpec {
    pub id: String,
    pub title: String,
    pub status: String,
    pub rules: Vec<ClaimedRule>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ClaimedRule {
    pub id: String,
    pub nodes: Vec<MarkdownBlock>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpecsRefusal {
    /// The commit that was read has no such spec.
    Missing(String),
    Unreadable(String),
}

impl SpecsRefusal {
    pub fn message(&self) -> &str {
        match self {
            Self::Missing(message) | Self::Unreadable(message) => message,
        }
    }
}

struct ReadPoint {
    root: std::path::PathBuf,
    source: SpecSource,
}

/// Every spec of the project.
pub fn load_specs_view(project_root: &Path) -> Result<SpecsView, SpecsRefusal> {
    let point = read_point(project_root)?;
    let files = spec_files(&point)?;
    let oids: Vec<String> = files.iter().map(|file| file.entry.oid.clone()).collect();
    let contents = read_blobs_batch(&point.root, &oids).map_err(unreadable)?;
    let mut specs = Vec::with_capacity(files.len());
    let mut unreadable = Vec::new();
    let mut seen = BTreeSet::new();
    for (file, content) in files.iter().zip(&contents) {
        match parse_spec(file, content) {
            Ok((summary, _)) if seen.insert(summary.id.clone()) => specs.push(summary),
            Ok((summary, _)) => unreadable.push(UnreadableSpec {
                path: file.entry.path.clone(),
                reason: format!("Another spec already uses the ID {}.", summary.id),
            }),
            Err(reason) => unreadable.push(UnreadableSpec {
                path: file.entry.path.clone(),
                reason,
            }),
        }
    }
    Ok(SpecsView {
        source: point.source,
        specs,
        unreadable,
    })
}

/// One spec in full. `github` is the project's repository there, if any;
/// `progress` answers for all criteria of the spec at once, by number.
pub fn load_spec_detail(
    project_root: &Path,
    id: &str,
    github: Option<(String, String)>,
    progress: impl FnOnce(&str, &SpecCriteria) -> BTreeMap<String, CriterionProgress>,
) -> Result<SpecDetailView, SpecsRefusal> {
    let point = read_point(project_root)?;
    // The client's ID is only compared with listed names, never used as a path.
    let file = spec_files(&point)?
        .into_iter()
        .find(|file| file.stem == id)
        .ok_or_else(|| {
            SpecsRefusal::Missing(format!(
                "The spec {id} is no longer in {}.",
                point.source.branch.as_deref().unwrap_or("this repository")
            ))
        })?;
    let content = read_blob(&point.root, &file.entry.oid).map_err(unreadable)?;
    let (spec, body) = parse_spec(&file, &content).map_err(SpecsRefusal::Unreadable)?;
    let url = point
        .source
        .branch
        .as_deref()
        .zip(github)
        .and_then(|(branch, (owner, repo))| github_url(&owner, &repo, branch, &file.entry.path));
    let progress = progress(&file.entry.path, &criteria(&body));
    Ok(SpecDetailView {
        source: point.source,
        spec,
        url,
        sections: detail_sections(&body, &progress),
    })
}

/// The criteria of one spec by number, each with the texts it is defined by.
/// More than one text means the bare number names no single criterion
/// (spec-management FR-012); a repeated text is an alias of the first.
pub type SpecCriteria = BTreeMap<String, Vec<String>>;

fn criteria(body: &str) -> SpecCriteria {
    let mut criteria = SpecCriteria::new();
    for (heading, text) in sections(body) {
        if !heading.is_some_and(|heading| SpecSectionKind::of(heading).holds_criteria()) {
            continue;
        }
        for entry in entries(text) {
            let Some(id) = entry.id else { continue };
            let texts = criteria.entry(id).or_default();
            let text = entry.text.trim().to_string();
            if !texts.contains(&text) {
                texts.push(text);
            }
        }
    }
    criteria
}

/// The criteria of the specs at `paths`, as they are on the integration
/// branch, by [`spec_name`]. A path with no readable spec there is left out.
pub fn load_criteria(
    project_root: &Path,
    paths: &BTreeSet<String>,
) -> Result<BTreeMap<String, SpecCriteria>, SpecsRefusal> {
    let point = read_point(project_root)?;
    let names: BTreeSet<&str> = paths.iter().map(|path| spec_name(path)).collect();
    let files: Vec<SpecFile> = spec_files(&point)?
        .into_iter()
        .filter(|file| names.contains(spec_name(&file.entry.path)))
        .collect();
    let oids: Vec<String> = files.iter().map(|file| file.entry.oid.clone()).collect();
    let contents = read_blobs_batch(&point.root, &oids).map_err(unreadable)?;
    Ok(files
        .iter()
        .zip(&contents)
        .filter_map(|(file, content)| {
            let (_, body) = parse_spec(file, content).ok()?;
            Some((spec_name(&file.entry.path).to_string(), criteria(&body)))
        })
        .collect())
}

/// The criteria `claims` names, as the specs on the integration branch word
/// them and in their order. What a spec does not have is left out.
pub fn load_claimed_specs(
    project_root: &Path,
    claims: &SpecClaims,
) -> Result<Vec<ClaimedSpec>, SpecsRefusal> {
    if claims.is_empty() {
        return Ok(Vec::new());
    }
    let point = read_point(project_root)?;
    let claimed_on = |path: &str| claims_of(claims, path);
    let files: Vec<SpecFile> = spec_files(&point)?
        .into_iter()
        .filter(|file| !claimed_on(&file.entry.path).is_empty())
        .collect();
    let oids: Vec<String> = files.iter().map(|file| file.entry.oid.clone()).collect();
    let contents = read_blobs_batch(&point.root, &oids).map_err(unreadable)?;
    Ok(files
        .iter()
        .zip(&contents)
        .filter_map(|(file, content)| {
            let (spec, body) = parse_spec(file, content).ok()?;
            let claimed = claimed_on(&file.entry.path);
            let rules = sections(&body)
                .into_iter()
                .filter(|(heading, _)| {
                    heading.is_some_and(|heading| SpecSectionKind::of(heading).holds_criteria())
                })
                .flat_map(|(_, text)| entries(text))
                .filter_map(|entry| {
                    let id = entry.id.filter(|id| claimed.contains(id))?;
                    let nodes = markdown_to_tree(&entry.text);
                    Some(ClaimedRule { id, nodes })
                })
                .collect();
            Some(ClaimedSpec {
                id: spec.id,
                title: spec.title,
                status: spec.status,
                rules,
            })
        })
        .collect())
}

fn unreadable(error: impl std::fmt::Display) -> SpecsRefusal {
    SpecsRefusal::Unreadable(format!("The specs could not be read from Git: {error}"))
}

fn read_point(project_root: &Path) -> Result<ReadPoint, SpecsRefusal> {
    let root = gwt_git::worktree::main_worktree_root(project_root).map_err(|_| {
        SpecsRefusal::Unreadable(
            "Specs are read from Git, and this project is not a Git repository.".to_string(),
        )
    })?;
    let branch = gwt_git::known_integration_base_branch(&root);
    let revision = branch.as_deref().map_or_else(
        || "HEAD".to_string(),
        |branch| format!("refs/remotes/origin/{branch}"),
    );
    let output = gwt_core::process::run_git_logged(
        &["log", "-1", "--format=%H %cI", &revision, "--"],
        Some(&root),
    )
    .map_err(unreadable)?;
    if !output.status.success() {
        return Err(SpecsRefusal::Unreadable(
            "This repository has no commits yet, so there are no specs to read.".to_string(),
        ));
    }
    let line = String::from_utf8_lossy(&output.stdout);
    let (commit, committed_at) = line
        .trim()
        .split_once(' ')
        .ok_or_else(|| unreadable("Git did not name the commit"))?;
    Ok(ReadPoint {
        source: SpecSource {
            branch,
            commit: commit.to_string(),
            committed_at: committed_at.to_string(),
        },
        root,
    })
}

struct SpecFile {
    entry: TreeBlobEntry,
    area: String,
    stem: String,
}

/// The `specs/<area>/<name>.json` and `.md` files, by path.
fn spec_files(point: &ReadPoint) -> Result<Vec<SpecFile>, SpecsRefusal> {
    let entries = regular_tree_files(&point.root, &point.source.commit, SPECS_DIRECTORY)
        .map_err(unreadable)?;
    Ok(entries
        .into_iter()
        .filter_map(|entry| {
            let (area, _) = entry.path.strip_prefix(SPECS_DIRECTORY)?.split_once('/')?;
            let stem = gwt_spec_links::id_of_path(&entry.path)?.to_string();
            let area = area.to_string();
            Some(SpecFile { entry, area, stem })
        })
        .collect())
}

#[derive(Deserialize)]
struct SpecHeader {
    id: String,
    title: String,
    version: u64,
    #[serde(default)]
    revision: u64,
    #[serde(default)]
    status: String,
    #[serde(default)]
    depends_on: Vec<String>,
    #[serde(default)]
    issues: Vec<u64>,
    #[serde(default)]
    supersedes_issues: Vec<u64>,
}

/// The header of a Markdown spec and the text under it.
fn read_markdown(content: &str) -> Result<(Header, &str), String> {
    let (header, body) =
        split_header(content).ok_or("The file does not start with a spec header.")?;
    let header: SpecHeader = serde_yaml::from_str(header)
        .map_err(|error| format!("The spec header could not be read: {error}."))?;
    let header = Header {
        id: header.id,
        title: header.title,
        area: String::new(),
        version: header.version,
        revision: header.revision,
        status: header.status,
        depends_on: header.depends_on,
        issues: header.issues,
        supersedes_issues: header.supersedes_issues,
    };
    Ok((header, body))
}

/// The summary of a spec file and its text as Markdown.
fn parse_spec<'a>(
    file: &SpecFile,
    content: &'a str,
) -> Result<(SpecSummary, Cow<'a, str>), String> {
    let (header, body) = if is_json(&file.entry.path) {
        let (header, body) = read_json(content)
            .map_err(|error| format!("The spec file could not be read: {error}."))?;
        (header, Cow::Owned(body))
    } else {
        let (header, body) = read_markdown(content)?;
        (header, Cow::Borrowed(body))
    };
    if header.id != file.stem {
        return Err(format!(
            "The file name and the spec ID in its header differ ({}).",
            header.id
        ));
    }
    let numbered = |heading| {
        section_text(&body, heading).map_or(0, |text| {
            entries(text)
                .iter()
                .filter(|entry| entry.id.is_some())
                .count()
        })
    };
    let summary = SpecSummary {
        id: header.id,
        title: header.title,
        area: file.area.clone(),
        version: header.version,
        revision: header.revision,
        status: header.status,
        issues: header.issues,
        depends_on: header.depends_on,
        supersedes_issues: header.supersedes_issues,
        purpose: section_text(&body, PURPOSE_HEADING)
            .unwrap_or_default()
            .trim()
            .to_string(),
        requirements: numbered(REQUIREMENTS_HEADING),
        acceptance: numbered(ACCEPTANCE_HEADING),
    };
    Ok((summary, body))
}

fn split_header(content: &str) -> Option<(&str, &str)> {
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    let mut lines = content.split_inclusive('\n');
    let first = lines.next().filter(|line| line.trim_end() == "---")?;
    let mut end = first.len();
    for line in lines {
        if line.trim_end() == "---" {
            return Some((&content[first.len()..end], &content[end + line.len()..]));
        }
        end += line.len();
    }
    None
}

/// Follows code fences, whose lines are never headings or items.
#[derive(Default)]
struct Fence(Option<(char, usize)>);

impl Fence {
    /// Whether `line` is part of a fenced block, its fences included.
    fn holds(&mut self, line: &str) -> bool {
        let text = line.trim();
        let marker = text.chars().next().unwrap_or(' ');
        let length = text.chars().take_while(|ch| *ch == marker).count();
        match self.0 {
            Some((open, opened)) => {
                if marker == open && length >= opened && length == text.chars().count() {
                    self.0 = None;
                }
                true
            }
            None if matches!(marker, '`' | '~') && length >= 3 => {
                // An info string with a backtick is inline code, not a fence.
                if marker == '`' && text[length..].contains('`') {
                    return false;
                }
                self.0 = Some((marker, length));
                true
            }
            None => false,
        }
    }
}

/// The text above the first `## ` heading and under each one, in order.
fn sections(body: &str) -> Vec<(Option<&str>, &str)> {
    let mut fence = Fence::default();
    let mut sections = Vec::new();
    let (mut heading, mut start, mut offset) = (None, 0, 0);
    for line in body.split_inclusive('\n') {
        let title = (!fence.holds(line))
            .then(|| line.strip_prefix("## "))
            .flatten();
        if let Some(title) = title {
            sections.push((heading, &body[start..offset]));
            heading = Some(title.trim());
            start = offset + line.len();
        }
        offset += line.len();
    }
    sections.push((heading, &body[start..]));
    sections
}

fn section_text<'a>(body: &'a str, wanted: &str) -> Option<&'a str> {
    sections(body)
        .into_iter()
        .find_map(|(heading, text)| (heading == Some(wanted)).then_some(text))
}

#[derive(Debug, PartialEq, Eq)]
struct RawEntry {
    id: Option<String>,
    text: String,
}

/// Splits a section into its numbered items and the text between them. Every
/// line of the section ends up in exactly one entry.
fn entries(section: &str) -> Vec<RawEntry> {
    let mut entries: Vec<RawEntry> = Vec::new();
    let mut fence = Fence::default();
    for line in section.lines() {
        let fenced = fence.holds(line);
        if let Some((id, rest)) = (!fenced).then(|| numbered_item(line)).flatten() {
            entries.push(RawEntry {
                id: Some(id),
                text: rest,
            });
            continue;
        }
        let continues = line.trim().is_empty() || line.starts_with([' ', '\t']);
        match entries.last_mut() {
            Some(entry) if entry.id.is_none() || continues => {
                entry.text.push('\n');
                // An item's own lines sit two columns in, under its text.
                let line = if entry.id.is_some() {
                    line.strip_prefix("  ").unwrap_or(line)
                } else {
                    line
                };
                entry.text.push_str(line);
            }
            _ => entries.push(RawEntry {
                id: None,
                text: line.to_string(),
            }),
        }
    }
    entries.retain(|entry| entry.id.is_some() || !entry.text.trim().is_empty());
    entries
}

/// `- **FR-001**: text` → (`FR-001`, `text`). The colon may also stand inside
/// the bold, and a note may follow the number in either place.
fn numbered_item(line: &str) -> Option<(String, String)> {
    let bold = line
        .strip_prefix("- ")
        .or_else(|| line.strip_prefix("* "))?
        .trim_start()
        .strip_prefix("**")?;
    let length = bold
        .find(|ch: char| !(ch.is_ascii_alphanumeric() || matches!(ch, '-' | '.')))
        .unwrap_or(bold.len());
    let id = bold[..length].trim_end_matches(['.', '-']);
    let prefix = id.split('-').next().unwrap_or_default();
    if !id.contains('-')
        || prefix.is_empty()
        || !prefix.chars().all(|ch| ch.is_ascii_uppercase())
        || !id.contains(|ch: char| ch.is_ascii_digit())
    {
        return None;
    }
    let rest = &bold[id.len()..];
    let text = |rest: &str| rest.trim_start_matches([':', '：', ' ']).to_string();
    let inside = text(rest);
    let rest = match inside.strip_prefix("**") {
        Some(after) => text(after),
        // The bold goes on after the number: keep it bold.
        None => format!("**{inside}"),
    };
    Some((id.to_string(), rest))
}

/// The sections people read first, then everything else the file holds.
fn detail_sections(body: &str, progress: &BTreeMap<String, CriterionProgress>) -> Vec<SpecSection> {
    let mut sections: Vec<SpecSection> = sections(body)
        .into_iter()
        .filter(|(heading, text)| heading.is_some() || !text.trim().is_empty())
        .map(|(heading, text)| {
            let kind = heading.map_or(SpecSectionKind::Other, SpecSectionKind::of);
            SpecSection {
                kind,
                heading: heading.map(str::to_string),
                entries: entries(text)
                    .into_iter()
                    .map(|entry| SpecEntry {
                        nodes: markdown_to_tree(&entry.text),
                        progress: entry
                            .id
                            .as_ref()
                            .filter(|_| kind.holds_criteria())
                            .and_then(|id| progress.get(id).cloned()),
                        id: entry.id,
                    })
                    .collect(),
            }
        })
        .collect();
    // Stable: sections of one kind keep the file's order.
    sections.sort_by_key(|section| section.kind as u8);
    sections
}

fn github_url(owner: &str, repo: &str, branch: &str, path: &str) -> Option<String> {
    let mut url = reqwest::Url::parse("https://github.com").ok()?;
    url.path_segments_mut()
        .ok()?
        .extend([owner, repo, "blob"])
        .extend(branch.split('/'))
        .extend(path.split('/'));
    Some(url.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(repo: &Path, args: &[&str]) {
        let output = gwt_core::process::hidden_command("git")
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(repo)
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn write(repo: &Path, path: &str, content: &str) {
        let path = repo.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    fn commit(repo: &Path) {
        git(repo, &["add", "-A"]);
        git(repo, &["commit", "-q", "--allow-empty", "-m", "commit"]);
    }

    fn repository() -> tempfile::TempDir {
        let temp = tempfile::tempdir().unwrap();
        git(temp.path(), &["init", "-q", "-b", "work"]);
        temp
    }

    fn spec(id: &str, title: &str, body: &str) -> String {
        format!(
            "---\nid: {id}\ntitle: {title}\narea: core\nversion: 3\nrevision: 2\nstatus: current\ndepends_on:\n  - other\nissues:\n  - 7\n  - 9\nsupersedes_issues: []\n---\n\n{body}"
        )
    }

    const BODY: &str = "## 目的と対象範囲\n\nWhy it **exists**.\n\n## 対象外\n\n- **FR-900**: not counted here\n\n## 機能要件\n\n### Reading\n\n- **FR-001**: first\n  - nested\n- **FR-002:** colon inside\n- plain bullet\n- **FR-H1-3**（moved）: with a note\n\n```text\n## 受け入れ基準\n- **FR-999**: an example\n```\n\n## 受け入れ基準\n\n- **AC-001**: passes\n\n## 非機能要件\n\nなし\n";

    fn ids(section: &SpecSection) -> Vec<Option<&str>> {
        section
            .entries
            .iter()
            .map(|entry| entry.id.as_deref())
            .collect()
    }

    #[test]
    fn the_list_comes_from_the_fetched_branch_and_not_from_the_checkout() {
        let temp = repository();
        let repo = temp.path();
        write(repo, "specs/core/alpha.md", &spec("alpha", "Alpha", BODY));
        write(repo, "specs/README.md", "# specs\n");
        write(repo, "specs/core/alpha.bind.yaml", "spec: alpha\n");
        write(repo, "specs/core/deep/note.md", "not a spec\n");
        commit(repo);
        // Without any fetched branch the repository's own HEAD is read.
        let view = load_specs_view(repo).unwrap();
        assert_eq!(view.source.branch, None);
        assert_eq!(view.specs.len(), 1);
        assert!(view.unreadable.is_empty(), "{:?}", view.unreadable);

        git(repo, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        assert_eq!(
            load_specs_view(repo).unwrap().source.branch.as_deref(),
            Some("main")
        );
        git(repo, &["update-ref", "refs/remotes/origin/develop", "HEAD"]);
        // A later commit and an unfinished edit are not the current spec.
        write(repo, "specs/gui/beta.md", &spec("beta", "Beta", BODY));
        commit(repo);
        write(repo, "specs/core/alpha.md", "being rewritten");

        let view = load_specs_view(repo).unwrap();
        assert_eq!(view.source.branch.as_deref(), Some("develop"));
        assert_eq!(view.source.commit.len(), 40);
        let [alpha] = view.specs.as_slice() else {
            panic!("only the spec on develop: {:?}", view.specs);
        };
        assert_eq!(
            (alpha.id.as_str(), alpha.title.as_str(), alpha.area.as_str()),
            ("alpha", "Alpha", "core")
        );
        assert_eq!((alpha.version, alpha.revision), (3, 2));
        assert_eq!(alpha.issues, [7, 9]);
        assert_eq!(alpha.purpose, "Why it **exists**.");
        assert_eq!((alpha.requirements, alpha.acceptance), (3, 1));

        assert!(matches!(
            load_spec_detail(repo, "beta", None, |_, _| BTreeMap::new()),
            Err(SpecsRefusal::Missing(message)) if message.contains("no longer in develop")
        ));
    }

    #[test]
    fn an_issue_reads_only_the_rules_it_takes_care_of() {
        let temp = repository();
        let repo = temp.path();
        write(repo, "specs/core/alpha.md", &spec("alpha", "Alpha", BODY));
        write(repo, "specs/gui/beta.md", &spec("beta", "Beta", BODY));
        commit(repo);
        let read = |body: &str| {
            load_claimed_specs(repo, &crate::spec_assignments::spec_claims(body)).unwrap()
        };
        let specs = read(
            "Spec: `specs/core/alpha.md` AC-001, FR-002, FR-001, FR-404 · `specs/gone.md` FR-001",
        );
        let [alpha] = specs.as_slice() else {
            panic!("only the spec that is named and there: {specs:?}");
        };
        assert_eq!(
            (alpha.id.as_str(), alpha.title.as_str()),
            ("alpha", "Alpha")
        );
        let rules: Vec<&str> = alpha.rules.iter().map(|rule| rule.id.as_str()).collect();
        assert_eq!(rules, ["FR-001", "FR-002", "AC-001"], "in the spec's order");
        assert_eq!(alpha.rules[2].nodes, markdown_to_tree("passes"));
        // An Issue without the line asks Git nothing.
        let plain = tempfile::tempdir().unwrap();
        assert_eq!(
            load_claimed_specs(plain.path(), &SpecClaims::new()),
            Ok(Vec::new())
        );
    }

    const SAMPLE: &str = include_str!("../../../scripts/fixtures/spec-file/sample.json");
    const SAMPLE_BODY: &str = include_str!("../../../scripts/fixtures/spec-file/sample.body.txt");

    /// spec-management AC-042 and AC-044: JSON is shown as the Markdown it
    /// stands for, and what cannot be read stays in the list with its place.
    #[test]
    fn json_is_shown_like_markdown_and_never_vanishes() {
        let temp = repository();
        let repo = temp.path();
        write(repo, "specs/core/sample.json", SAMPLE);
        write(
            repo,
            "specs/gui/beta.md",
            &spec("beta", "Beta", SAMPLE_BODY),
        );
        write(repo, "specs/gui/cut.json", &SAMPLE[..600]);
        write(
            repo,
            "specs/gui/typed.json",
            &SAMPLE.replacen("\"version\": 3", "\"version\": \"3\"", 1),
        );
        write(repo, "specs/gui/moved.json", SAMPLE);
        write(repo, "specs/rules.json", "{}");
        commit(repo);
        let view = load_specs_view(repo).unwrap();
        let [sample, beta] = view.specs.as_slice() else {
            panic!("{:?}", view.specs);
        };
        assert_eq!(
            (sample.id.as_str(), sample.version, sample.revision),
            ("sample", 3, 2)
        );
        assert_eq!(
            (sample.issues.as_slice(), sample.requirements),
            (&[8153][..], 7)
        );
        assert_eq!(
            (beta.requirements, beta.acceptance),
            (sample.requirements, 2)
        );
        let reasons: Vec<(&str, &str)> = view
            .unreadable
            .iter()
            .map(|spec| (spec.path.as_str(), spec.reason.as_str()))
            .collect();
        assert_eq!(reasons.len(), 3, "{reasons:?}");
        assert!(reasons[0].0 == "specs/gui/cut.json" && reasons[0].1.contains(" at line "));
        assert!(reasons[1].1.contains("differ (sample)"), "{reasons:?}");
        assert!(reasons[2].1.contains("\"version\" is not a whole number"));

        let sections = |id: &str| {
            load_spec_detail(repo, id, None, |_, _| BTreeMap::new())
                .unwrap()
                .sections
        };
        assert_eq!(sections("sample"), sections("beta"));
        // An Issue may still name the file it was before.
        for path in ["specs/core/sample.md", "specs/core/sample.json"] {
            let body = format!("Spec: {path} FR-001");
            let claims = crate::spec_assignments::spec_claims(&body);
            let claimed = load_claimed_specs(repo, &claims).unwrap();
            assert_eq!(claimed[0].rules.len(), 1, "{path}");
            let criteria = load_criteria(repo, &BTreeSet::from([path.to_string()])).unwrap();
            assert!(criteria["specs/core/sample"].contains_key("AC-001"));
        }
    }

    #[test]
    fn a_broken_file_is_named_and_does_not_hide_the_others() {
        let temp = repository();
        let repo = temp.path();
        write(repo, "specs/core/alpha.md", &spec("alpha", "Alpha", BODY));
        write(repo, "specs/core/plain.md", "# No header\n");
        write(
            repo,
            "specs/core/renamed.md",
            &spec("old-name", "Old", BODY),
        );
        write(repo, "specs/core/yaml.md", "---\nid: [yaml\n---\n");
        write(repo, "specs/gui/alpha.md", &spec("alpha", "Copy", BODY));
        commit(repo);
        let view = load_specs_view(repo).unwrap();
        assert_eq!(view.specs.len(), 1);
        assert_eq!(view.specs[0].title, "Alpha");
        let named: Vec<(&str, &str)> = view
            .unreadable
            .iter()
            .map(|file| (file.path.as_str(), file.reason.as_str()))
            .collect();
        assert_eq!(named.len(), 4, "{named:?}");
        assert!(named[0].1.contains("does not start with a spec header"));
        assert!(named[1].1.contains("old-name"));
        assert!(named[2].1.contains("could not be read"));
        assert_eq!(named[3].0, "specs/gui/alpha.md");
        assert!(named[3].1.contains("already uses the ID alpha"));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_among_the_specs_is_passed_over() {
        let temp = repository();
        let repo = temp.path();
        write(repo, "specs/core/alpha.md", &spec("alpha", "Alpha", BODY));
        std::os::unix::fs::symlink("alpha.md", repo.join("specs/core/link.md")).unwrap();
        commit(repo);
        let view = load_specs_view(repo).unwrap();
        assert_eq!((view.specs.len(), view.unreadable.len()), (1, 0));
    }

    #[test]
    fn the_detail_keeps_every_line_and_numbers_the_items() {
        let temp = repository();
        let repo = temp.path();
        write(repo, "specs/core/alpha.md", &spec("alpha", "Alpha", BODY));
        write(
            repo,
            "specs/core/free.md",
            &spec("free", "Free", "## Overview\n\nWritten another way.\n"),
        );
        commit(repo);
        git(repo, &["update-ref", "refs/remotes/origin/develop", "HEAD"]);
        let github = Some(("example".to_string(), "repo".to_string()));
        let mut asked = None;
        let detail = load_spec_detail(repo, "alpha", github.clone(), |path, criteria| {
            asked = Some((path.to_string(), criteria.clone()));
            BTreeMap::new()
        })
        .unwrap();
        // The spec's criteria are asked about once, without the examples and
        // without the numbers of other sections.
        let (path, criteria) = asked.unwrap();
        assert_eq!(path, "specs/core/alpha.md");
        assert_eq!(
            criteria.keys().collect::<Vec<_>>(),
            ["AC-001", "FR-001", "FR-002", "FR-H1-3"]
        );
        assert_eq!(
            detail.url.as_deref(),
            Some("https://github.com/example/repo/blob/develop/specs/core/alpha.md")
        );
        let kinds: Vec<_> = detail.sections.iter().map(|section| section.kind).collect();
        assert_eq!(
            kinds,
            [
                SpecSectionKind::Purpose,
                SpecSectionKind::Requirements,
                SpecSectionKind::Acceptance,
                SpecSectionKind::NonFunctional,
                SpecSectionKind::Other
            ]
        );
        assert_eq!(detail.sections[4].heading.as_deref(), Some("対象外"));
        assert_eq!(
            ids(&detail.sections[1]),
            [
                None,
                Some("FR-001"),
                Some("FR-002"),
                None,
                Some("FR-H1-3"),
                None
            ]
        );
        let text = serde_json::to_string(&detail.sections[1]).unwrap();
        for kept in [
            "Reading",
            "nested",
            "colon inside",
            "plain bullet",
            "with a note",
            "FR-999",
        ] {
            assert!(text.contains(kept), "{kept} is lost: {text}");
        }
        assert_eq!(ids(&detail.sections[3]), [None]);

        // A spec written under other headings is shown whole.
        let free = load_spec_detail(repo, "free", github, |_, _| BTreeMap::new()).unwrap();
        assert_eq!(free.sections[0].kind, SpecSectionKind::Other);
        assert!(serde_json::to_string(&free.sections)
            .unwrap()
            .contains("Written another way."));
    }

    #[test]
    fn numbers_are_read_in_the_forms_specs_use() {
        let parsed = |line| numbered_item(line).map(|(id, text)| format!("{id}|{text}"));
        assert_eq!(parsed("- **AC-1**: a").as_deref(), Some("AC-1|a"));
        assert_eq!(parsed("- **AC-12a:** a").as_deref(), Some("AC-12a|a"));
        assert_eq!(
            parsed("- **AC-1**（x）：a").as_deref(),
            Some("AC-1|（x）：a")
        );
        assert_eq!(
            parsed("- **AC-1 — name**: a").as_deref(),
            Some("AC-1|**— name**: a")
        );
        assert_eq!(parsed("- **Claude-3**: a"), None);
        assert_eq!(parsed("- **term**: a"), None);
        assert_eq!(parsed("text **AC-1**: a"), None);
    }

    #[test]
    fn a_repository_without_specs_or_commits_says_so() {
        let temp = repository();
        assert!(load_specs_view(temp.path())
            .unwrap_err()
            .message()
            .contains("no commits yet"));
        commit(temp.path());
        let view = load_specs_view(temp.path()).unwrap();
        assert!(view.specs.is_empty() && view.unreadable.is_empty());

        let plain = tempfile::tempdir().unwrap();
        assert!(load_specs_view(plain.path())
            .unwrap_err()
            .message()
            .contains("not a Git repository"));
    }

    fn numbered(items: &[(&str, &str)]) -> String {
        let items: String = items
            .iter()
            .map(|(id, text)| format!("- **{id}**: {text}\n"))
            .collect();
        format!("## 機能要件\n\n{items}")
    }

    #[test]
    fn a_number_with_two_texts_is_told_from_a_repeated_one() {
        let criteria = criteria(&numbered(&[
            ("FR-001", "same"),
            ("FR-001", "same"),
            ("FR-002", "one"),
            ("FR-002", "another"),
        ]));
        assert_eq!(criteria["FR-001"].len(), 1);
        assert_eq!(criteria["FR-002"].len(), 2);
    }
}
