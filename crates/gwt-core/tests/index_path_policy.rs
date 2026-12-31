use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

use gwt_core::index::path_policy::{build_project_ignore_matcher, default_index_path_policy};
use tempfile::tempdir;

#[test]
fn index_path_policy_honors_nested_gitignore() {
    let dir = tempdir().expect("tempdir");
    let app = dir.path().join("packages/app");
    fs::create_dir_all(&app).expect("create app");
    fs::write(app.join(".gitignore"), "*.generated\n").expect("write nested gitignore");
    fs::write(app.join("view.generated"), "ignored").expect("write ignored file");

    let policy = default_index_path_policy();
    let matcher = build_project_ignore_matcher(dir.path());

    assert!(
        !policy.is_indexable_path(&matcher, dir.path(), &app.join("view.generated")),
        "nested .gitignore rules must be part of the index path policy"
    );
}

#[test]
fn index_path_policy_scopes_nested_gitignore_to_own_directory() {
    let dir = tempdir().expect("tempdir");
    let husky = dir.path().join(".husky/_");
    fs::create_dir_all(&husky).expect("create husky dir");
    fs::write(husky.join(".gitignore"), "*\n").expect("write nested wildcard ignore");
    fs::write(husky.join("shim.sh"), "ignored").expect("write nested ignored file");
    fs::write(dir.path().join("README.md"), "visible").expect("write root file");

    let policy = default_index_path_policy();
    let matcher = build_project_ignore_matcher(dir.path());

    assert!(
        policy.is_indexable_path(&matcher, dir.path(), &dir.path().join("README.md")),
        "nested wildcard .gitignore must not hide root files"
    );
    assert!(
        !policy.is_indexable_path(&matcher, dir.path(), &husky.join("shim.sh")),
        "nested wildcard .gitignore should still hide files in its own directory"
    );
}

#[test]
fn index_path_policy_honors_git_info_exclude() {
    let dir = tempdir().expect("tempdir");
    gwt_core::process::hidden_command("git")
        .arg("init")
        .arg(dir.path())
        .output()
        .expect("git init");
    fs::write(dir.path().join(".git/info/exclude"), "local-secret.txt\n")
        .expect("write info exclude");
    fs::write(dir.path().join("local-secret.txt"), "secret").expect("write excluded file");

    let policy = default_index_path_policy();
    let matcher = build_project_ignore_matcher(dir.path());

    assert!(
        !policy.is_indexable_path(&matcher, dir.path(), &dir.path().join("local-secret.txt")),
        "$GIT_DIR/info/exclude must be part of the project-local index policy"
    );
}

/// Git reads `info/exclude` first, so a `.gitignore` can re-include a file.
#[test]
fn index_path_policy_lets_gitignore_override_git_info_exclude() {
    let dir = tempdir().expect("tempdir");
    gwt_core::process::hidden_command("git")
        .arg("init")
        .arg(dir.path())
        .output()
        .expect("git init");
    fs::write(dir.path().join(".git/info/exclude"), "shared.txt\n").expect("write info exclude");
    fs::write(dir.path().join(".gitignore"), "!shared.txt\n").expect("write gitignore");
    fs::write(dir.path().join("shared.txt"), "shared").expect("write re-included file");

    let policy = default_index_path_policy();
    let matcher = build_project_ignore_matcher(dir.path());

    assert!(policy.is_indexable_path(&matcher, dir.path(), &dir.path().join("shared.txt")));
}

#[test]
fn index_path_policy_ignores_global_gitignore_files() {
    let dir = tempdir().expect("tempdir");
    let home = dir.path().join("home");
    fs::create_dir_all(home.join(".config/git")).expect("create global git config dir");
    fs::write(home.join(".config/git/ignore"), "global-only.txt\n").expect("write global ignore");
    fs::write(dir.path().join("global-only.txt"), "keep searchable").expect("write file");

    let policy = default_index_path_policy();
    let matcher = build_project_ignore_matcher(dir.path());

    assert!(
        policy.is_indexable_path(&matcher, dir.path(), &dir.path().join("global-only.txt")),
        "semantic index policy must not depend on user-global git ignore files"
    );
}

#[test]
fn index_path_policy_allowlists_shared_knowledge_files_only_under_gwt_work() {
    let dir = tempdir().expect("tempdir");
    let work = dir.path().join(".gwt/work");
    fs::create_dir_all(&work).expect("create work dir");
    let tasks = dir.path().join("tasks");
    fs::create_dir_all(&tasks).expect("create tasks");

    let policy = default_index_path_policy();
    let matcher = build_project_ignore_matcher(dir.path());

    // The shared knowledge files now live under the tracked `.gwt/work/`
    // directory and are allowlisted out of the broad `.gwt` deny prefix.
    assert!(policy.is_indexable_path(&matcher, dir.path(), &work.join("memory.md")));
    assert!(policy.is_indexable_path(&matcher, dir.path(), &work.join("discussions.md")));
    // The Work event log under the same directory is not allowlisted.
    assert!(!policy.is_indexable_path(&matcher, dir.path(), &work.join("events.jsonl")));
    for relative in [
        format!("events/{}.jsonl", "a".repeat(64)),
        format!("events/aa/{}.jsonl", "a".repeat(64)),
        format!("events/.{}.jsonl.create-123-test", "b".repeat(64)),
        format!("events/bb/.{}.jsonl.create-123-test", "b".repeat(64)),
    ] {
        assert!(
            !policy.is_indexable_path(&matcher, dir.path(), &work.join(relative)),
            "Work event shards and writer temp residue are coordination records, not project index input"
        );
    }
    // Legacy `tasks/` knowledge files are no longer allowlisted.
    assert!(!policy.is_indexable_path(&matcher, dir.path(), &tasks.join("memory.md")));
    assert!(!policy.is_indexable_path(&matcher, dir.path(), &tasks.join("discussions.md")));
    assert!(!policy.is_indexable_path(&matcher, dir.path(), &tasks.join("todo.md")));
    assert!(!policy.is_indexable_path(&matcher, dir.path(), &tasks.join("spec-1939/notes.md")));
}

#[test]
fn index_path_policy_denies_common_generated_directories() {
    let dir = tempdir().expect("tempdir");
    let policy = default_index_path_policy();
    let matcher = build_project_ignore_matcher(dir.path());

    for rel in [
        "node_modules/pkg/index.js",
        "target/debug/app",
        ".venv/lib/python/site.py",
        ".pytest_cache/v/cache/nodeids",
        ".gradle/caches/modules-2.bin",
        ".terraform/providers/state.json",
        "coverage/lcov.info",
        "dist/bundle.js",
        "build/output.o",
    ] {
        assert!(
            !policy.is_indexable_path(&matcher, dir.path(), &dir.path().join(rel)),
            "built-in generated directory should be denied: {rel}"
        );
    }
}

#[test]
fn builtin_path_batch_preserves_order_and_single_path_policy() {
    let dir = tempdir().expect("tempdir");
    let root = dir.path();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/keep.rs"), "keep").unwrap();
    let paths = [
        "src/keep.rs",
        "target/debug/app",
        ".gwt/config",
        "src/missing.rs",
        "src/fixture.SNAP",
    ]
    .map(|name| root.join(name))
    .to_vec();
    let policy = default_index_path_policy();
    let expected: Vec<_> = paths
        .iter()
        .filter(|path| !policy.is_builtin_denied_path(root, path))
        .cloned()
        .collect();
    assert_eq!(policy.filter_builtin_denied_paths(root, paths), expected);
    assert_eq!(
        expected,
        [root.join("src/keep.rs"), root.join("src/missing.rs")]
    );
}

#[cfg(unix)]
#[test]
fn builtin_path_batch_resolves_changed_root_and_file_symlinks() {
    use std::os::unix::fs::symlink;
    let dir = tempdir().unwrap();
    let first = dir.path().join("first");
    let second = dir.path().join("second");
    for root in [&first, &second] {
        fs::create_dir_all(root.join(".gwt")).unwrap();
        fs::write(root.join(".gwt/config"), "deny").unwrap();
        fs::write(root.join("keep.rs"), "keep").unwrap();
    }
    let root = dir.path().join("root");
    let file = first.join("link.rs");
    symlink(&first, &root).unwrap();
    symlink(first.join("keep.rs"), &file).unwrap();
    let policy = default_index_path_policy();
    assert_eq!(
        policy
            .filter_builtin_denied_paths(&root, vec![file.clone()])
            .as_slice(),
        std::slice::from_ref(&file)
    );
    fs::remove_file(&file).unwrap();
    symlink(first.join(".gwt/config"), &file).unwrap();
    assert!(policy
        .filter_builtin_denied_paths(&root, vec![file])
        .is_empty());
    fs::remove_file(&root).unwrap();
    symlink(&second, &root).unwrap();
    assert!(policy
        .filter_builtin_denied_paths(&root, vec![second.join(".gwt/config")])
        .is_empty());
}

#[cfg(windows)]
#[test]
fn builtin_path_batch_preserves_junction_targets_and_changes() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    for directory in ["src", ".gwt", "TARGET"] {
        fs::create_dir(root.join(directory)).unwrap();
        fs::write(root.join(directory).join("value.rs"), "value").unwrap();
    }
    let junction = |link: &std::path::Path, target: &std::path::Path| {
        let output = gwt_core::process::hidden_command("cmd")
            .args(["/D", "/C", "mklink", "/J"])
            .arg(link.components().collect::<std::path::PathBuf>())
            .arg(target.components().collect::<std::path::PathBuf>())
            .output()
            .unwrap();
        assert!(output.status.success(), "junction: {output:?}");
    };
    let outward = root.join(".gwt/redirect");
    let inward = root.join("src/redirect");
    junction(&outward, &root.join("src"));
    junction(&inward, &root.join(".gwt"));
    let paths = vec![
        outward.join("value.rs"),
        inward.join("value.rs"),
        root.join("target/value.rs"),
    ];
    let policy = default_index_path_policy();
    let expected: Vec<_> = paths
        .iter()
        .filter(|path| !policy.is_builtin_denied_path(root, path))
        .cloned()
        .collect();
    let actual = policy.filter_builtin_denied_paths(root, paths.clone());
    fs::remove_dir(&outward).unwrap();
    junction(&outward, &root.join(".gwt"));
    let after_change = policy.filter_builtin_denied_paths(root, vec![paths[0].clone()]);
    let scalar_after_change = policy.is_builtin_denied_path(root, &paths[0]);
    fs::remove_dir(&outward).unwrap();
    fs::remove_dir(&inward).unwrap();
    assert_eq!(actual, expected);
    assert_eq!(expected, [paths[0].clone(), paths[2].clone()]);
    assert!(scalar_after_change);
    assert!(after_change.is_empty());
}

/// The table that `test_index_path_policy.py` reads too.
#[derive(serde::Deserialize)]
struct IgnoreCases {
    rules: std::collections::BTreeMap<String, Vec<String>>,
    indexed: BTreeSet<String>,
    hidden: BTreeSet<String>,
    decided_by_gwt: DecidedByGwt,
}

#[derive(serde::Deserialize)]
struct DecidedByGwt {
    indexed: BTreeSet<String>,
    hidden: BTreeSet<String>,
}

fn git(root: &Path, args: &[&str]) -> String {
    let output = gwt_core::process::hidden_command("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .expect("git");
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stdout).expect("utf-8")
}

fn put(root: &Path, name: &str, text: &str) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().expect("parent")).expect("folder");
    fs::write(path, text).expect("file");
}

/// SPEC semantic-search-infrastructure FR-452: `.ignore` is read as ripgrep
/// reads it, so the index and a text search leave out the same files.
#[test]
fn ignore_files_select_the_files_ripgrep_selects() {
    let cases: IgnoreCases =
        serde_json::from_str(include_str!("../runtime/tests/project_ignore_cases.json"))
            .expect("cases");
    let dir = tempdir().expect("tempdir");
    let root = dunce::canonicalize(dir.path()).expect("root");
    git(&root, &["init", "-q"]);
    for (name, lines) in &cases.rules {
        put(&root, name, &(lines.join("\n") + "\n"));
    }
    let names: BTreeSet<&String> = [
        &cases.indexed,
        &cases.hidden,
        &cases.decided_by_gwt.indexed,
        &cases.decided_by_gwt.hidden,
    ]
    .into_iter()
    .flatten()
    .collect();
    for name in &names {
        put(&root, name, "text\n");
    }

    let walked: BTreeSet<String> = ignore::WalkBuilder::new(&root)
        .parents(false)
        .git_global(false)
        .build()
        .filter_map(|entry| {
            let name = entry
                .expect("entry")
                .path()
                .strip_prefix(&root)
                .unwrap()
                .to_owned();
            let name = name.to_string_lossy().replace('\\', "/");
            (cases.indexed.contains(&name) || cases.hidden.contains(&name)).then_some(name)
        })
        .collect();
    assert_eq!(walked, cases.indexed, "the table is what ripgrep does");

    let policy = default_index_path_policy();
    let matcher = build_project_ignore_matcher(&root);
    let expected: BTreeSet<String> = cases
        .indexed
        .union(&cases.decided_by_gwt.indexed)
        .cloned()
        .collect();
    let kept: BTreeSet<String> = names
        .iter()
        .filter(|name| policy.is_indexable_path(&matcher, &root, &root.join(name.as_str())))
        .map(|name| name.to_string())
        .collect();
    assert_eq!(kept, expected);

    // The inventory of the index poll: tracked or not, and what `!` brings back.
    let listed = |selection: &[&str]| -> Vec<PathBuf> {
        git(
            &root,
            &[&["ls-files", "--exclude-standard", "-z"], selection].concat(),
        )
        .split('\0')
        .filter(|name| !name.is_empty())
        .map(|name| root.join(name))
        .collect()
    };
    let inventory = || -> BTreeSet<String> {
        let files = policy.filter_builtin_denied_paths(&root, listed(&["--cached", "--others"]));
        policy
            .apply_ignore_files(&root, files, || {
                Ok::<_, std::convert::Infallible>(listed(&["--others", "--ignored", "--directory"]))
            })
            .unwrap()
            .into_iter()
            .map(|path| {
                let name = path.strip_prefix(&root).unwrap().to_string_lossy();
                name.replace('\\', "/")
            })
            .filter(|name| cases.indexed.contains(name) || cases.hidden.contains(name))
            .collect()
    };
    assert_eq!(inventory(), cases.indexed);
    git(&root, &["add", "-A"]);
    assert_eq!(
        inventory(),
        cases.indexed,
        "tracked files follow `.ignore` too"
    );
}

#[test]
fn a_project_without_an_ignore_file_asks_git_nothing_more() {
    let dir = tempdir().expect("tempdir");
    put(dir.path(), "src/a.rs", "");
    let paths = vec![dir.path().join("src/a.rs")];
    let kept = default_index_path_policy()
        .apply_ignore_files(dir.path(), paths.clone(), || Err("asked"))
        .expect("nothing is asked");
    assert_eq!(kept, paths);
}

/// What the watch looks at is what the index holds, also when a folder keeps
/// itself out with a `.gitignore` of `*`, as many tools do, and when a `!` line
/// is written in the folder it would name.
#[test]
fn apply_ignore_files_reads_the_rules_of_a_folder_git_lists_nothing_of() {
    let dir = tempdir().expect("tempdir");
    let root = dunce::canonicalize(dir.path()).unwrap();
    let put = |name: &str, text: &str| {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
        root.join(name)
    };
    let ignore = put(".ignore", "!notes.md\nruns/\n");
    let mut kept_out = Vec::new();
    kept_out.push(put("tool/.gitignore", "*\n"));
    kept_out.push(put("tool/state.json", "{}"));
    let notes = put("tool/notes.md", "back");
    put("runs/.ignore", "!**/\n");
    let run = put("runs/one.json", "{}");
    kept_out.push(notes.clone());
    let shown = default_index_path_policy()
        .apply_ignore_files(&root, vec![ignore.clone(), run], || {
            Ok::<_, ()>(kept_out.clone())
        })
        .unwrap();
    assert_eq!(shown, [ignore, notes]);
}
