//! T-040 (SPEC #1942) — block-cd-command golden tests.

use std::path::{Path, PathBuf};

use gwt::cli::hook::block_cd_command;

fn root() -> PathBuf {
    std::env::temp_dir().join("gwt-test-worktree")
}

fn outside_root() -> PathBuf {
    root()
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("gwt-test-outside")
}

#[test]
fn cd_to_absolute_path_outside_worktree_is_blocked() {
    let decision = block_cd_command::evaluate_bash_command(
        &format!("cd {}", outside_root().display()),
        &root(),
    );
    assert!(
        decision.is_some(),
        "cd outside the worktree should be blocked"
    );
}

#[test]
fn cd_to_home_shortcut_is_blocked() {
    let decision = block_cd_command::evaluate_bash_command("cd ~", &root());
    assert!(decision.is_some(), "cd ~ should be blocked");
}

#[test]
fn cd_to_absolute_path_inside_worktree_is_allowed() {
    let decision = block_cd_command::evaluate_bash_command(
        &format!("cd {}/subdir", root().display()),
        &root(),
    );
    assert!(
        decision.is_none(),
        "cd into a path strictly under the root should be allowed, got {decision:?}"
    );
}

#[test]
fn cd_to_worktree_root_itself_is_allowed() {
    let decision =
        block_cd_command::evaluate_bash_command(&format!("cd {}", root().display()), &root());
    assert!(
        decision.is_none(),
        "cd to the root itself should be allowed"
    );
}

#[test]
fn non_cd_command_is_not_examined() {
    let decision = block_cd_command::evaluate_bash_command(
        &format!("echo cd {}", outside_root().display()),
        &root(),
    );
    assert!(
        decision.is_none(),
        "echo cd is not a cd command, must not be blocked"
    );
}

#[test]
fn grep_mentioning_cd_is_not_blocked() {
    let decision = block_cd_command::evaluate_bash_command("grep cd foo.txt", &root());
    assert!(
        decision.is_none(),
        "grep containing the literal word 'cd' must not be blocked"
    );
}

#[test]
fn adversarial_segment_after_innocuous_prefix_is_blocked() {
    let decision = block_cd_command::evaluate_bash_command(
        &format!("echo hello && cd {}", outside_root().display()),
        &root(),
    );
    assert!(
        decision.is_some(),
        "cd outside the worktree after an innocuous prefix must still be blocked"
    );
}

#[test]
fn equivalent_spellings_of_an_outside_target_are_blocked() {
    let outside = outside_root().display().to_string();
    for command in [
        format!("cd \"{outside}\""),
        format!("cd '{outside}'"),
        format!("cd -P {outside}"),
        format!("cd -- {outside}"),
        format!("pushd {outside}"),
        format!("(cd {outside} && ls)"),
        format!("bash -c 'cd {outside} && ls'"),
        format!("cd {} && cd ../..", root().display()),
        "cd ~/gwt-test-outside".to_string(),
        "cd \"$HOME/gwt-test-outside\"".to_string(),
        "cd ${HOME}".to_string(),
    ] {
        assert!(
            block_cd_command::evaluate_bash_command(&command, &root()).is_some(),
            "expected block: {command}"
        );
    }
}

#[test]
fn inside_and_unresolvable_targets_stay_allowed() {
    let inside = root().join("sub dir").display().to_string();
    for command in [
        format!("cd \"{inside}\""),
        format!("cd '{inside}' && ls"),
        "popd".to_string(),
        "echo 'cd /etc'".to_string(),
    ] {
        assert!(
            block_cd_command::evaluate_bash_command(&command, &root()).is_none(),
            "expected allow: {command}"
        );
    }
    // A target the hook can't resolve reads as a name below the directory the
    // command starts in.
    let start = std::env::current_dir().unwrap();
    for command in [
        "cd \"$(git rev-parse --show-toplevel)\"",
        "cd \"$REPO_ROOT\"",
    ] {
        assert!(
            block_cd_command::evaluate_bash_command(command, &start).is_none(),
            "expected allow: {command}"
        );
    }
}
