//! Putting a folder that is not under Git under it, before gwt opens it
//! (workspace-initialization FR-058 and FR-071 to FR-073).
//!
//! Every file goes into the first record except the ones that must not: what
//! may hold a secret, what a tool makes again, and what GitHub does not take.
//! [`look`] tells which ones those are and writes nothing into the folder.
//! [`start`] makes the record beside the folder's files and puts it in place in
//! one step, so a failure leaves the folder as it was.

use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};

use serde::Serialize;

use crate::setup_checks::Probe;

/// More than this is a folder of many things, not of one project.
const FILE_LIMIT: usize = 20_000;
/// GitHub warns about files over 50 MB and refuses the ones over 100 MB.
const LARGE_BYTES: u64 = 50_000_000;
/// How much of a file is searched for keys.
const SEARCHED_BYTES: u64 = 1_000_000;
/// Left-out files named on the screen. The rest are counted.
const NAMED_LIMIT: usize = 50;

/// Folders and files that tools make again, wherever they are.
const MADE_AGAIN: [&str; 9] = [
    "node_modules/",
    ".venv/",
    "venv/",
    "__pycache__/",
    ".gradle/",
    ".next/",
    ".gwt-git-*/",
    ".DS_Store",
    "Thumbs.db",
];
/// The same at the top of a project of one kind: the file that tells the kind,
/// and what its tools make again.
const MADE_AGAIN_BY_KIND: [(&str, &[&str]); 3] = [
    ("Cargo.toml", &["/target/"]),
    ("pom.xml", &["/target/"]),
    (
        "ProjectSettings/ProjectVersion.txt",
        &[
            "/[Ll]ibrary/",
            "/[Tt]emp/",
            "/[Oo]bj/",
            "/[Ll]ogs/",
            "/[Uu]ser[Ss]ettings/",
        ],
    ),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LeftOutReason {
    /// Its name or its text looks like a password or a key.
    Secret,
    /// A tool makes it again.
    MadeAgain,
    /// Too large for GitHub.
    Large,
    /// It is a Git repository of its own.
    Repository,
    /// It could not be read, so what it holds is not known.
    Unreadable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LeftOut {
    pub path: String,
    pub why: LeftOutReason,
}

/// What the first record of a folder would hold.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct FirstRecord {
    pub files: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub left_out: Vec<LeftOut>,
    /// Left-out files that `left_out` does not name.
    pub more_left_out: usize,
    /// Why this folder is not put under Git from here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
}

/// Look at `folder`. Nothing is written into it.
pub fn look(folder: &Path, probe: &Probe) -> FirstRecord {
    match examine(folder, probe) {
        Ok((files, mut left_out)) => {
            let more_left_out = left_out.len().saturating_sub(NAMED_LIMIT);
            left_out.truncate(NAMED_LIMIT);
            FirstRecord {
                files,
                left_out,
                more_left_out,
                refused: None,
            }
        }
        Err(reason) => FirstRecord {
            refused: Some(reason),
            ..Default::default()
        },
    }
}

/// Put `folder` under Git. With `github`, also make a private repository of
/// that name and send the record there. Asking again after a failure goes on
/// from what is done.
pub fn start(folder: &Path, github: Option<&str>, probe: &Probe) -> Result<(), String> {
    if let Some(name) = github {
        if !repository_name_is_valid(name) {
            return Err("Use letters, digits, hyphens, underscores and dots in the name.".into());
        }
    }
    if !folder.is_dir() {
        return Err("This folder no longer exists. Choose another one.".into());
    }
    if matches!(
        gwt_git::detect_repo_type(folder),
        gwt_git::RepoType::NonRepo
    ) {
        record(folder, probe)?;
    }
    github.map_or(Ok(()), |name| put_on_github(folder, name, probe))
}

fn repository_name_is_valid(name: &str) -> bool {
    !matches!(name, "" | "." | "..")
        && name.len() <= 100
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn text(path: &Path) -> Result<&str, String> {
    path.to_str()
        .ok_or_else(|| "The name of this folder could not be read.".to_owned())
}

/// Run Git with its records in `git_dir` and the files in `folder`.
fn git(probe: &Probe, git_dir: &Path, folder: &Path, args: &[&str]) -> Result<String, String> {
    let git_dir = format!("--git-dir={}", text(git_dir)?);
    let work_tree = format!("--work-tree={}", text(folder)?);
    let mut line = vec!["-C", text(folder)?, &git_dir, &work_tree];
    line.extend_from_slice(args);
    run(probe, "git", &line)
}

fn run(probe: &Probe, program: &str, args: &[&str]) -> Result<String, String> {
    let output =
        probe(program, args).map_err(|error| format!("{program} could not run: {error}"))?;
    if output.success() {
        return Ok(output.stdout);
    }
    let said = output.stderr.trim();
    Err(gwt_core::process_console::redact::redact_line(
        if said.is_empty() {
            output.stdout.trim()
        } else {
            said
        },
    ))
}

/// The number of files for the record, and everything left out of it.
fn examine(folder: &Path, probe: &Probe) -> Result<(usize, Vec<LeftOut>), String> {
    if folder.parent().is_none()
        || gwt_config::home::user_home()
            .is_some_and(|home| dunce::canonicalize(home).ok() == dunce::canonicalize(folder).ok())
    {
        return Err("This folder holds more than one project. Choose the folder of one.".into());
    }
    // Git itself reads the folder's .gitignore, from records kept elsewhere.
    let scratch =
        tempfile::tempdir().map_err(|error| format!("The folder could not be read: {error}"))?;
    run(probe, "git", &["init", "-q", text(scratch.path())?])?;
    let git_dir = scratch.path().join(".git");
    let made_again = made_again(folder);
    write_excludes(&git_dir, &made_again, &[])?;
    let list = |args: &[&str]| -> Result<Vec<String>, String> {
        Ok(git(probe, &git_dir, folder, args)?
            .split('\0')
            .filter(|path| !path.is_empty())
            .map(str::to_owned)
            .collect())
    };
    let paths = list(&["ls-files", "--others", "--exclude-standard", "-z"])?;
    if paths.len() > FILE_LIMIT {
        return Err(format!(
            "This folder holds more than {FILE_LIMIT} files. Choose the folder of one project, or name what to leave out in a .gitignore file."
        ));
    }
    let patterns: Vec<String> = made_again
        .iter()
        .map(|pattern| format!("--exclude={pattern}"))
        .collect();
    let mut again = vec!["ls-files", "--others", "--ignored", "--directory", "-z"];
    again.extend(patterns.iter().map(String::as_str));
    let mut left_out: Vec<LeftOut> = Vec::new();
    let mut files = 0;
    for path in paths {
        match reason_to_leave_out(folder, &path) {
            Some(why) => left_out.push(LeftOut { path, why }),
            None => files += 1,
        }
    }
    left_out.extend(list(&again)?.into_iter().map(|path| LeftOut {
        path,
        why: LeftOutReason::MadeAgain,
    }));
    Ok((files, left_out))
}

fn made_again(folder: &Path) -> Vec<&'static str> {
    let mut patterns = MADE_AGAIN.to_vec();
    for (kind, made) in MADE_AGAIN_BY_KIND {
        if folder.join(kind).is_file() {
            patterns.extend(made);
        }
    }
    patterns
}

fn reason_to_leave_out(folder: &Path, path: &str) -> Option<LeftOutReason> {
    if path.ends_with('/') {
        return Some(LeftOutReason::Repository);
    }
    let name = path.rsplit('/').next().unwrap_or(path).to_lowercase();
    if name_tells_a_secret(&name) {
        return Some(LeftOutReason::Secret);
    }
    let file = folder.join(path);
    let Ok(about) = fs::symlink_metadata(&file) else {
        return Some(LeftOutReason::Unreadable);
    };
    // A link is recorded as a link. What it points at stays where it is.
    if !about.is_file() {
        return None;
    }
    let mut start = Vec::new();
    if fs::File::open(&file)
        .and_then(|file| file.take(SEARCHED_BYTES).read_to_end(&mut start))
        .is_err()
    {
        return Some(LeftOutReason::Unreadable);
    }
    if !start.contains(&0)
        && gwt_core::process_console::redact::holds_a_key(&String::from_utf8_lossy(&start))
    {
        return Some(LeftOutReason::Secret);
    }
    (about.len() > LARGE_BYTES).then_some(LeftOutReason::Large)
}

/// Files whose name says what they hold. Keys kept as text are found by their
/// text, so a certificate or a presentation with the same ending stays in.
fn name_tells_a_secret(name: &str) -> bool {
    let example = ["example", "sample", "template", "dist"]
        .iter()
        .any(|word| name.ends_with(&format!(".{word}")));
    let environment = name == ".env" || name.starts_with(".env.") || name.ends_with(".env");
    (environment && !example)
        || [".p12", ".pfx", ".jks", ".keystore", ".kdbx", ".ppk"]
            .iter()
            .any(|ending| name.ends_with(ending))
        || [
            ".netrc",
            "_netrc",
            ".pgpass",
            ".htpasswd",
            ".git-credentials",
            "id_rsa",
            "id_dsa",
            "id_ecdsa",
            "id_ed25519",
            "credentials",
            "terraform.tfstate",
            "terraform.tfstate.backup",
        ]
        .contains(&name)
        || [
            "credentials",
            "secrets",
            "client_secret",
            "service-account",
            "service_account",
        ]
        .iter()
        .any(|start| {
            name.starts_with(start)
                && [".json", ".yml", ".yaml", ".toml", ".ini"]
                    .iter()
                    .any(|ending| name.ends_with(ending))
        })
}

/// What stays out goes into the repository's own exclude file, so no later
/// `git add` takes it in either. The folder's own files stay untouched.
fn write_excludes(git_dir: &Path, made_again: &[&str], left_out: &[LeftOut]) -> Result<(), String> {
    let mut text = String::from("# gwt left these out of the first record of this folder.\n");
    for pattern in made_again {
        text.push_str(pattern);
        text.push('\n');
    }
    for left in left_out
        .iter()
        .filter(|left| left.why != LeftOutReason::MadeAgain)
    {
        text.push('/');
        for letter in left.path.chars() {
            if matches!(letter, '\\' | '*' | '?' | '[' | ' ') {
                text.push('\\');
            }
            text.push(letter);
        }
        text.push('\n');
    }
    let info = git_dir.join("info");
    fs::create_dir_all(&info)
        .and_then(|()| fs::write(info.join("exclude"), text))
        .map_err(|error| format!("The folder could not be prepared: {error}"))
}

fn record(folder: &Path, probe: &Probe) -> Result<(), String> {
    let (_, left_out) = examine(folder, probe)?;
    let problem = |error: std::io::Error| format!("The folder could not be put under Git: {error}");
    // Beside the files, so that putting it in place is one rename.
    let scratch = tempfile::Builder::new()
        .prefix(".gwt-git-")
        .tempdir_in(folder)
        .map_err(problem)?;
    let branch = run(probe, "git", &["config", "--get", "init.defaultBranch"])
        .ok()
        .map(|branch| branch.trim().to_owned())
        .filter(|branch| !branch.is_empty())
        .unwrap_or_else(|| "main".into());
    let place = text(scratch.path())?;
    run(
        probe,
        "git",
        &["init", "-q", &format!("--initial-branch={branch}"), place],
    )?;
    let git_dir: PathBuf = scratch.path().join(".git");
    write_excludes(&git_dir, &made_again(folder), &left_out)?;
    git(probe, &git_dir, folder, &["add", "--all"])?;
    let taken = git(probe, &git_dir, folder, &["ls-files", "-z"])?;
    if let Some(left) = left_out.iter().find(|left| {
        taken
            .split('\0')
            .any(|path| path == left.path.trim_end_matches('/'))
    }) {
        return Err(format!(
            "{} could not be left out, so nothing was changed.",
            left.path
        ));
    }
    git(
        probe,
        &git_dir,
        folder,
        &[
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "--no-verify",
            "--allow-empty",
            "-m",
            "Initial commit",
        ],
    )
    .map_err(|error| format!("The first record could not be made: {error}"))?;
    fs::rename(&git_dir, folder.join(".git")).map_err(problem)
}

fn put_on_github(folder: &Path, name: &str, probe: &Probe) -> Result<(), String> {
    let here = text(folder)?;
    if run(probe, "git", &["-C", here, "remote", "get-url", "origin"]).is_err() {
        let answer = run(
            probe,
            "gh",
            &[
                "api",
                "--method",
                "POST",
                "user/repos",
                "-f",
                &format!("name={name}"),
                "-F",
                "private=true",
            ],
        )
        .map_err(|error| {
            if error.contains("already exists") {
                format!(
                    "GitHub already has a repository of yours named {name}. Choose another name."
                )
            } else {
                format!("The repository could not be made on GitHub: {error}")
            }
        })?;
        let made: serde_json::Value = serde_json::from_str(&answer)
            .map_err(|error| format!("GitHub's answer could not be read: {error}"))?;
        let (Some(repository), Some(true)) =
            (made["full_name"].as_str(), made["private"].as_bool())
        else {
            return Err(
                "GitHub did not say that the repository is private, so no file was sent.".into(),
            );
        };
        let address = format!("https://github.com/{repository}.git");
        run(
            probe,
            "git",
            &["-C", here, "remote", "add", "origin", &address],
        )?;
    }
    run(
        probe,
        "git",
        &[
            "-C",
            here,
            "-c",
            "credential.helper=",
            "-c",
            "credential.helper=!gh auth git-credential",
            "push",
            "-q",
            "--no-verify",
            "-u",
            "origin",
            "HEAD",
        ],
    )
    .map(|_| ())
    .map_err(|error| {
        format!("The repository is on GitHub, but the files could not be sent: {error}. Try again.")
    })
}

#[cfg(test)]
#[path = "first_record/tests.rs"]
mod tests;
