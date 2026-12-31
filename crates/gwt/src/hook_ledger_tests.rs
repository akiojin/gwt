use std::{
    fs,
    path::{Path, PathBuf},
};

use gwt_skills::settings_local::{GeneratedHook, HookConfigWrite};
use serde_json::json;

use super::*;

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    ledgers: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        fs::create_dir_all(root.join("work/.claude")).unwrap();
        fs::write(root.join("work/.git"), "gitdir: /repo/worktrees/work\n").unwrap();
        fs::write(settings(&root), "{}").unwrap();
        Self {
            ledgers: root.join("ledgers"),
            root,
            _dir: dir,
        }
    }

    fn settle(&self, before: &[GeneratedHook], after: &[GeneratedHook], worked: bool) {
        let write = HookConfigWrite {
            path: settings(&self.root),
            before: before.to_vec(),
            after: after.to_vec(),
        };
        settle_in(&self.ledgers, &write, || worked).unwrap();
    }

    fn ledger_path(&self) -> PathBuf {
        ledger_path(&self.ledgers, &settings(&self.root))
    }

    fn ledger(&self) -> HookLedger {
        read(&self.ledger_path()).unwrap().unwrap()
    }

    fn observe(&self, hooks: &[GeneratedHook]) -> HookOwnership {
        observe_in(&self.ledgers, &settings(&self.root), hooks)
    }
}

fn settings(root: &Path) -> PathBuf {
    root.join("work/.claude/settings.local.json")
}

fn hook(event: &str, bin: &str, group: usize) -> GeneratedHook {
    GeneratedHook {
        event: event.into(),
        matcher: "*".into(),
        definition: json!({"type": "command", "command": format!("'{bin}' hook event {event}")}),
        group,
        handler: 0,
    }
}

fn evidence(ledger: &HookLedger) -> Vec<OwnershipEvidence> {
    ledger.owned.iter().map(|owned| owned.evidence).collect()
}

#[test]
fn a_hook_gwt_adds_is_recorded_with_its_whole_definition() {
    let fixture = Fixture::new();
    let added = [hook("Stop", "/app/gwtd", 1)];
    // No agent of gwt has worked here: writing it is proof enough.
    fixture.settle(&[], &added, false);

    let ledger = fixture.ledger();
    assert_eq!(evidence(&ledger), [OwnershipEvidence::Written]);
    assert_eq!(ledger.owned[0].hook, added[0]);
    assert_eq!(ledger.settings, settings(&fixture.root));
    assert_eq!(fixture.observe(&added).owned, 1);
}

#[test]
fn a_hook_found_in_gwts_form_needs_proof() {
    let found = [hook("Stop", "/app/gwtd", 0)];
    let proven = Fixture::new();
    proven.settle(&found, &found, true);
    assert_eq!(evidence(&proven.ledger()), [OwnershipEvidence::AgentRecord]);

    let unproven = Fixture::new();
    unproven.settle(&found, &found, false);
    assert!(unproven.ledger().owned.is_empty());
    // gwt's own agent runs here from now on, which proves nothing about how
    // the hook got here.
    let updated = [hook("Stop", "/app2/gwtd", 0)];
    unproven.settle(&found, &found, true);
    unproven.settle(&found, &updated, true);
    assert!(unproven.ledger().owned.is_empty());
    let seen = unproven.observe(&updated);
    assert_eq!((seen.owned, seen.unproven.len()), (0, 1));
}

#[test]
fn two_hooks_in_gwts_form_for_one_event_are_not_told_apart() {
    let fixture = Fixture::new();
    let found = [
        hook("Stop", "/app/gwtd", 0),
        hook("Stop", "/other/gwtd", 1),
        hook("SessionStart", "/app/gwtd", 0),
    ];
    fixture.settle(&found, &found, true);
    let ledger = fixture.ledger();
    assert_eq!(ledger.unproven, found[..2]);
    assert_eq!(ledger.owned[0].hook, found[2]);
}

#[test]
fn a_hook_beside_the_owned_one_does_not_become_gwts() {
    let fixture = Fixture::new();
    let owned = hook("Stop", "/app/gwtd", 0);
    fixture.settle(&[], std::slice::from_ref(&owned), false);
    let both = [owned.clone(), hook("Stop", "/mine/gwtd", 1)];
    fixture.settle(&both, &both, true);
    let ledger = fixture.ledger();
    assert_eq!(ledger.owned.len(), 1);
    assert_eq!(ledger.owned[0].hook, owned);
    assert_eq!(ledger.unproven, both[1..]);
}

#[test]
fn an_update_of_an_owned_hook_keeps_its_proof() {
    let fixture = Fixture::new();
    let old = [hook("Stop", "/app/gwtd", 0)];
    let new = [hook("Stop", "/app2/gwtd", 0)];
    fixture.settle(&[], &old, false);
    fixture.settle(&old, &new, false);
    let ledger = fixture.ledger();
    assert_eq!(ledger.owned.len(), 1);
    assert_eq!(ledger.owned[0].hook, new[0]);
    assert_eq!(evidence(&ledger), [OwnershipEvidence::Written]);
}

#[test]
fn a_hook_edited_by_hand_is_no_longer_the_one_gwt_wrote() {
    let fixture = Fixture::new();
    let written = [hook("Stop", "/app/gwtd", 0)];
    let edited = [hook("Stop", "/mine/gwtd", 0)];
    fixture.settle(&[], &written, false);
    assert_eq!(fixture.observe(&edited).unrecorded.len(), 1);
    // gwt's agents work here, and still gwt did not write this one.
    fixture.settle(&edited, &edited, true);
    let ledger = fixture.ledger();
    assert!(ledger.owned.is_empty());
    assert_eq!(ledger.unproven, edited);
}

#[test]
fn a_removed_hook_leaves_the_ledger() {
    let fixture = Fixture::new();
    let both = [
        hook("Stop", "/app/gwtd", 0),
        hook("SessionStart", "/app/gwtd", 0),
    ];
    fixture.settle(&[], &both, false);
    fixture.settle(&both[1..], &both[1..], false);
    let ledger = fixture.ledger();
    assert_eq!(ledger.owned.len(), 1);
    assert_eq!(ledger.owned[0].hook, both[1]);
}

#[test]
fn an_unchanged_file_leaves_the_ledger_untouched() {
    let fixture = Fixture::new();
    let hooks = [hook("Stop", "/app/gwtd", 0)];
    fixture.settle(&[], &hooks, false);
    let stamp = UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    let file = fs::File::options()
        .write(true)
        .open(fixture.ledger_path())
        .unwrap();
    file.set_modified(stamp).unwrap();
    fixture.settle(&hooks, &hooks, false);
    let modified = fs::metadata(fixture.ledger_path())
        .unwrap()
        .modified()
        .unwrap();
    assert_eq!(modified, stamp);
}

#[test]
fn a_new_worktree_at_the_same_place_starts_without_the_old_ledger() {
    let fixture = Fixture::new();
    let hooks = [hook("Stop", "/app/gwtd", 0)];
    fixture.settle(&[], &hooks, false);
    fs::write(
        fixture.root.join("work/.git"),
        "gitdir: /repo/worktrees/work2\n",
    )
    .unwrap();
    let seen = fixture.observe(&hooks);
    assert_eq!((seen.ledger, seen.owned), (LedgerState::Missing, 0));
    fixture.settle(&hooks, &hooks, false);
    assert!(fixture.ledger().owned.is_empty());
}

#[test]
fn a_ledger_that_does_not_read_owns_nothing_and_stays_as_it_is() {
    let fixture = Fixture::new();
    let hooks = [hook("Stop", "/app/gwtd", 0)];
    fixture.settle(&[], &hooks, false);
    let newer = fs::read_to_string(fixture.ledger_path())
        .unwrap()
        .replace("\"schema_version\": 1", "\"schema_version\": 2");
    for content in ["{ broken", newer.as_str()] {
        fs::write(fixture.ledger_path(), content).unwrap();
        let write = HookConfigWrite {
            path: settings(&fixture.root),
            before: hooks.to_vec(),
            after: hooks.to_vec(),
        };
        assert!(settle_in(&fixture.ledgers, &write, || true).is_err());
        assert_eq!(fs::read_to_string(fixture.ledger_path()).unwrap(), content);
        let seen = fixture.observe(&hooks);
        assert_eq!((seen.ledger, seen.owned), (LedgerState::Unreadable, 0));
    }
}

#[test]
fn settings_that_git_tracks_get_no_ledger() {
    let fixture = Fixture::new();
    let work = fixture.root.join("work");
    fs::remove_file(work.join(".git")).unwrap();
    let git = |args: &[&str]| {
        let mut command = gwt_core::process::hidden_command("git");
        gwt_core::process::scrub_git_env(&mut command);
        assert!(command
            .arg("-C")
            .arg(&work)
            .args(args)
            .status()
            .unwrap()
            .success());
    };
    git(&["init", "-q"]);
    git(&["add", "-f", ".claude/settings.local.json"]);
    let hooks = [hook("Stop", "/app/gwtd", 0)];
    fixture.settle(&[], &hooks, true);
    assert!(!fixture.ledger_path().exists());
    let seen = observe(&settings(&fixture.root), &hooks, |_| false);
    assert_eq!(seen.ledger, LedgerState::SharedByGit);
    assert_eq!(seen.agent_record, None);
}

#[test]
fn an_agent_in_any_linked_worktree_vouches_for_the_shared_codex_hooks() {
    let home = tempfile::tempdir().unwrap();
    let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
    let root = dunce::canonicalize(home.path()).unwrap();
    let (main, linked) = (root.join("main"), root.join("linked"));
    for dir in [main.join(".codex"), main.join(".claude"), linked.clone()] {
        fs::create_dir_all(dir).unwrap();
    }
    let git_dir = main.join(".git/worktrees/linked");
    fs::create_dir_all(&git_dir).unwrap();
    fs::write(
        linked.join(".git"),
        format!("gitdir: {}\n", git_dir.display()),
    )
    .unwrap();
    let (codex, claude) = (
        main.join(".codex/hooks.json"),
        main.join(".claude/settings.local.json"),
    );
    fs::write(&codex, "{}").unwrap();
    fs::write(&claude, "{}").unwrap();
    assert!(!agent_worked_for(&codex));

    gwt_agent::Session::new(&linked, "work/linked", gwt_agent::AgentId::Codex)
        .save(&gwt_core::paths::gwt_sessions_dir())
        .unwrap();
    assert!(agent_worked_for(&codex));
    assert!(!agent_worked_for(&claude));

    // The worktree was made again after that agent.
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
    let dot_git = fs::File::options().write(true).open(linked.join(".git"));
    dot_git.unwrap().set_modified(later).unwrap();
    assert!(!agent_worked_for(&codex));
}

#[test]
fn regeneration_records_what_it_wrote_and_changes_no_hook_for_it() {
    let home = tempfile::tempdir().unwrap();
    let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
    let worktree = home.path().join("work");
    fs::create_dir_all(&worktree).unwrap();
    let write = gwt_skills::generate_settings_local(&worktree).unwrap();
    assert!(write.before.is_empty() && !write.after.is_empty());
    let content = fs::read(&write.path).unwrap();
    settle(std::slice::from_ref(&write));

    let seen = observe(&write.path, &write.after, |_| false);
    assert_eq!(seen.ledger, LedgerState::Present);
    assert_eq!(seen.owned, write.after.len());
    assert_eq!(fs::read(&write.path).unwrap(), content);
    assert_eq!(fs::read_dir(&worktree).unwrap().count(), 1);
}
