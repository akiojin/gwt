//! Reads one commit of a Git repository, for the pull request check.

use std::{
    borrow::Cow,
    collections::BTreeMap,
    io::{Read, Write},
    path::Path,
    process::{Command, Stdio},
};

use gwt_spec_links::{
    change::ChangedFile, id_of_path, is_read, parse, words, Corpus, Links, Spec, Specs, Statement,
};

type Result<T> = std::result::Result<T, String>;

/// The check runs on a runner, without a window to hide, and builds without
/// `gwt-core`.
#[allow(clippy::disallowed_methods)]
fn command() -> Command {
    Command::new("git")
}

fn git(root: &Path, arguments: &[&str]) -> Result<Vec<u8>> {
    let output = command()
        .arg("-C")
        .arg(root)
        .args(["-c", "core.quotePath=false"])
        .args(arguments)
        .output()
        .map_err(|error| format!("git does not start: {error}"))?;
    if output.status.success() {
        return Ok(output.stdout);
    }
    let reason = String::from_utf8_lossy(&output.stderr);
    Err(format!(
        "git {}: {}",
        arguments.first().unwrap_or(&""),
        reason.trim()
    ))
}

/// The text of many files of one commit. A file that is not text is left out.
fn read(root: &Path, revision: &str, paths: &[String]) -> Result<BTreeMap<String, String>> {
    let mut texts = BTreeMap::new();
    if paths.is_empty() {
        return Ok(texts);
    }
    let mut child = command()
        .arg("-C")
        .arg(root)
        .args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|error| format!("git does not start: {error}"))?;
    let asked: String = paths
        .iter()
        .map(|path| format!("{revision}:{path}\n"))
        .collect();
    let mut input = child.stdin.take().expect("piped");
    // Git answers while it is asked, so the two must not wait for each other.
    let asking = std::thread::spawn(move || input.write_all(asked.as_bytes()));
    let mut answers = Vec::new();
    child
        .stdout
        .take()
        .expect("piped")
        .read_to_end(&mut answers)
        .map_err(|error| error.to_string())?;
    let _ = asking.join();
    child.wait().map_err(|error| error.to_string())?;
    let mut rest = answers.as_slice();
    for path in paths {
        let Some(end) = rest.iter().position(|byte| *byte == b'\n') else {
            break;
        };
        let header = String::from_utf8_lossy(&rest[..end]).into_owned();
        rest = &rest[end + 1..];
        let mut fields = header.split(' ');
        let (_, kind, size) = (fields.next(), fields.next(), fields.next());
        let Some(size) = size.and_then(|size| size.parse::<usize>().ok()) else {
            continue;
        };
        if kind == Some("blob") {
            if let Ok(text) = std::str::from_utf8(&rest[..size]) {
                texts.insert(path.clone(), text.to_string());
            }
        }
        rest = &rest[(size + 1).min(rest.len())..];
    }
    Ok(texts)
}

fn listed(output: Vec<u8>) -> Vec<String> {
    output
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
        .map(|name| String::from_utf8_lossy(name).into_owned())
        .collect()
}

/// The specifications of one commit and the code that names them.
pub struct Snapshot {
    pub specs: Specs,
    pub corpus: Corpus,
    pub links: Links,
}

impl Snapshot {
    pub fn read(root: &Path, revision: &str) -> Result<Self> {
        let asked = format!("{revision}^{{commit}}");
        let commit = git(root, &["rev-parse", "--verify", "--quiet", &asked])
            .map_err(|_| format!("cannot read commit {revision}"))?;
        let commit = String::from_utf8_lossy(&commit).trim().to_string();
        let files = listed(git(
            root,
            &["ls-tree", "-r", "--name-only", "-z", "--full-tree", &commit],
        )?);
        let wanted: Vec<String> = files
            .into_iter()
            .filter(|path| id_of_path(path).is_some() || is_read(path))
            .collect();
        let texts = read(root, &commit, &wanted)?;
        let specs: Vec<(Spec, Cow<str>)> = texts
            .iter()
            .filter_map(|(path, text)| Some((parse(path, text)?, words(path, text))))
            .collect();
        let corpus = Corpus::new(specs.iter().map(|(spec, text)| (spec, text.as_ref())));
        let specs = Specs::new(specs.into_iter().map(|(spec, _)| spec));
        let mut links = Links::default();
        for (path, text) in &texts {
            links.read_file(&specs, path, text);
        }
        Ok(Self {
            specs,
            corpus,
            links,
        })
    }
}

/// The files that differ between two commits, with their changed lines.
pub fn changed_files(root: &Path, base: &str, head: &str) -> Result<Vec<ChangedFile>> {
    let names = listed(git(
        root,
        &["diff", "--name-only", "-z", "--no-renames", base, head],
    )?);
    let before = read(root, base, &names)?;
    let after = read(root, head, &names)?;
    let diff = git(
        root,
        &[
            "diff",
            "--unified=0",
            "--no-renames",
            "--no-color",
            "--no-ext-diff",
            base,
            head,
        ],
    )?;
    let diff = String::from_utf8_lossy(&diff);
    let mut files: BTreeMap<String, ChangedFile> = names
        .into_iter()
        .map(|path| {
            let file = ChangedFile {
                before: before.get(&path).cloned(),
                after: after.get(&path).cloned(),
                path: path.clone(),
                ..ChangedFile::default()
            };
            (path, file)
        })
        .collect();
    let mut path = String::new();
    // Lines of the current hunk still to come: content may look like a header.
    let mut content = 0;
    for line in diff.lines() {
        if content > 0 && line.starts_with(['+', '-']) {
            content -= 1;
            continue;
        }
        if let Some(name) = line.strip_prefix("--- a/") {
            path = name.trim_end_matches('\t').to_string();
        } else if let Some(name) = line.strip_prefix("+++ b/") {
            path = name.trim_end_matches('\t').to_string();
        } else if let Some((removed, added)) = hunk(line) {
            content = removed.len() + added.len();
            if let Some(file) = files.get_mut(&path) {
                file.removed.extend(removed);
                file.added.extend(added);
            }
        }
    }
    Ok(files.into_values().collect())
}

/// `@@ -12,3 +14 @@`: the lines removed and the lines added.
fn hunk(line: &str) -> Option<(std::ops::Range<usize>, std::ops::Range<usize>)> {
    let (removed, rest) = line.strip_prefix("@@ -")?.split_once(" +")?;
    let (added, _) = rest.split_once(" @@")?;
    let range = |text: &str| -> Option<std::ops::Range<usize>> {
        let (start, count) = text.split_once(',').unwrap_or((text, "1"));
        let start: usize = start.parse().ok()?;
        Some(start..start + count.parse::<usize>().ok()?)
    };
    Some((range(removed)?, range(added)?))
}

/// What the commits between two revisions say.
pub fn commit_statement(root: &Path, base: &str, head: &str) -> Result<Statement> {
    let range = format!("{base}..{head}");
    let messages = git(root, &["log", "--format=%B", &range])?;
    Ok(Statement::parse(&String::from_utf8_lossy(&messages)))
}
