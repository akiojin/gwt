use super::*;
use gwt_core::process_console::SpawnOutput;
use std::sync::{Arc, Mutex};

type Asked = Arc<Mutex<Vec<String>>>;

/// Git for real, pushing to a folder instead of GitHub. `gh` gives `answer`.
fn computer(answer: Result<&str, &str>, github: Option<PathBuf>) -> (Arc<Probe>, Asked) {
    let asked = Asked::default();
    let (log, answer) = (Arc::clone(&asked), answer.map(str::to_owned));
    let answer = answer.map_err(str::to_owned);
    let probe: Arc<Probe> = Arc::new(move |program: &str, args: &[&str]| {
        let output = |code, stdout: &str, stderr: &str| SpawnOutput {
            exit_code: Some(code),
            stdout: stdout.to_owned(),
            stderr: stderr.to_owned(),
            stdout_lines: 0,
            stderr_lines: 0,
        };
        if program == "gh" {
            log.lock().unwrap().push(args.join(" "));
            return Ok(match &answer {
                Ok(body) => output(0, body, ""),
                Err(reason) => output(1, "", reason),
            });
        }
        let mut git = gwt_core::process::hidden_command("git");
        for (key, value) in [
            ("GIT_AUTHOR_NAME", "Test"),
            ("GIT_AUTHOR_EMAIL", "test@example.com"),
            ("GIT_COMMITTER_NAME", "Test"),
            ("GIT_COMMITTER_EMAIL", "test@example.com"),
        ] {
            git.env(key, value);
        }
        if let Some(github) = &github {
            git.args([
                "-c",
                &format!(
                    "url.{}.insteadOf=https://github.com/person/notes.git",
                    github.display()
                ),
            ]);
        }
        let run = git.args(args).output()?;
        Ok(output(
            run.status.code().unwrap_or(1),
            &String::from_utf8_lossy(&run.stdout),
            &String::from_utf8_lossy(&run.stderr),
        ))
    });
    (probe, asked)
}

fn put(folder: &Path, path: &str, text: &str) {
    let file = folder.join(path);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, text).unwrap();
}

fn said(folder: &Path, args: &[&str]) -> String {
    let run = gwt_core::process::hidden_command("git")
        .args(args)
        .current_dir(folder)
        .output()
        .unwrap();
    String::from_utf8_lossy(&run.stdout).trim().to_owned()
}

fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// A folder as people have them: a key, a private key in an ordinary name, a
/// tool's folder, another repository, and what .gitignore names.
fn notes(root: &Path) -> PathBuf {
    let folder = root.join("notes");
    let key = format!("OPENAI = \"sk-{}\"", "a1B2".repeat(8));
    put(&folder, "README.md", "# Notes");
    put(&folder, "src/main.py", "print(1)");
    put(&folder, "src/config [old].py", &key);
    put(&folder, ".env", "PASSWORD=x");
    put(&folder, ".env.example", "PASSWORD=");
    put(&folder, "web/.env.local", "PASSWORD=x");
    put(&folder, "slides.key", "an ordinary presentation");
    put(
        &folder,
        "deploy.pem",
        "-----BEGIN PRIVATE KEY-----\nabc\n-----END PRIVATE KEY-----",
    );
    put(&folder, "node_modules/left-pad/index.js", "1");
    put(&folder, ".gitignore", "private/\n");
    put(&folder, "private/diary.txt", "mine");
    let other = folder.join("lib/other");
    put(&other, "a.txt", "a");
    assert!(said(&other, &["init", "-q"]).is_empty());
    folder
}

// workspace-initialization FR-072, FR-073 and AC-059.
#[test]
fn the_first_record_holds_the_files_and_no_secret() {
    let root = tempfile::tempdir().unwrap();
    let folder = notes(root.path());
    let (probe, asked) = computer(Err("not asked"), None);
    let before = names(&folder);

    let found = look(&folder, probe.as_ref());
    assert_eq!(names(&folder), before, "looking writes nothing");
    let mut left: Vec<_> = found
        .left_out
        .iter()
        .map(|left| (left.path.as_str(), left.why))
        .collect();
    left.sort_by_key(|(path, _)| *path);
    assert_eq!(
        left,
        [
            (".env", LeftOutReason::Secret),
            ("deploy.pem", LeftOutReason::Secret),
            ("lib/other/", LeftOutReason::Repository),
            ("node_modules/", LeftOutReason::MadeAgain),
            ("src/config [old].py", LeftOutReason::Secret),
            ("web/.env.local", LeftOutReason::Secret),
        ]
    );
    assert_eq!((found.files, found.more_left_out), (5, 0));
    assert_eq!(found.refused, None);

    start(&folder, None, probe.as_ref()).unwrap();
    assert_eq!(
        said(&folder, &["ls-files"]).lines().collect::<Vec<_>>(),
        [
            ".env.example",
            ".gitignore",
            "README.md",
            "slides.key",
            "src/main.py"
        ]
    );
    assert_eq!(said(&folder, &["rev-list", "--count", "HEAD"]), "1");
    assert_eq!(
        said(&folder, &["status", "--porcelain"]),
        "",
        "a later add takes none of them in either"
    );
    assert_eq!(
        fs::read_to_string(folder.join(".env")).unwrap(),
        "PASSWORD=x"
    );
    let mut after = before;
    after.push(".git".into());
    after.sort();
    assert_eq!(names(&folder), after);
    assert!(asked.lock().unwrap().is_empty());
    // Asking again changes nothing.
    start(&folder, None, probe.as_ref()).unwrap();
    assert_eq!(said(&folder, &["rev-list", "--count", "HEAD"]), "1");
}

// workspace-initialization FR-073 and AC-059.
#[test]
fn secrets_are_found_by_name_and_anywhere_in_a_text() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("notes");
    let key = format!("sk-{}", "a1B2".repeat(8));
    let secret = [
        ".envrc",
        ".ssh/config",
        "infra/prod.tfstate",
        "config/master.key",
        "Passwords.txt",
        "wp-config.php",
    ];
    for path in secret {
        put(&folder, path, "x");
    }
    put(&folder, ".npmrc", "//registry.example/:_authToken=abc-1");
    put(
        &folder,
        "late.log",
        &format!("{}{key}", "line\n".repeat(400_000)),
    );
    let wide: Vec<u8> = format!("\u{feff}{key}")
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    fs::write(folder.join("wide.ps1"), wide).unwrap();
    let ordinary = [
        ("web/.npmrc", "_authToken=${NPM_TOKEN}\nengine-strict=true"),
        ("src/password.py", "def ask(): ..."),
        ("prod.tfvars.example", "region = 1"),
        ("secrets.md.example", "x"),
    ];
    for (path, text) in ordinary {
        put(&folder, path, text);
    }
    let (probe, _) = computer(Err("not asked"), None);
    let found = look(&folder, probe.as_ref());
    let mut left: Vec<_> = found.left_out.iter().map(|left| &*left.path).collect();
    left.sort_unstable();
    let mut expected = [&secret[..], &[".npmrc", "late.log", "wide.ps1"]].concat();
    expected.sort_unstable();
    assert_eq!(left, expected);
    assert!(found
        .left_out
        .iter()
        .all(|left| left.why == LeftOutReason::Secret));
    assert_eq!(found.files, ordinary.len());
}

// workspace-initialization FR-072: what comes in after the look stays out.
#[test]
fn a_file_that_comes_in_meanwhile_is_not_recorded() {
    let root = tempfile::tempdir().unwrap();
    let folder = notes(root.path());
    let (real, _) = computer(Err(""), None);
    let place = folder.clone();
    let probe: Arc<Probe> = Arc::new(move |program: &str, args: &[&str]| {
        if args.contains(&"add") {
            fs::write(place.join("late.txt"), "late")?;
        }
        real(program, args)
    });
    let refused = start(&folder, None, probe.as_ref()).unwrap_err();
    assert!(refused.contains("late.txt"), "{refused}");
    assert!(!folder.join(".git").exists());
}

// workspace-initialization FR-072 and AC-060.
#[test]
fn a_folder_goes_to_a_private_repository_only() {
    let root = tempfile::tempdir().unwrap();
    let folder = notes(root.path());
    let github = root.path().join("github.git");
    said(root.path(), &["init", "-q", "--bare", "github.git"]);

    let (probe, _) = computer(
        Err("gh: Repository creation failed. (HTTP 422) name already exists on this account"),
        Some(github.clone()),
    );
    assert_eq!(
        start(&folder, Some("notes"), probe.as_ref()).unwrap_err(),
        "GitHub already has a repository of yours named notes. Choose another name."
    );

    let public = r#"{"full_name":"person/notes","private":false}"#;
    let (probe, _) = computer(Ok(public), Some(github.clone()));
    assert!(start(&folder, Some("notes"), probe.as_ref())
        .unwrap_err()
        .contains("no file was sent"));
    assert_eq!(said(&github, &["branch"]), "");

    let private = r#"{"full_name":"person/notes","private":true}"#;
    let (probe, asked) = computer(Ok(private), Some(github.clone()));
    start(&folder, Some("notes"), probe.as_ref()).unwrap();
    assert_eq!(
        *asked.lock().unwrap(),
        ["api --hostname github.com --method POST user/repos -f name=notes -F private=true"]
    );
    let branch = said(&folder, &["symbolic-ref", "--short", "HEAD"]);
    assert_eq!(
        said(&github, &["rev-parse", &branch]),
        said(&folder, &["rev-parse", "HEAD"])
    );
    assert_eq!(
        said(&folder, &["config", "remote.origin.url"]),
        "https://github.com/person/notes.git"
    );
    // A push that failed is asked again without a second repository.
    start(&folder, Some("notes"), probe.as_ref()).unwrap();
    assert_eq!(
        asked.lock().unwrap()[1..],
        ["api --hostname github.com repos/person/notes"]
    );
    // Opened to everyone since then: nothing more is sent.
    let sent = said(&github, &["rev-parse", &branch]);
    said(
        &folder,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "next",
        ],
    );
    let (probe, _) = computer(Ok(public), Some(github.clone()));
    assert!(start(&folder, Some("notes"), probe.as_ref())
        .unwrap_err()
        .contains("no file was sent"));
    assert_eq!(said(&github, &["rev-parse", &branch]), sent);

    for name in ["", "..", "-x", "a b", "a/b", "日記"] {
        assert!(
            start(&folder, Some(name), probe.as_ref()).is_err(),
            "{name}"
        );
    }
}

// workspace-initialization FR-072: nothing half made stays behind.
#[test]
fn a_record_that_cannot_be_made_leaves_the_folder_as_it_was() {
    let root = tempfile::tempdir().unwrap();
    let folder = notes(root.path());
    let before = names(&folder);
    let (real, _) = computer(Err(""), None);
    let probe: Arc<Probe> = Arc::new(move |program: &str, args: &[&str]| {
        if args.contains(&"commit") {
            return Err(std::io::Error::other("stopped"));
        }
        real(program, args)
    });
    assert!(start(&folder, None, probe.as_ref()).is_err());
    assert_eq!(names(&folder), before);
    assert_eq!(
        gwt_git::detect_repo_type(&folder.join("src")),
        gwt_git::RepoType::NonRepo
    );
}

// workspace-initialization FR-071: a project kept only on this computer goes
// through the layout change like any other, and what was left out stays put.
#[test]
fn a_project_only_on_this_computer_takes_the_layout_of_gwt() {
    let root = tempfile::tempdir().unwrap();
    let folder = notes(root.path());
    let (probe, _) = computer(Err("not asked"), None);
    start(&folder, None, probe.as_ref()).unwrap();
    let source = crate::project_inspection::ProjectSource::Folder(folder.clone());
    let found = crate::project_inspection::inspect(&source, None, &probe, &|_| {}).unwrap();
    let branch = said(&folder, &["symbolic-ref", "--short", "HEAD"]);
    assert_eq!(found.base_branch.as_deref(), Some(branch.as_str()));
    assert_eq!(found.repository, None);

    crate::migration::execute_migration(&folder, Default::default(), |_, _| {}).unwrap();
    let work = folder.join(&branch);
    assert_eq!(fs::read_to_string(work.join(".env")).unwrap(), "PASSWORD=x");
    assert_eq!(
        fs::read_to_string(work.join("private/diary.txt")).unwrap(),
        "mine"
    );
    assert_eq!(said(&work, &["status", "--porcelain"]), "");
}
