use super::*;

pub(super) struct Fixture {
    pub(super) tmp: tempfile::TempDir,
    _home: gwt_core::test_support::ScopedGwtHome,
    pub(super) repo: PathBuf,
}

pub(super) fn git(cwd: &Path, args: &[&str]) {
    let output = gwt_core::process::hidden_command("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("git");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

pub(super) fn write(path: PathBuf, content: impl AsRef<[u8]>) {
    std::fs::create_dir_all(path.parent().expect("parent")).expect("folder");
    std::fs::write(path, content).expect("write");
}

impl Fixture {
    /// A checkout on `develop` whose commit is also `origin/develop`.
    pub(super) fn new() -> Self {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let home = gwt_core::test_support::ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        git(&repo, &["init", "-q", "-b", "develop"]);
        for (key, value) in [
            ("maintenance.auto", "false"),
            ("gc.auto", "0"),
            ("user.email", "t@example.com"),
            ("user.name", "t"),
            ("remote.origin.url", "https://github.com/owner/project.git"),
            ("remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"),
        ] {
            git(&repo, &["config", key, value]);
        }
        write(
            repo.join(".gitignore"),
            "*.log\n/local/\n.env.example.bak\n",
        );
        write(repo.join("README.md"), "# Project\nSecond line\n");
        write(repo.join("src/main.rs"), "fn main() {}\n");
        write(repo.join("src/Lib/mod.rs"), "");
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "init"]);
        git(
            &repo,
            &["update-ref", "refs/remotes/origin/develop", "HEAD"],
        );
        Self {
            tmp,
            _home: home,
            repo,
        }
    }

    pub(super) fn worktree(&self, branch: &str) -> PathBuf {
        let path = self.tmp.path().join("work").join(branch.replace('/', "-"));
        let shown = path.to_str().expect("utf8");
        git(
            &self.repo,
            &["worktree", "add", "-q", "--no-track", "-b", branch, shown],
        );
        path
    }

    fn view(&self, running: &[RunningAgent]) -> RepositoryView {
        load(&self.repo, running).expect("view")
    }

    pub(super) fn listed(&self, path: &Path) -> String {
        let path = canonical(path);
        self.view(&[])
            .worktrees
            .into_iter()
            .find(|worktree| canonical(Path::new(&worktree.path)) == path)
            .expect("listed worktree")
            .path
    }
}

fn kept<'a>(view: &'a RepositoryView, branch: &str) -> Option<&'a str> {
    view.worktrees
        .iter()
        .find(|worktree| worktree.branch.as_deref() == Some(branch))
        .unwrap_or_else(|| panic!("no worktree of {branch}"))
        .kept
        .as_deref()
}

/// AC-053: changes set aside before a forced cleanup are on the screen.
#[test]
fn a_view_lists_the_changes_set_aside_before_a_cleanup() {
    let fixture = Fixture::new();
    assert_eq!(
        fixture.view(&[]).saved_work,
        Some(SavedCopies {
            total: 0,
            copies: vec![]
        })
    );
    let worktree = fixture.worktree("work/issue-31");
    write(worktree.join("notes.txt"), "not committed\n");
    gwt_git::WorktreeManager::new(&fixture.repo)
        .rescue_uncommitted_work(&worktree, "work/issue-31")
        .expect("set aside")
        .expect("a saved copy");

    let saved = fixture.view(&[]).saved_work.expect("read");
    assert_eq!(saved.total, 1);
    assert_eq!(saved.copies[0].branch, "work/issue-31");
    assert_eq!(saved.copies[0].files, ["notes.txt"]);
    assert!(saved.copies[0].restore.starts_with("git branch recovered/"));
}

/// AC-057, AC-058: what the screen of what can be cleared reads. Looking
/// changes nothing.
#[test]
fn what_can_be_cleared_is_measured_and_judged_without_changing_it() {
    let fixture = Fixture::new();
    let worktree = fixture.worktree("work/issue-31");
    write(worktree.join("notes.txt"), "not committed\n");
    let shown = fixture.listed(&worktree);
    let before = measure_folder(&fixture.repo, &shown, &|| true).expect("measured");
    assert_eq!(before.build_cache, 0);
    write(worktree.join("target/CACHEDIR.TAG"), "");
    write(worktree.join("target/debug/app"), vec![7; 64 * 1024]);
    let built = measure_folder(&fixture.repo, &shown, &|| true).expect("measured");
    assert!(built.build_cache >= 64 * 1024, "{built:?}");
    assert_eq!(built.bytes, before.bytes + built.build_cache);
    assert!(
        measure_folder(&fixture.repo, &shown, &|| false).is_err(),
        "FR-108: it ends once the screen was left"
    );
    let outside = fixture.tmp.path().display().to_string();
    assert!(measure_folder(&fixture.repo, &outside, &|| true).is_err());

    std::fs::remove_dir_all(worktree.join("target")).expect("the build output");
    gwt_git::WorktreeManager::new(&fixture.repo)
        .rescue_uncommitted_work(&worktree, "work/issue-31")
        .expect("set aside")
        .expect("a saved copy");
    let saved = saved_work(&fixture.repo).expect("read");
    assert_eq!(saved.total, 1);
    let commit = &saved.copies[0].commit;
    assert_eq!(
        check_saved_work(&fixture.repo, commit).expect("judged"),
        Some("1 change is only here: notes.txt".to_string())
    );
    write(fixture.repo.join("notes.txt"), "not committed\n");
    git(&fixture.repo, &["add", "."]);
    git(&fixture.repo, &["commit", "-q", "-m", "landed"]);
    git(
        &fixture.repo,
        &["update-ref", "refs/remotes/origin/develop", "HEAD"],
    );
    assert_eq!(check_saved_work(&fixture.repo, commit), Ok(None));
    assert_eq!(saved_work(&fixture.repo), Ok(saved));
    let refused = set_projects_aside(&fixture.repo, "", &[], true).unwrap_err();
    assert!(
        refused.contains("switched off"),
        "AC-060: nothing moves until clearing is allowed: {refused}"
    );
}

/// AC-039: what one listing tells about branches and worktrees.
#[test]
fn a_view_names_the_branches_and_why_a_worktree_stays() {
    let fixture = Fixture::new();
    fixture.worktree("work/issue-12-export");
    let ahead = fixture.worktree("work/issue-13");
    write(ahead.join("new.txt"), "work\n");
    git(&ahead, &["add", "."]);
    git(&ahead, &["commit", "-q", "-m", "not merged"]);
    fixture.worktree("topic/other");
    let busy = fixture.worktree("work/issue-14");
    git(
        &fixture.repo,
        &["branch", "-q", "--track", "work/issue-15", "origin/develop"],
    );
    let running = RunningAgent {
        branch: "work/issue-14".to_string(),
        worktree: busy,
        agent: BranchAgent {
            window_id: "tab-1::agent-1".to_string(),
            name: "Hana".to_string(),
        },
    };

    let view = fixture.view(std::slice::from_ref(&running));

    assert_eq!(view.base.as_deref(), Some("develop"));
    assert_eq!(view.branches[0].name, "develop");
    assert!(view.branches[0].shared);
    let branch = |name: &str| {
        view.branches
            .iter()
            .find(|branch| branch.name == name)
            .unwrap_or_else(|| panic!("no {name}"))
    };
    assert_eq!(branch("work/issue-12-export").issue, Some(12));
    assert_eq!(branch("topic/other").issue, None);
    assert!(branch("work/issue-12-export").worktree.is_some());
    assert_eq!(
        branch("work/issue-15").upstream.as_deref(),
        Some("origin/develop")
    );
    assert!(branch("work/issue-15").worktree.is_none());
    // A merged branch nobody holds can be cleaned up by itself.
    assert_eq!(branch("work/issue-15").kept, None);
    assert!(branch("work/issue-12-export").kept.is_some());
    assert!(branch("work/issue-15").updated.is_some());
    assert_eq!(branch("work/issue-14").agents, vec![running.agent.clone()]);

    assert_eq!(kept(&view, "develop"), Some("The repository's main folder"));
    // Merged, but nobody looked inside: no reason, and no promise either.
    assert_eq!(kept(&view, "work/issue-12-export"), None);
    assert_eq!(
        kept(&view, "work/issue-13"),
        Some("Not merged into origin/develop")
    );
    assert_eq!(kept(&view, "topic/other"), Some("Not a gwt work/ branch"));
    assert_eq!(kept(&view, "work/issue-14"), Some("In use by Hana"));
}

#[test]
fn the_pm_s_own_place_is_told_apart_and_stays() {
    let fixture = Fixture::new();
    fixture.worktree("pm/resident");
    fixture.worktree("work/issue-12");
    git(
        &fixture.repo,
        &["update-ref", "refs/remotes/origin/pm/resident", "HEAD"],
    );
    let view = fixture.view(&[]);
    let own: Vec<_> = view
        .branches
        .iter()
        .filter(|branch| branch.pm)
        .map(|branch| (branch.name.as_str(), branch.kept.as_deref()))
        .collect();
    assert_eq!(own, [("pm/resident", Some("The PM's own branch"))]);
    assert_eq!(
        kept(&view, "pm/resident"),
        Some("The PM works from this folder")
    );
    assert_eq!(
        view.worktrees
            .iter()
            .filter(|worktree| worktree.pm)
            .map(|worktree| worktree.branch.as_deref())
            .collect::<Vec<_>>(),
        [Some("pm/resident")]
    );
    // On a computer without it, the one on GitHub is no work to carry on.
    git(
        &fixture.repo,
        &[
            "worktree",
            "remove",
            "--force",
            &fixture.listed(&fixture.tmp.path().join("work/pm-resident")),
        ],
    );
    git(&fixture.repo, &["branch", "-q", "-D", "pm/resident"]);
    assert_eq!(github_names(&fixture.view(&[])), Vec::<&str>::new());
}

#[test]
fn a_view_shows_a_missing_folder_and_a_gone_upstream() {
    let fixture = Fixture::new();
    let gone = fixture.worktree("work/issue-1");
    std::fs::remove_dir_all(&gone).expect("folder disappears");
    git(
        &fixture.repo,
        &["update-ref", "refs/remotes/origin/topic", "HEAD"],
    );
    git(
        &fixture.repo,
        &["branch", "-q", "--track", "topic", "origin/topic"],
    );
    git(
        &fixture.repo,
        &["update-ref", "-d", "refs/remotes/origin/topic"],
    );

    let view = fixture.view(&[]);

    assert_eq!(kept(&view, "work/issue-1"), Some("Its folder is missing"));
    let topic = view.branches.iter().find(|branch| branch.name == "topic");
    assert!(topic.expect("topic").upstream_gone);
    let missing = view.branches.iter().find(|b| b.name == "work/issue-1");
    assert!(missing.expect("branch").worktree.is_none(), "not readable");
}

/// repository-browser-window AC-055.
#[test]
fn a_branch_that_was_never_pushed_has_no_upstream_yet() {
    let fixture = Fixture::new();
    let path = fixture.tmp.path().join("work").join("fresh");
    gwt_git::WorktreeManager::new(&fixture.repo)
        .create_from_base_tracking_unpublished_remote("origin/develop", "work/fresh", &path)
        .expect("start");

    let view = fixture.view(&[]);

    let fresh = view.branches.iter().find(|b| b.name == "work/fresh");
    let fresh = fresh.expect("branch");
    assert_eq!(
        (fresh.upstream_gone, fresh.upstream.as_deref()),
        (false, None)
    );
}

/// The bare repository in the middle of a gwt project folder is no worktree,
/// and the folders beside it are named by their place in it.
#[test]
fn a_bare_project_lists_its_worktrees_by_their_place() {
    let fixture = Fixture::new();
    let folder = fixture.tmp.path().join("project");
    std::fs::create_dir_all(&folder).expect("folder");
    let bare = folder.join("project.git");
    let bare_shown = bare.to_str().expect("utf8");
    git(
        &folder,
        &[
            "clone",
            "-q",
            "--bare",
            fixture.repo.to_str().unwrap(),
            bare_shown,
        ],
    );
    git(
        &bare,
        &["update-ref", "refs/remotes/origin/develop", "develop"],
    );
    let develop = folder.join("develop");
    git(
        &bare,
        &[
            "worktree",
            "add",
            "-q",
            develop.to_str().unwrap(),
            "develop",
        ],
    );
    let work = folder.join("work/issue-3");
    git(
        &bare,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "work/issue-3",
            work.to_str().unwrap(),
        ],
    );

    let view = load(&develop, &[]).expect("view");

    let places: Vec<&str> = view
        .worktrees
        .iter()
        .map(|row| row.place.as_str())
        .collect();
    assert_eq!(places, ["develop", "work/issue-3"]);
    assert_eq!(kept(&view, "develop"), Some("gwt works from this folder"));
    assert_eq!(kept(&view, "work/issue-3"), None);
}

fn github_names(view: &RepositoryView) -> Vec<&str> {
    view.github.iter().map(|row| row.name.as_str()).collect()
}

/// AC-049: only what `origin` has and this computer does not, newest first.
#[test]
fn branches_that_are_only_on_github_are_listed_with_their_author() {
    let fixture = Fixture::new();
    let pushed = |name: &str, author: &str, date: &str| {
        let tree = String::from_utf8(
            gwt_core::process::hidden_command("git")
                .args(["commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", name])
                .env("GIT_AUTHOR_NAME", author)
                .env("GIT_COMMITTER_DATE", date)
                .current_dir(&fixture.repo)
                .output()
                .expect("commit-tree")
                .stdout,
        )
        .expect("utf8");
        git(
            &fixture.repo,
            &[
                "update-ref",
                &format!("refs/remotes/{name}"),
                tree.trim_end(),
            ],
        );
    };
    pushed("origin/fix/older", "Aki Mori", "2026-12-01T10:00:00+0900");
    pushed(
        "origin/work/issue-21-newer",
        "Ren",
        "2026-12-20T10:00:00+0900",
    );
    pushed("origin/main", "Aki Mori", "2026-12-21T10:00:00+0900");
    pushed("fork/topic", "Aki Mori", "2026-12-21T10:00:00+0900");
    pushed("origin/here", "Aki Mori", "2026-12-21T10:00:00+0900");
    pushed("origin/followed", "Aki Mori", "2026-12-21T10:00:00+0900");
    git(&fixture.repo, &["branch", "-q", "--no-track", "here"]);
    git(
        &fixture.repo,
        &["branch", "-q", "--track", "other-name", "origin/followed"],
    );
    git(
        &fixture.repo,
        &["update-ref", "refs/remotes/origin/finished", "HEAD"],
    );
    git(
        &fixture.repo,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/develop",
        ],
    );

    let view = fixture.view(&[]);

    let mut names = github_names(&view);
    // Made by the fixture, today: the newest of them.
    assert_eq!(names.remove(0), "finished");
    assert_eq!(names, ["work/issue-21-newer", "fix/older"]);
    let row = |name: &str| view.github.iter().find(|row| row.name == name).unwrap();
    assert!(row("finished").merged);
    let newer = row("work/issue-21-newer");
    assert_eq!(
        (newer.author.as_deref(), newer.issue, newer.merged),
        (Some("Ren"), Some(21), false)
    );
    assert_eq!(row("fix/older").author.as_deref(), Some("Aki Mori"));
    assert!(row("fix/older").updated.is_some());
    assert_eq!(view.github_checked_at, None, "nothing was fetched yet");
}

/// AC-050: opening the screen asks GitHub nothing; a check follows it.
#[test]
fn github_is_asked_only_by_a_check() {
    let fixture = Fixture::new();
    let origin = fixture.tmp.path().join("origin.git");
    let shown = origin.to_str().expect("utf8");
    git(
        &fixture.repo,
        &[
            "clone",
            "-q",
            "--bare",
            fixture.repo.to_str().unwrap(),
            shown,
        ],
    );
    git(&fixture.repo, &["config", "remote.origin.url", shown]);
    git(&origin, &["branch", "from-elsewhere", "develop"]);

    assert!(github_names(&fixture.view(&[])).is_empty());
    let checked = check_github(&fixture.repo, &[]).expect("checked");
    assert_eq!(github_names(&checked), ["from-elsewhere"]);
    let at = checked.github_checked_at.expect("when it was checked");
    assert!(gwt_core::timestamp::UtcTimestamp::parse_rfc3339(&at).is_some());

    git(&origin, &["branch", "-D", "from-elsewhere"]);
    assert_eq!(github_names(&fixture.view(&[])), ["from-elsewhere"]);
    assert!(!is_gone(&fixture.repo, "from-elsewhere"), "as far as known");
    let checked = check_github(&fixture.repo, &[]).expect("checked");
    assert!(github_names(&checked).is_empty(), "a deleted one goes");

    std::fs::rename(&origin, fixture.tmp.path().join("away")).expect("origin goes away");
    assert!(is_gone(&fixture.repo, "from-elsewhere"));
    assert!(!is_gone(&fixture.repo, "develop"));
    let refused = check_github(&fixture.repo, &[]).expect_err("unreachable");
    assert!(refused.contains("GitHub could not be reached"), "{refused}");
    assert_eq!(
        fixture.view(&[]).github_checked_at,
        None,
        "a failed fetch is no check"
    );
}

/// AC-044: one level at a time, folders first, without what is hidden.
#[test]
fn files_are_listed_one_level_at_a_time_without_hidden_ones() {
    let fixture = Fixture::new();
    for (path, content) in [
        (".env", "KEY=value"),
        (".env.local", "KEY=value"),
        (".env.example", "KEY="),
        ("debug.log", "noise"),
        ("local/notes.txt", "noise"),
        ("tasks/todo.md", "record"),
        // Only a search reads this file; the screen shows what Git keeps.
        (".ignore", "src/\nREADME.md\nnew file.txt\n"),
        ("src/node_modules/x/index.js", "noise"),
        ("new file.txt", "not committed yet"),
        ("--odd.txt", "odd"),
        // Windows has no file of this name.
        #[cfg(unix)]
        (":(glob)*.txt", "odd"),
    ] {
        write(fixture.repo.join(path), content);
    }
    let root = fixture.listed(&fixture.repo);
    let names = |directory: &str| {
        let (entries, truncated) = list_files(&fixture.repo, &root, directory).expect("list");
        assert!(!truncated);
        entries
            .into_iter()
            .map(|entry| (entry.path, entry.directory))
            .collect::<Vec<_>>()
    };

    assert_eq!(
        names(""),
        [
            ("src", true),
            ("--odd.txt", false),
            (".env.example", false),
            (".gitignore", false),
            (".ignore", false),
            #[cfg(unix)]
            (":(glob)*.txt", false),
            ("new file.txt", false),
            ("README.md", false),
        ]
        .map(|(path, directory)| (path.to_string(), directory))
    );
    assert_eq!(
        names("src"),
        [
            ("src/Lib".to_string(), true),
            ("src/main.rs".to_string(), false)
        ]
    );
    for hidden in [
        ".git",
        "local",
        "tasks",
        "src/node_modules",
        "..",
        "/",
        "src/../..",
    ] {
        assert!(
            list_files(&fixture.repo, &root, hidden).is_err(),
            "{hidden} is listed"
        );
    }
}

/// AC-044: a file that is not listed is not read either.
#[test]
fn a_hidden_file_or_a_foreign_folder_is_refused() {
    let fixture = Fixture::new();
    let outside = fixture.tmp.path().join("outside");
    write(outside.join("secret.txt"), "secret");
    write(fixture.repo.join(".env"), "KEY=value");
    write(fixture.repo.join("debug.log"), "noise");
    git(&fixture.repo, &["add", "-f", ".env"]);
    let root = fixture.listed(&fixture.repo);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, fixture.repo.join("way-out")).expect("link");
        std::os::unix::fs::symlink(".env", fixture.repo.join("alias.txt")).expect("link");
        std::os::unix::fs::symlink("debug.log", fixture.repo.join("noise.txt")).expect("link");
        let (entries, _) = list_files(&fixture.repo, &root, "").expect("list");
        assert!(!entries
            .iter()
            .any(|entry| entry.name == "way-out" || entry.name == "alias.txt"));
        for link in ["way-out/secret.txt", "alias.txt", "noise.txt"] {
            assert_eq!(
                read_file(&fixture.repo, &root, link).expect("answer"),
                FileContent::Denied,
                "{link}"
            );
        }
    }
    for path in [
        ".env",
        ".ENV",
        ".git/config",
        ".GIT/config",
        "debug.log",
        "../outside/secret.txt",
        "",
    ] {
        assert_eq!(
            read_file(&fixture.repo, &root, path).expect("answer"),
            FileContent::Denied,
            "{path}"
        );
    }
    let foreign = outside.to_str().expect("utf8");
    assert!(read_file(&fixture.repo, foreign, "secret.txt").is_err());
    assert!(list_files(&fixture.repo, foreign, "").is_err());
}

#[test]
fn a_file_is_read_as_text_or_says_why_not() {
    let fixture = Fixture::new();
    let repo = &fixture.repo;
    write(repo.join("bom.txt"), b"\xEF\xBB\xBFwith a mark");
    write(repo.join("wide.txt"), b"\xFF\xFEH\0i\0");
    write(repo.join("image.bin"), b"\x89PNG\0\0");
    // "日本" in Shift-JIS: not shown as wrong characters.
    write(repo.join("sjis.txt"), b"\x93\xFA\x96\x7B");
    let large = std::fs::File::create(repo.join("large.txt")).expect("large");
    large.set_len(TEXT_MAX_BYTES + 1).expect("size");
    let root = fixture.listed(repo);
    let read = |path: &str| read_file(repo, &root, path).expect("answer");
    let text = |text: &str| FileContent::Text {
        text: text.to_string(),
    };

    assert_eq!(read("README.md"), text("# Project\nSecond line\n"));
    assert_eq!(read("src/Lib/mod.rs"), text(""));
    assert_eq!(read("bom.txt"), text("with a mark"));
    assert_eq!(read("wide.txt"), text("Hi"));
    assert_eq!(read("image.bin"), FileContent::Binary);
    assert_eq!(read("sjis.txt"), FileContent::Binary);
    assert_eq!(
        read("large.txt"),
        FileContent::TooLarge {
            bytes: TEXT_MAX_BYTES + 1
        }
    );
    assert_eq!(read("src"), FileContent::NotAFile);
    assert_eq!(read("absent.txt"), FileContent::Missing);
}

/// The automatic cleanup stays off until somebody chooses, and a choice for
/// one project leaves the computer's setting and the other projects alone.
#[test]
fn the_automatic_cleanup_is_chosen_per_project() {
    use gwt_config::WorktreeCleanupMode as Mode;

    let fixture = Fixture::new();
    let config = gwt_core::paths::gwt_config_path();
    write(
        config.clone(),
        "debug = true\n[worktree_cleanup]\nmode = \"off\"\n[worktree_cleanup.projects]\n\"Owner/Project\" = \"off\"\n\"other/one\" = \"propose\"\n",
    );
    let shown = fixture.view(&[]).auto_cleanup;
    assert_eq!((shown.device, shown.project), (Mode::Off, Some(Mode::Off)));
    assert!(shown.repository_known && shown.recent.is_empty());

    let chosen = set_auto_cleanup(&fixture.repo, Some(Mode::Auto)).expect("saved");
    assert_eq!(
        (chosen.device, chosen.project),
        (Mode::Off, Some(Mode::Auto))
    );
    let saved = gwt_config::Settings::load_from_path(&config).expect("settings");
    assert!(saved.debug);
    assert_eq!(saved.worktree_cleanup.projects.len(), 2);
    assert_eq!(
        saved.worktree_cleanup.mode_for(Some("other/one")),
        Mode::Propose
    );

    let follows = set_auto_cleanup(&fixture.repo, None).expect("saved");
    assert_eq!((follows.device, follows.project), (Mode::Off, None));

    git(&fixture.repo, &["config", "--unset", "remote.origin.url"]);
    assert!(set_auto_cleanup(&fixture.repo, Some(Mode::Auto)).is_err());
}
