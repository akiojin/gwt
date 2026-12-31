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

fn sent(look: &ProjectRecord, name: &str) -> SendProject {
    SendProject {
        name: name.to_owned(),
        commit: look.commit.clone(),
        branch: look.branch.clone(),
    }
}

/// workspace-initialization FR-074 and FR-075: the project goes to GitHub with
/// its records, and what gwt remembers of it stays at the same key.
#[test]
fn a_project_only_on_this_computer_goes_to_github_later_and_keeps_its_key() {
    let root = tempfile::tempdir().unwrap();
    let place = dunce::canonicalize(root.path()).unwrap();
    let github = place.join("github.git");
    said(&place, &["init", "-q", "--bare", "github.git"]);
    let private = r#"{"full_name":"person/notes","private":true}"#;
    let (probe, asked) = computer(Ok(private), Some(github.clone()));
    let folder = place.join("notes");
    put(&folder, "notes.md", "hello");
    let token = format!("token = \"ghp{}\"", "_0123456789abcdefghijABCDEFGHIJ012345");
    put(&folder, "config.toml", &token);
    start(&folder, None, probe.as_ref()).unwrap();
    // Work after the first record took in what it had left out, and more.
    let commit = |message: &str| {
        run(
            probe.as_ref(),
            "git",
            &["-C", folder.to_str().unwrap(), "commit", "-qam", message],
        )
        .unwrap();
    };
    put(&folder, "keys/id_rsa", "gone since");
    said(&folder, &["add", "-f", "config.toml", "keys/id_rsa"]);
    commit("take them in");
    said(&folder, &["rm", "-q", "keys/id_rsa"]);
    commit("take one out");
    let key = gwt_core::paths::project_scope_hash(&folder);
    assert_eq!(address(&folder), None);

    let look = look_at_project(&folder, probe.as_ref()).unwrap();
    let doubtful: Vec<_> = look
        .doubtful
        .iter()
        .map(|file| (file.path.as_str(), file.why))
        .collect();
    assert_eq!((look.files, &look.refused), (2, &None));
    assert_eq!(
        doubtful,
        [
            ("config.toml", LeftOutReason::Secret),
            ("keys/id_rsa", LeftOutReason::Secret)
        ]
    );
    assert!(
        asked.lock().unwrap().is_empty(),
        "looking asks GitHub nothing"
    );
    assert_eq!(address(&folder), None);

    // Work goes on after the look: what was not seen does not go.
    run(
        probe.as_ref(),
        "git",
        &[
            "-C",
            folder.to_str().unwrap(),
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "not seen",
        ],
    )
    .unwrap();
    let put = |look: &ProjectRecord, name: &str| {
        put_project_on_github(&folder, &sent(look, name), probe.as_ref())
    };
    let unseen = ProjectRecord::default();
    assert!(put(&unseen, "notes").is_err());
    assert!(asked.lock().unwrap().is_empty());

    // GitHub cannot be reached for the files at first.
    let away = place.join("away.git");
    fs::rename(&github, &away).unwrap();
    let error = put(&look, "notes").unwrap_err();
    assert!(error.contains("could not be sent"), "{error}");
    let origin = "https://github.com/person/notes.git";
    assert_eq!(address(&folder).as_deref(), Some(origin));
    assert!(is_unsent(&folder));
    assert_eq!(gwt_core::paths::project_scope_hash(&folder), key);

    // One at a time. Another try sends them and makes no second repository,
    // and nothing else goes whatever Git is set to do.
    fs::rename(&away, &github).unwrap();
    sending().push(folder.clone());
    assert!(put(&look, "").is_err());
    sending().retain(|sent| sent != &folder);
    let tag = ["tag", "-a", "mine", "-m", "mine", look.commit.as_str()];
    run(
        probe.as_ref(),
        "git",
        &[&["-C", folder.to_str().unwrap()], &tag[..]].concat(),
    )
    .unwrap();
    said(&folder, &["config", "push.followTags", "true"]);
    put(&look, "").unwrap();
    assert_eq!(said(&github, &["tag"]), "");
    assert!(!is_unsent(&folder));
    assert_eq!(address(&folder).as_deref(), Some(origin));
    let asked = asked.lock().unwrap();
    assert_eq!(asked.iter().filter(|line| line.contains("POST")).count(), 1);
    drop(asked);
    assert_eq!(said(&github, &["rev-parse", &look.branch]), look.commit);
    assert_ne!(said(&folder, &["rev-parse", "HEAD"]), look.commit);
    assert_eq!(
        gwt_core::repo_hash::origin_hash(&folder),
        Some(gwt_core::repo_hash::compute_repo_hash(origin))
    );
    let task = place.join("a-task");
    let add = [
        "worktree",
        "add",
        "-q",
        "-b",
        "work/1",
        task.to_str().unwrap(),
    ];
    said(&folder, &add);
    assert_eq!(
        gwt_core::paths::project_scope_hash(&task),
        key,
        "its tasks too"
    );
    let again = put(&look, "notes").unwrap_err();
    assert!(again.contains("already has a repository"), "{again}");
}

/// The layout gwt works in: a bare repository in the project's folder.
#[test]
fn a_project_in_the_layout_of_gwt_keeps_its_key_too() {
    let root = tempfile::tempdir().unwrap();
    let place = dunce::canonicalize(root.path()).unwrap();
    let github = place.join("github.git");
    said(&place, &["init", "-q", "--bare", "github.git"]);
    let private = r#"{"full_name":"person/notes","private":true}"#;
    let (probe, _) = computer(Ok(private), Some(github.clone()));
    let folder = place.join("notes");
    put(&folder, "notes.md", "hello");
    start(&folder, None, probe.as_ref()).unwrap();
    crate::migration::execute_migration(&folder, Default::default(), |_, _| {}).unwrap();
    let key = gwt_core::paths::project_scope_hash(&folder);
    let bare = repository_of(&folder).unwrap();
    // A tag with the name of the branch does not change where that goes.
    let branch = said(&bare, &["symbolic-ref", "--short", "HEAD"]);
    said(&bare, &["tag", &branch]);
    let look = look_at_project(&folder, probe.as_ref()).unwrap();
    assert_eq!((look.files, &look.branch), (1, &branch));
    let to = format!("refs/heads/{branch}");
    put_project_on_github(&folder, &sent(&look, "notes"), probe.as_ref()).unwrap();
    assert_eq!(said(&github, &["rev-parse", &to]), look.commit);
    assert_eq!(gwt_core::paths::project_scope_hash(&folder), key);

    // Neither do other repositories beside it.
    let there = address(&folder);
    said(&folder, &["init", "-q", "--bare", "a-new-one.git"]);
    let from = bare.to_str().unwrap();
    said(&folder, &["clone", "-q", "--bare", from, "a-copy.git"]);
    said(
        &folder.join("a-copy.git"),
        &["remote", "set-url", "origin", there.as_deref().unwrap()],
    );
    std::thread::sleep(std::time::Duration::from_secs(3));
    assert_eq!(gwt_core::paths::project_scope_hash(&folder), key);
    assert_eq!((address(&folder), is_unsent(&folder)), (there, false));
}

/// What GitHub would refuse is told before anything is made there, and a name
/// that is taken leaves the project as it was.
#[test]
fn a_project_that_github_cannot_take_stays_only_on_this_computer() {
    let root = tempfile::tempdir().unwrap();
    let place = dunce::canonicalize(root.path()).unwrap();
    let folder = place.join("notes");
    put(&folder, "notes.md", "hello");
    let (probe, _) = computer(Err("name already exists on this account"), None);
    start(&folder, None, probe.as_ref()).unwrap();
    let look = look_at_project(&folder, probe.as_ref()).unwrap();
    let taken = put_project_on_github(&folder, &sent(&look, "notes"), probe.as_ref()).unwrap_err();
    assert!(taken.contains("Choose another name"), "{taken}");
    assert!(address(&folder).is_none() && !is_unsent(&folder) && !is_being_sent(&folder));

    let commit = |message: &str| {
        said(&folder, &["add", "-A"]);
        run(
            probe.as_ref(),
            "git",
            &["-C", folder.to_str().unwrap(), "commit", "-qm", message],
        )
        .unwrap();
    };
    put(
        &folder,
        ".gitattributes",
        "*.psd filter=lfs diff=lfs merge=lfs -text\n",
    );
    commit("large files elsewhere");
    let refused = look_at_project(&folder, probe.as_ref()).unwrap().refused;
    assert!(refused.unwrap().contains("Git LFS"));

    // Git LFS counts when only an earlier record used it, and the size first.
    fs::remove_file(folder.join(".gitattributes")).unwrap();
    commit("no large files elsewhere");
    let refused = look_at_project(&folder, probe.as_ref()).unwrap().refused;
    assert!(refused.unwrap().contains("Git LFS"));
    let film = fs::File::create(folder.join("映画 1.mov")).unwrap();
    film.set_len(104_857_601).unwrap();
    commit("a film");
    fs::remove_file(folder.join("映画 1.mov")).unwrap();
    commit("no film");
    let refused = look_at_project(&folder, probe.as_ref()).unwrap().refused;
    assert!(
        refused
            .as_deref()
            .unwrap_or("")
            .starts_with("映画 1.mov is over 100 MB"),
        "{refused:?}"
    );

    let part = place.join("part");
    let whole = format!("file://{}", folder.display());
    said(&place, &["clone", "-q", "--depth", "1", &whole, "part"]);
    let refused = look_at_project(&part, probe.as_ref()).unwrap().refused;
    assert!(refused.unwrap().contains("Only the newest part"));

    said(&folder, &["checkout", "-q", "--detach"]);
    let nowhere = look_at_project(&folder, probe.as_ref()).unwrap_err();
    assert!(nowhere.contains("not on a branch"), "{nowhere}");
    said(&folder, &["checkout", "-q", "--orphan", "empty"]);
    let nothing = look_at_project(&folder, probe.as_ref()).unwrap_err();
    assert!(nothing.contains("on the branch empty yet"), "{nothing}");
}
