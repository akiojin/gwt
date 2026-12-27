//! The command the pull request check runs, on a real repository
//! (spec-management FR-047, AC-032).

use std::path::Path;
use std::process::{Command, Output};

#[allow(clippy::disallowed_methods)]
fn run(program: &str, root: &Path, arguments: &[&str], text: &str) -> Output {
    Command::new(program)
        .args(arguments)
        .current_dir(root)
        .env("CHANGE_TEXT", text)
        .output()
        .expect(program)
}

fn git(root: &Path, arguments: &[&str]) {
    let settings = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
    let output = run("git", root, &[&settings[..], arguments].concat(), "");
    assert!(
        output.status.success(),
        "{arguments:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn commit(root: &Path, files: &[(&str, &str)], message: &str) {
    for (path, text) in files {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().expect("folder")).expect("folder");
        std::fs::write(path, text).expect("file");
    }
    git(root, &["add", "--all"]);
    git(root, &["commit", "--quiet", "--message", message]);
}

fn check(root: &Path, text: &str) -> String {
    let arguments = [
        "check",
        "--base",
        "HEAD~1",
        "--text-env",
        "CHANGE_TEXT",
        "--annotate",
    ];
    let output = run(env!("CARGO_BIN_EXE_gwt-spec-links"), root, &arguments, text);
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).expect("text")
}

const SPEC: &str = "---\nid: seat\ntitle: 席\nversion: 1\nstatus: current\nissues: []\n---\n\n## 機能要件\n\n- **FR-001**: 席は1つ。\n";

#[test]
fn the_check_tells_and_never_fails() {
    let folder = tempfile::tempdir().expect("folder");
    let root = folder.path();
    git(root, &["init", "--quiet", "--initial-branch=main"]);
    commit(
        root,
        &[
            ("specs/core/seat.md", SPEC),
            (
                "src/seat.rs",
                "// seat FR-001\nfn seat() {\n    one();\n}\n",
            ),
        ],
        "start",
    );
    commit(
        root,
        &[(
            "src/seat.rs",
            "// seat FR-001\nfn seat() {\n    two();\n-- not a header\n}\n",
        )],
        "fix: two seats",
    );

    let told = check(root, "Two seats, 100%");
    assert!(told.starts_with("::warning"), "{told}");
    assert_eq!(
        told.lines().count(),
        1,
        "one annotation is one line: {told}"
    );
    assert!(told.contains("specs/core/seat.md FR-001"), "{told}");

    let said = check(root, "Spec: specs/core/seat.md FR-001");
    assert_eq!(said, "Specifications and code: nothing to say.\n");

    // A commit can say it as well as the pull request.
    commit(
        root,
        &[(
            "src/seat.rs",
            "// seat FR-001\nfn seat() {\n    three();\n}\n",
        )],
        "refactor: rename\n\nSpec unchanged: only the name of the helper changes",
    );
    assert_eq!(check(root, ""), said);

    let program = env!("CARGO_BIN_EXE_gwt-spec-links");
    let of_spec = run(program, root, &["of", "seat"], "");
    let of_spec = String::from_utf8_lossy(&of_spec.stdout).into_owned();
    assert!(of_spec.contains("FR-001 code src/seat.rs:1"), "{of_spec}");
    let of_file = run(program, root, &["of", "src/seat.rs"], "");
    assert_eq!(
        String::from_utf8_lossy(&of_file.stdout),
        "specs/core/seat.md FR-001\n"
    );
    let unreadable = run(program, root, &["check", "--base", "nowhere"], "");
    assert_eq!(unreadable.status.code(), Some(2));
}
