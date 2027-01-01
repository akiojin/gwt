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

use serde::{Deserialize, Serialize};

use crate::setup_checks::Probe;

/// More than this is a folder of many things, not of one project.
const FILE_LIMIT: usize = 20_000;
/// GitHub warns about files over 50 MB and refuses the ones over 100 MB.
const LARGE_BYTES: u64 = 50_000_000;
/// How much of a file tells whether it is text, which is then read whole.
const TOLD_BY_BYTES: u64 = 8_000;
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
            let files = files.len();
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
    github.map_or(Ok(()), |name| {
        put_on_github(folder, name, "HEAD", &|_| Ok(()), probe)
    })
}

/// What goes to GitHub when a project that is only on this computer is put
/// there: its main line of work, with everything it ever recorded.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ProjectRecord {
    /// The record that was looked at. Only this one is sent.
    pub commit: String,
    pub branch: String,
    pub files: usize,
    /// What the person looks at first: names or texts that look like a password
    /// or a key, also names of files removed since.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub doubtful: Vec<LeftOut>,
    /// Such files that `doubtful` does not name.
    pub more_doubtful: usize,
    /// Why GitHub would not take it. Then nothing is made there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
}

/// The name of the repository to make, and the record to send there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendProject {
    pub name: String,
    pub commit: String,
    pub branch: String,
}

/// The repository of an open project: its folder, or the bare one in it.
fn repository_of(project: &Path) -> Result<PathBuf, String> {
    if gwt_core::repo_hash::resolve_git_dir(project).is_some() {
        return Ok(project.to_path_buf());
    }
    // The one that names the project, if there is another beside it.
    if let Some(gwt_core::repo_hash::RepoIdentity {
        source: gwt_core::repo_hash::RepoIdentitySource::NestedBareRepository(bare),
        ..
    }) = gwt_core::repo_hash::detect_repo_identity(project)
    {
        return Ok(bare);
    }
    gwt_core::repo_hash::repository_common_dir(project)
        .ok_or_else(|| "The Git records of this project could not be found.".to_owned())
}

/// The address of the project's repository, or `None` while it is only here.
pub fn address(project: &Path) -> Option<String> {
    gwt_core::repo_hash::repository_local_origin(&repository_of(project).ok()?)
}

/// Set from before a project gets its address until its records are there.
const UNSENT_SETTING: &str = "gwt.githubUnsent";

/// The project has its place on GitHub, and its records did not get there yet.
/// An address that a person set since then is theirs to look after.
pub fn is_unsent(project: &Path) -> bool {
    let unsent = repository_of(project).ok().and_then(|repository| {
        gwt_core::repo_hash::repository_setting(&repository, "githubUnsent")
    });
    address(project).is_some() && unsent == address(project)
}

/// Look at what [`put_project_on_github`] would send. Nothing is changed.
pub fn look_at_project(project: &Path, probe: &Probe) -> Result<ProjectRecord, String> {
    let from = repository_of(project)?;
    let branch = run(
        probe,
        "git",
        &["-C", text(&from)?, "symbolic-ref", "-q", "HEAD"],
    )
    .map_err(|error| {
        // Git says nothing when that is the answer.
        if error.is_empty() {
            "This project is not on a branch now. Check out its main branch first.".to_owned()
        } else {
            error
        }
    })?
    .trim()
    .trim_start_matches("refs/heads/")
    .to_owned();
    run(
        probe,
        "git",
        &["-C", text(&from)?, "rev-parse", "--verify", "-q", "HEAD"],
    )
    .map_err(|_| {
        format!("Nothing is recorded on the branch {branch} yet. Check out the project's main branch first.")
    })?;
    let scratch =
        tempfile::tempdir().map_err(|error| format!("The project could not be read: {error}"))?;
    let copy = scratch.path().join("copy");
    let to = text(&copy)?;
    // As GitHub would get it, whatever the folders of the project hold now.
    run(
        probe,
        "git",
        &[
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "filter.lfs.smudge=",
            "-c",
            "filter.lfs.process=",
            "-c",
            "filter.lfs.required=false",
            "clone",
            "-q",
            // Only what goes, so that its size is known.
            "--no-local",
            "--no-tags",
            "--single-branch",
            text(&from)?,
            to,
        ],
    )?;
    let ask = |args: &[&str]| -> Result<String, String> {
        // The first record too, whatever the person's Git shows of it.
        let mut line = vec!["-C", to, "-c", "log.showRoot=true"];
        line.extend_from_slice(args);
        run(probe, "git", &line)
    };
    let list = |args: &[&str]| -> Result<std::collections::BTreeSet<String>, String> {
        Ok(ask(args)?
            .split('\0')
            .map(|path| path.trim_start_matches('\n'))
            .filter(|path| !path.is_empty())
            .map(str::to_owned)
            .collect())
    };
    let files = list(&["ls-files", "-z"])?;
    let ever = list(&["log", "-m", "--format=", "--name-only", "-z", "HEAD"])?;
    let doubt = |path: &String, why| LeftOut {
        path: path.clone(),
        why,
    };
    let mut doubtful: Vec<LeftOut> = files
        .iter()
        // A repository inside this one is a mark for it, not its files.
        .filter(|path| !copy.join(path).is_dir())
        .filter_map(|path| {
            reason_to_leave_out(&copy, path)
                // GitHub takes these; `refused` tells the ones it does not.
                .filter(|why| *why != LeftOutReason::Large)
                .map(|why| doubt(path, why))
        })
        .collect();
    doubtful.extend(
        ever.difference(&files)
            .filter(|path| name_tells_a_secret(&path.to_lowercase()))
            .map(|path| doubt(path, LeftOutReason::Secret)),
    );
    let more_doubtful = doubtful.len().saturating_sub(NAMED_LIMIT);
    doubtful.truncate(NAMED_LIMIT);
    let large = ask(&[
        "rev-list",
        "--objects",
        "--filter=blob:limit=104857601",
        "--filter-print-omitted",
        "HEAD",
    ])?
    .lines()
    .filter_map(|line| line.strip_prefix('~').map(str::to_owned))
    .next();
    let refused = if ask(&["rev-parse", "--is-shallow-repository"])?.trim() == "true" {
        Some("Only the newest part of this project's history is on this computer, and GitHub does not take a part. Get the rest first, or start its records anew.".to_owned())
    } else if let Some(object) = large {
        let named = ask(&[
            "log",
            "-m",
            "--format=",
            "--name-only",
            "-z",
            &format!("--find-object={object}"),
            "HEAD",
        ])?;
        let name = named
            .split('\0')
            .map(|path| path.trim_start_matches('\n'))
            .find(|path| !path.is_empty());
        Some(format!(
            "{} is over 100 MB, or was once, and GitHub takes no such file. Take it out of the project's history first.",
            name.unwrap_or("A file")
        ))
    } else if !ask(&[
        "log",
        "-m",
        "-Sfilter=lfs",
        "--format=%H",
        "HEAD",
        "--",
        ":(glob)**/.gitattributes",
    ])?
    .trim()
    .is_empty()
    {
        Some("This project keeps files with Git LFS, or did once, and gwt cannot send those. Put it on GitHub with Git LFS yourself.".to_owned())
    } else {
        // In units of 1,024 bytes. GitHub takes no more in one push.
        let size: u64 = ask(&["count-objects", "-v"])?
            .lines()
            .filter_map(|line| line.strip_prefix("size-pack: ")?.trim().parse::<u64>().ok())
            .sum();
        (size > 2_000_000).then(|| {
            "The project's history is over 2 GB, and GitHub takes no more at once. Send it in parts yourself.".to_owned()
        })
    };
    Ok(ProjectRecord {
        commit: ask(&["rev-parse", "HEAD"])?.trim().to_owned(),
        branch,
        files: files.len(),
        doubtful,
        more_doubtful,
        refused,
    })
}

/// The projects on their way to GitHub.
static SENDING: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

fn sending() -> std::sync::MutexGuard<'static, Vec<PathBuf>> {
    SENDING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub fn is_being_sent(project: &Path) -> bool {
    sending().iter().any(|sent| sent == project)
}

/// Make a private repository `name` for a project that is only on this
/// computer, and send the record that [`look_at_project`] showed there. The
/// project keeps its key, so everything gwt remembers of it stays where it is.
/// Asking again after a failure goes on from what is done.
pub fn put_project_on_github(
    project: &Path,
    send: &SendProject,
    probe: &Probe,
) -> Result<(), String> {
    let (name, commit, branch) = (send.name.trim(), send.commit.as_str(), send.branch.as_str());
    struct Sent<'a>(&'a Path);
    impl Drop for Sent<'_> {
        fn drop(&mut self) {
            sending().retain(|sent| sent != self.0);
        }
    }
    // Another try goes to the repository that was made before.
    if address(project).is_none() && !repository_name_is_valid(name) {
        return Err("Use letters, digits, hyphens, underscores and dots in the name.".into());
    }
    if commit.len() < 40 || !commit.chars().all(|letter| letter.is_ascii_hexdigit()) {
        return Err("Look at what goes to GitHub first.".into());
    }
    // One at a time: a second press, or another page, would make a second
    // repository.
    {
        let mut sending = sending();
        if sending.iter().any(|sent| sent == project) {
            return Err("This project is on its way to GitHub already.".into());
        }
        sending.push(project.to_path_buf());
    }
    let _sent = Sent(project);
    if address(project).is_some() && !is_unsent(project) {
        return Err("This project already has a repository.".into());
    }
    let repository = repository_of(project)?;
    let here = text(&repository)?;
    run(
        probe,
        "git",
        &["-C", here, "check-ref-format", "--branch", branch],
    )
    .map_err(|_| "Look at what goes to GitHub first.".to_owned())?;
    let key = gwt_core::paths::project_scope_hash(project);
    let set = |arguments: &[&str]| {
        change_config(probe, &[&["-C", here, "config"], arguments].concat()).map_err(|error| {
            format!("The repository is on GitHub, but the project could not be prepared for it: {error}")
        })
    };
    put_on_github(
        &repository,
        name,
        &format!("{commit}:refs/heads/{branch}"),
        &|origin| {
            // From the moment there is an address, both would count.
            set(&[
                gwt_core::repo_hash::KEPT_KEY_SETTING,
                &gwt_core::repo_hash::kept_key(&key, origin),
            ])?;
            set(&[UNSENT_SETTING, origin])
        },
        probe,
    )?;
    set(&[&format!("branch.{branch}.remote"), "origin"])?;
    set(&[
        &format!("branch.{branch}.merge"),
        &format!("refs/heads/{branch}"),
    ])?;
    set(&["--unset", UNSENT_SETTING])
}

/// Git gives up at once while something else writes the same configuration.
fn change_config(probe: &Probe, line: &[&str]) -> Result<(), String> {
    let mut tries = 0;
    loop {
        match run(probe, "git", line) {
            Ok(_) => return Ok(()),
            Err(error) if tries == 10 || !error.contains("lock") => return Err(error),
            Err(_) => tries += 1,
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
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

/// The files for the record, and everything left out of it.
fn examine(folder: &Path, probe: &Probe) -> Result<(Vec<String>, Vec<LeftOut>), String> {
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
    let mut files = Vec::new();
    for path in paths {
        match reason_to_leave_out(folder, &path) {
            Some(why) => left_out.push(LeftOut { path, why }),
            None => files.push(path),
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
    let path_in_lowercase = path.to_lowercase();
    if name_tells_a_secret(&path_in_lowercase) {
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
    if about.len() > LARGE_BYTES {
        return Some(LeftOutReason::Large);
    }
    match text_of(&file) {
        Ok(Some(text)) => (gwt_core::process_console::redact::holds_a_key(&text)
            || (path_in_lowercase.ends_with(".npmrc") && npm_signs_in(&text)))
        .then_some(LeftOutReason::Secret),
        Ok(None) => None,
        Err(_) => Some(LeftOutReason::Unreadable),
    }
}

/// The text of `file`, or `None` when it holds something else.
fn text_of(file: &Path) -> std::io::Result<Option<String>> {
    let mut file = fs::File::open(file)?;
    let mut bytes = Vec::new();
    file.by_ref().take(TOLD_BY_BYTES).read_to_end(&mut bytes)?;
    // Windows tools write text in two bytes a letter, and say so first.
    let wide: Option<fn([u8; 2]) -> u16> = match bytes.get(..2) {
        Some([0xff, 0xfe]) => Some(u16::from_le_bytes),
        Some([0xfe, 0xff]) => Some(u16::from_be_bytes),
        _ => None,
    };
    if wide.is_none() && bytes.contains(&0) {
        return Ok(None);
    }
    file.read_to_end(&mut bytes)?;
    Ok(Some(match wide {
        Some(letter) => {
            let (pairs, _) = bytes.as_chunks::<2>();
            let letters: Vec<u16> = pairs.iter().map(|pair| letter(*pair)).collect();
            String::from_utf16_lossy(&letters)
        }
        None => String::from_utf8_lossy(&bytes).into_owned(),
    }))
}

/// `.npmrc` is often shared without a sign-in, or names a variable for it.
fn npm_signs_in(text: &str) -> bool {
    text.lines().any(|line| {
        line.split_once('=').is_some_and(|(key, value)| {
            let key = key.trim().to_lowercase();
            ["_authtoken", "_password", "_auth"]
                .iter()
                .any(|word| key.ends_with(word))
                && !value.trim().is_empty()
                && !value.contains("${")
        })
    })
}

/// Files whose name says what they hold. Keys kept as text are found by their
/// text, so a certificate or a presentation with the same ending stays in.
fn name_tells_a_secret(path: &str) -> bool {
    let mut folders: Vec<&str> = path.split('/').collect();
    let name = folders.pop().unwrap_or_default();
    if folders
        .iter()
        .any(|folder| [".ssh", ".aws", ".gnupg", ".kube"].contains(folder))
    {
        return true;
    }
    let example = ["example", "sample", "template", "dist"]
        .iter()
        .any(|word| name.ends_with(&format!(".{word}")));
    let environment = name == ".env" || name.starts_with(".env.") || name.ends_with(".env");
    if example {
        return false;
    }
    environment
        || [
            ".p12",
            ".pfx",
            ".jks",
            ".keystore",
            ".kdbx",
            ".ppk",
            ".tfstate",
            ".tfstate.backup",
            ".tfvars",
            ".tfvars.json",
        ]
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
            ".envrc",
            ".pypirc",
            ".dockercfg",
            "master.key",
            "wp-config.php",
            "local.settings.json",
        ]
        .contains(&name)
        || name
            .split_once('.')
            .is_some_and(|(stem, _)| ["password", "passwords", "secret", "secrets"].contains(&stem))
            && [".txt", ".md", ".csv", ".properties", ".xml", ".json"]
                .iter()
                .any(|ending| name.ends_with(ending))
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
    let (files, left_out) = examine(folder, probe)?;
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
    // Only what was looked at goes in, whatever has come into the folder since.
    let files: std::collections::HashSet<&str> = files.iter().map(String::as_str).collect();
    if let Some(path) = taken
        .split('\0')
        .find(|path| !path.is_empty() && !files.contains(path))
    {
        return Err(format!(
            "{path} was not to go into the first record, so nothing was changed. Check the folder again."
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

/// `before_address` runs once the repository is made, with its address, before
/// the folder gets that.
fn put_on_github(
    folder: &Path,
    name: &str,
    what: &str,
    before_address: &dyn Fn(&str) -> Result<(), String>,
    probe: &Probe,
) -> Result<(), String> {
    let here = text(folder)?;
    let private = |answer: &str| {
        let about: serde_json::Value = serde_json::from_str(answer)
            .map_err(|error| format!("GitHub's answer could not be read: {error}"))?;
        match (about["full_name"].as_str(), about["private"].as_bool()) {
            (Some(repository), Some(true)) => Ok(repository.to_owned()),
            _ => Err(
                "GitHub did not say that the repository is private, so no file was sent."
                    .to_owned(),
            ),
        }
    };
    if let Ok(origin) = run(
        probe,
        "git",
        &["-C", here, "config", "--get", "remote.origin.url"],
    ) {
        // From an earlier try. It may have been opened to everyone since.
        let (owner, name) = crate::scheduler_worker::parse_github_remote_url(origin.trim())
            .ok_or("This folder already belongs to a repository that is not on GitHub.")?;
        let answer = run(
            probe,
            "gh",
            &[
                "api",
                "--hostname",
                "github.com",
                &format!("repos/{owner}/{name}"),
            ],
        )
        .map_err(|error| format!("The repository could not be read on GitHub: {error}"))?;
        private(&answer)?;
    } else {
        let answer = run(
            probe,
            "gh",
            &[
                "api",
                "--hostname",
                "github.com",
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
        let repository = private(&answer)?;
        let address = format!("https://github.com/{repository}.git");
        before_address(&address)?;
        change_config(
            probe,
            &["-C", here, "remote", "add", "origin", &address],
        )
        .map_err(|error| {
            format!("The repository is on GitHub at {address}, but this folder could not be tied to it: {error}")
        })?;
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
            // Whatever the person's Git does by itself: only this goes.
            "--no-follow-tags",
            "--recurse-submodules=no",
            "-u",
            "origin",
            what,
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
