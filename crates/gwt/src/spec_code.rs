//! The specifications of a working copy and the code that names them, and
//! what the task on its branch decided about them (SPEC spec-management
//! FR-043 to FR-050).
//!
//! `gwt-spec-links` holds the rules. This reads the files as they are now in
//! the working copy, the agent's own unfinished edits included, and keeps the
//! decision of the branch on this device.

use std::{
    collections::BTreeSet,
    io,
    path::{Path, PathBuf},
};

use gwt_spec_links::{
    id_of_path, is_json, is_read, is_reason, parse, read_json, words, Corpus, Links, Spec, Specs,
    Statement,
};
use serde::{Deserialize, Serialize};

/// How many sessions of one branch are remembered as told.
const TOLD_SESSIONS: usize = 8;

/// The specifications of a working copy, each with the words of its file.
#[derive(Debug, Default)]
pub struct SpecFiles {
    read: Vec<(Spec, String)>,
    /// Files that are not used, with the reason.
    pub unreadable: Vec<(String, String)>,
}

impl SpecFiles {
    pub fn read(root: &Path) -> io::Result<Self> {
        let mut files = Self::default();
        for name in paths(root)? {
            let text = std::fs::read_to_string(root.join(&name))?;
            match parse(&name, &text) {
                // As on the Specs screen, the first by path is the one.
                Some(spec) if files.read.iter().any(|(read, _)| read.id == spec.id) => {
                    let reason = format!("another file already uses the ID {}", spec.id);
                    files.unreadable.push((name, reason));
                }
                Some(spec) => files.read.push((spec, words(&name, &text).into_owned())),
                None if is_json(&name) => {
                    let reason = read_json(&text)
                        .err()
                        .unwrap_or_else(|| "its \"id\" is not the file name".to_string());
                    files.unreadable.push((name, reason));
                }
                None => {}
            }
        }
        Ok(files)
    }

    pub fn is_empty(&self) -> bool {
        self.read.is_empty()
    }

    /// Why nothing is known of a specification: its file cannot be read, or
    /// there is none.
    pub fn missing(&self, id: &str) -> String {
        self.broken(id)
            .unwrap_or_else(|| format!("this project has no specification `{id}`"))
    }

    fn broken(&self, id: &str) -> Option<String> {
        self.unreadable
            .iter()
            .find(|(path, _)| id_of_path(path) == Some(id))
            .map(|(path, reason)| format!("{path} cannot be read: {reason}"))
    }

    pub fn specs(&self) -> Specs {
        Specs::new(self.read.iter().map(|(spec, _)| spec.clone()))
    }

    pub fn corpus(&self) -> Corpus {
        Corpus::new(self.read.iter().map(|(spec, text)| (spec, text.as_str())))
    }
}

/// The files of a working copy that are in the place of a specification.
pub fn paths(root: &Path) -> io::Result<Vec<String>> {
    let mut paths = Vec::new();
    for area in folder(&root.join("specs"))? {
        let files = folder(&area)?;
        let names = files.iter().filter_map(|path| relative(root, path));
        paths.extend(names.filter(|name| id_of_path(name).is_some()));
    }
    Ok(paths)
}

/// What is in a folder; nothing when it is a file or not there.
fn folder(path: &Path) -> io::Result<Vec<PathBuf>> {
    let mut paths: Vec<PathBuf> = match std::fs::read_dir(path) {
        Ok(entries) => entries
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<io::Result<_>>()?,
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            Vec::new()
        }
        Err(error) => return Err(error),
    };
    paths.sort();
    Ok(paths)
}

/// The path from the root of the working copy, with `/`.
pub fn relative(root: &Path, path: &Path) -> Option<String> {
    let path = path.strip_prefix(root).ok()?;
    let parts: Option<Vec<&str>> = path.iter().map(|part| part.to_str()).collect();
    Some(parts?.join("/"))
}

/// Reads the comments of every file git does not ignore.
pub fn read_links(root: &Path, specs: &Specs) -> io::Result<Links> {
    let mut links = Links::default();
    let listed = git(
        root,
        &[
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ],
    )
    .ok_or_else(|| io::Error::other("git could not list the files of this project"))?;
    let paths: BTreeSet<&str> = listed.split('\0').filter(|path| is_read(path)).collect();
    for path in paths {
        // A file that is gone or is not text names nothing.
        if let Ok(text) = std::fs::read_to_string(root.join(path)) {
            links.read_file(specs, path, &text);
        }
    }
    Ok(links)
}

pub(crate) fn git(root: &Path, arguments: &[&str]) -> Option<String> {
    let output = gwt_core::process::hidden_command("git")
        .args(arguments)
        .current_dir(root)
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

/// What the task on a branch decided (FR-048), on this device only.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decision {
    /// `specs/<area>/<id>.md` with the criteria the code is brought in line
    /// with, as the pull request will say it.
    #[serde(default)]
    pub specs: Vec<String>,
    #[serde(default)]
    pub unchanged: Option<String>,
    /// Sessions that have been told that a decision is missing.
    #[serde(default)]
    pub told: Vec<String>,
    /// Where the branch left the shared one when this was written. A branch
    /// that starts again under the same name leaves it somewhere else.
    #[serde(default)]
    left_at: Option<String>,
}

impl Decision {
    pub fn is_made(&self) -> bool {
        !self.specs.is_empty() || self.unchanged.is_some()
    }

    /// The lines of FR-044.
    pub fn lines(&self) -> Vec<String> {
        let mut lines: Vec<String> = self
            .specs
            .iter()
            .map(|spec| format!("Spec: {spec}"))
            .collect();
        lines.extend(
            self.unchanged
                .iter()
                .map(|reason| format!("Spec unchanged: {reason}")),
        );
        lines
    }

    /// A decision from what an agent names: a specification by its ID or its
    /// path, with the criteria behind it, and a reason.
    pub fn from_names(
        files: &SpecFiles,
        named: &[String],
        unchanged: Option<&str>,
    ) -> Result<Self, String> {
        let specs = files.specs();
        let mut decision = Self::default();
        for name in named {
            let mut words = name.split_whitespace();
            let first = words.next().unwrap_or_default().trim_end_matches(',');
            let id = id_of_path(first).unwrap_or(first);
            let spec =
                specs
                    .by_id
                    .get(id)
                    .filter(|spec| spec.current)
                    .ok_or_else(|| match files.broken(id) {
                        Some(reason) => reason,
                        None => format!("`{first}` is no current specification of this project"),
                    })?;
            let criteria: Vec<&str> = words
                .flat_map(|word| word.split(','))
                .filter(|word| !word.is_empty())
                .collect();
            if let Some(missing) = criteria
                .iter()
                .find(|criterion| !spec.criteria.contains_key(**criterion))
            {
                return Err(format!("{} has no {missing}", spec.path));
            }
            if criteria.is_empty() {
                return Err(format!(
                    "name the criteria the code is brought in line with, as in `{} FR-001`",
                    spec.path
                ));
            }
            decision
                .specs
                .push(format!("{} {}", spec.path, criteria.join(", ")));
        }
        if let Some(reason) = unchanged {
            let reason = reason.split_whitespace().collect::<Vec<_>>().join(" ");
            if !is_reason(&reason) {
                return Err("`unchanged` needs the reason in a sentence".to_string());
            }
            decision.unchanged = Some(reason);
        }
        if decision.is_made() {
            Ok(decision)
        } else {
            Err("give `specs` or `unchanged`".to_string())
        }
    }
}

/// The record of the branch that is checked out at `root`. A detached commit
/// has none.
fn record_path(root: &Path) -> Option<PathBuf> {
    let branch = git(root, &["symbolic-ref", "--quiet", "--short", "HEAD"])?;
    let name: String = branch
        .trim()
        .bytes()
        .map(|byte| match byte {
            b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' => char::from(byte).to_string(),
            // Unlike names stay unlike, also where a disk ignores case.
            other => format!("%{other:02x}"),
        })
        .collect();
    Some(
        gwt_core::paths::gwt_project_dir_for_repo_path(root)
            .join("spec-decisions")
            .join(format!("{name}.json")),
    )
}

/// The commit of the shared branch that the work on this one stands on.
/// Merging the shared branch in does not move it. It moves when the work has
/// landed, when the branch starts again, and when it is rebased. `None` when
/// the shared branch is not known here.
fn left_shared_branch_at(root: &Path) -> Option<String> {
    let shared = format!(
        "origin/{}",
        gwt_git::known_integration_base_branch(root)?.trim()
    );
    let own = git(
        root,
        &[
            "log",
            "--first-parent",
            "--format=%P",
            "HEAD",
            "--not",
            &shared,
            "--",
        ],
    )?;
    match own.lines().last() {
        Some(parents) => parents.split_whitespace().next().map(str::to_string),
        None => git(root, &["rev-parse", "HEAD"]).map(|head| head.trim().to_string()),
    }
}

/// What the work on the branch decided; nothing when it did not, when the
/// record is of earlier work under the same branch name, or when it cannot be
/// read.
pub fn load_decision(root: &Path) -> Decision {
    record_path(root)
        .and_then(|path| std::fs::read(path).ok())
        .and_then(|bytes| serde_json::from_slice::<Decision>(&bytes).ok())
        .filter(|decision| decision.left_at == left_shared_branch_at(root))
        .unwrap_or_default()
}

pub fn save_decision(root: &Path, decision: &Decision) -> io::Result<()> {
    let path =
        record_path(root).ok_or_else(|| io::Error::other("this working copy is on no branch"))?;
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let decision = Decision {
        left_at: left_shared_branch_at(root),
        ..decision.clone()
    };
    gwt_core::atomic_file::write_atomic(&path, &serde_json::to_vec_pretty(&decision)?)
}

/// Whether this session hears now, for the first time, that a decision is
/// missing. A record that cannot be written counts as told: a hint must not
/// come back with every edit.
pub fn first_time_told(root: &Path, session: &str) -> bool {
    let mut decision = load_decision(root);
    if decision.told.iter().any(|told| told == session) {
        return false;
    }
    decision.told.push(session.to_string());
    let extra = decision.told.len().saturating_sub(TOLD_SESSIONS);
    decision.told.drain(..extra);
    save_decision(root, &decision).is_ok()
}

/// The last commit that the branch and the shared one have in common.
pub(crate) fn merge_base(root: &Path) -> Option<String> {
    let shared = format!("origin/{}", gwt_git::known_integration_base_branch(root)?);
    let base = git(root, &["merge-base", "HEAD", shared.trim()])?;
    Some(base.trim().to_string())
}

/// Whether the branch changes a specification file, committed or not.
pub fn branch_changes_a_spec(root: &Path) -> bool {
    let base = merge_base(root).unwrap_or_else(|| "HEAD".to_string());
    let changed = git(
        root,
        &["diff", "--name-only", "-z", base.trim(), "--", "specs"],
    );
    let new = git(
        root,
        &[
            "ls-files",
            "-z",
            "--others",
            "--exclude-standard",
            "--",
            "specs",
        ],
    );
    [changed, new]
        .iter()
        .flatten()
        .flat_map(|paths| paths.split('\0'))
        .any(|path| id_of_path(path).is_some())
}

/// A pull request text with the decision of the branch, where the text does
/// not say one itself.
pub fn with_decision(root: &Path, body: &str) -> String {
    let decision = load_decision(root);
    if !decision.is_made() || !Statement::parse(body).is_empty() {
        return body.to_string();
    }
    format!("{}\n\n{}\n", body.trim_end(), decision.lines().join("\n"))
}
