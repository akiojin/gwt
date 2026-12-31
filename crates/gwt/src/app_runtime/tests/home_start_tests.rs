//! What was open when gwt ended goes on from Home
//! (project-per-browser-tab FR-PW-010).

use super::*;
use gwt_core::project_execution_policy::{self as store, Choice, EffectState};
use std::time::Duration;

fn run_automatically(root: &Path, on: bool) {
    let path = gwt::scheduler_prefs_path_for_repo_path(root);
    let mut prefs = gwt::load_scheduler_prefs(&path).unwrap();
    prefs.enabled = on;
    gwt::save_scheduler_prefs(&path, &prefs).unwrap();
}

fn pause_pm(root: &Path, paused: bool) {
    let path = gwt::pm_registry::pm_prefs_path_for_repo_path(root);
    let mut prefs = gwt::pm_registry::load_pm_prefs(&path).unwrap();
    prefs.settings.paused = paused;
    gwt::pm_registry::save_pm_prefs(&path, &prefs).unwrap();
}

/// gwt just started with these projects; no page of theirs is open.
fn started_again(temp: &Path, names: &[&str]) -> (AppRuntime, Vec<ProjectContext>) {
    let tabs = names
        .iter()
        .map(|name| {
            let repo = temp.join(name);
            fs::create_dir_all(&repo).unwrap();
            init_repo_with_initial_commit(&repo);
            run_automatically(&repo, true);
            sample_project_tab(name, name, repo, ProjectKind::Git, &[])
        })
        .collect();
    let mut runtime = sample_runtime(temp, tabs, names.first().copied());
    let contexts: Vec<_> = names
        .iter()
        .map(|name| runtime.project_context(name).unwrap())
        .collect();
    for context in &contexts {
        runtime
            .project_state_mut(context)
            .unwrap()
            .project_views
            .clear_fixture_views();
        let _ = fs::remove_file(gwt::project_execution_policy::observation_path(
            &context.project_root,
        ));
    }
    runtime.remember_restored_projects();
    (runtime, contexts)
}

fn choose(context: &ProjectContext, choice: Choice, effect: Option<EffectState>) {
    let request = store::ChoiceRequest {
        operation_id: uuid::Uuid::new_v4().to_string(),
        expected_revision: store::load(&context.project_root).unwrap().revision,
        generation: context.generation,
        choice,
        consent_source_id: "close".into(),
        actor: "browser:fixture".into(),
        authorized_work_lineage: Vec::new(),
    };
    store::choose(&context.project_root, &request).unwrap();
    if let Some(effect) = effect {
        store::record_effect(&context.project_root, &request.operation_id, effect, None).unwrap();
    }
}

fn started(runtime: &AppRuntime, contexts: &[ProjectContext]) -> Vec<bool> {
    contexts
        .iter()
        .map(|context| {
            let open = gwt::project_execution_policy::actual_open(&context.project_root).unwrap();
            assert_eq!(
                open,
                runtime
                    .project_state(context)
                    .unwrap()
                    .project_views
                    .is_open(),
                "the daemon and the app agree"
            );
            open
        })
        .collect()
}

#[test]
fn projects_go_on_from_home_one_after_another_and_only_while_a_page_is_open() {
    let _pm = super::super::pm::test_gate::PmEnsureTestGuard::enable();
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, contexts) = started_again(temp.path(), &["one", "two", "three"]);
    let now = Instant::now();
    runtime.follow_home(false, now);
    assert_eq!(started(&runtime, &contexts), [false; 3], "no page is open");

    runtime.follow_home(true, now);
    assert_eq!(started(&runtime, &contexts), [true, false, false]);
    assert_eq!(
        runtime
            .project_state(&contexts[0])
            .unwrap()
            .pending_pm_worktree_preparations
            .len(),
        1,
        "its Project Manager starts"
    );
    assert_eq!(
        runtime
            .project_state(&contexts[0])
            .unwrap()
            .project_views
            .view_count(),
        0,
        "it is no page that a person could close"
    );
    runtime.follow_home(true, now + Duration::from_secs(1));
    assert_eq!(started(&runtime, &contexts), [true, false, false]);
    runtime.follow_home(true, now + Duration::from_secs(6));
    assert_eq!(started(&runtime, &contexts), [true, true, false]);
    runtime.follow_home(true, now + Duration::from_secs(12));
    assert_eq!(started(&runtime, &contexts), [true; 3]);

    runtime.follow_home(false, now + Duration::from_secs(13));
    assert_eq!(
        started(&runtime, &contexts),
        [false; 3],
        "nothing new starts without a page"
    );
    runtime.follow_home(true, now + Duration::from_secs(18));
    assert_eq!(started(&runtime, &contexts), [true, false, false]);
}

#[test]
fn a_project_that_does_not_run_by_itself_waits_until_it_is_switched_on() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, contexts) = started_again(temp.path(), &["off", "stopped", "on"]);
    run_automatically(&contexts[0].project_root, false);
    pause_pm(&contexts[1].project_root, true);
    let now = Instant::now();
    runtime.follow_home(true, now);
    assert_eq!(
        started(&runtime, &contexts),
        [false, false, true],
        "it does not wait for those that do not start"
    );
    runtime.follow_home(true, now + Duration::from_secs(6));
    assert_eq!(started(&runtime, &contexts), [false, false, true]);

    run_automatically(&contexts[0].project_root, true);
    runtime.look_again_at_restored_project("off");
    runtime.follow_home(true, now + Duration::from_secs(12));
    assert_eq!(started(&runtime, &contexts), [true, false, true]);
    run_automatically(&contexts[0].project_root, false);
    runtime.look_again_at_restored_project("off");
    runtime.follow_home(true, now + Duration::from_secs(18));
    assert_eq!(started(&runtime, &contexts), [false, false, true]);
}

#[test]
fn a_project_the_person_closed_stays_closed_until_they_open_it() {
    for (choice, effect) in [
        (Choice::Stop, Some(EffectState::Confirmed)),
        (Choice::Stop, None),
        (Choice::Continue, Some(EffectState::Confirmed)),
    ] {
        let temp = tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let (mut runtime, contexts) = started_again(temp.path(), &["closed"]);
        choose(&contexts[0], choice, effect);
        let nothing = |runtime: &mut AppRuntime, when: &str| {
            runtime.home_start.next_at = None;
            runtime.follow_home(true, Instant::now());
            let state = runtime.project_state(&contexts[0]).unwrap();
            assert!(
                state.project_views.home.is_none(),
                "{choice:?} {effect:?} {when}"
            );
        };
        nothing(&mut runtime, "in the same run");
        runtime.home_start = Default::default();
        runtime.remember_restored_projects();
        nothing(&mut runtime, "after a restart");
        if effect.is_none() {
            continue;
        }

        // Opened after that, and still open when gwt ended, twice: a run in
        // which nobody opened anything forgets nothing.
        let root = &contexts[0].project_root;
        let revision = store::load(root).unwrap().revision;
        gwt::project_execution_policy::note_opened(root, revision).unwrap();
        for _ in 0..2 {
            runtime.home_start = Default::default();
            runtime.remember_restored_projects();
            runtime.persist_actual_project_views(&contexts[0]).unwrap();
        }
        runtime.follow_home(true, Instant::now());
        assert_eq!(started(&runtime, &contexts), [true], "{choice:?}");
    }
}

#[test]
fn a_stop_ends_what_home_started_at_once_and_a_start_brings_it_back() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, contexts) = started_again(temp.path(), &["one", "two", "three"]);
    let now = Instant::now();
    runtime.follow_home(true, now);
    assert_eq!(started(&runtime, &contexts), [true, false, false]);
    runtime.set_project_autonomy_events(&contexts[0], "hub".into(), false, false, None);
    assert_eq!(
        started(&runtime, &contexts),
        [false; 3],
        "it does not wait for the turn of the others"
    );
    run_automatically(&contexts[0].project_root, false);
    runtime.follow_home(true, now + Duration::from_secs(6));
    runtime.follow_home(true, now + Duration::from_secs(12));
    assert_eq!(started(&runtime, &contexts), [false, true, true]);

    // The PM or a command turned it on, and only the status tells.
    pause_pm(&contexts[0].project_root, false);
    run_automatically(&contexts[0].project_root, true);
    let status = gwt::SchedulerState::with_prefs(
        Default::default(),
        gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(
            &contexts[0].project_root,
        ))
        .unwrap(),
    )
    .status_view();
    runtime.remember_scheduler_status(Some(&contexts[0].project_root), &status);
    runtime.follow_home(true, now + Duration::from_secs(18));
    assert_eq!(started(&runtime, &contexts), [true; 3]);
}

#[test]
fn a_start_that_could_not_be_saved_is_tried_again() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, contexts) = started_again(temp.path(), &["one"]);
    let path = gwt::project_execution_policy::observation_path(&contexts[0].project_root);
    // A page of the project was open before, and its receipt is revoked below.
    let opened = gwt::project_execution_policy::ActualViewReceipt {
        receipt_id: "the page before".into(),
        accepted_at: gwt_core::timestamp::UtcTimestamp::now(),
        admitted_policy_revision: 0,
    };
    let views = &mut runtime
        .project_state_mut(&contexts[0])
        .unwrap()
        .project_views;
    views.seed_fixture_view(opened);
    runtime.persist_actual_project_views(&contexts[0]).unwrap();
    runtime.reconcile_project_view_connections(&gwt::project_transport::ClientHub::default());
    fs::remove_file(&path).unwrap();
    fs::create_dir_all(path.join("in the way")).unwrap();
    let now = Instant::now();
    runtime.follow_home(true, now);
    assert!(!runtime
        .project_state(&contexts[0])
        .unwrap()
        .project_views
        .is_open());
    fs::remove_dir_all(&path).unwrap();
    runtime.follow_home(true, now + Duration::from_secs(6));
    assert_eq!(started(&runtime, &contexts), [true]);
    assert!(
        runtime
            .project_execution_admission(&contexts[0], &[])
            .is_ok(),
        "the earlier failure holds nothing back"
    );
}

#[test]
fn a_project_opened_later_is_not_one_that_goes_on() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, contexts) = started_again(temp.path(), &["later"]);
    runtime.forget_restored_project("later");
    runtime.home_start.waiting.clear();
    runtime.look_again_at_restored_project("later");
    runtime.follow_home(true, Instant::now());
    assert_eq!(started(&runtime, &contexts), [false]);
}
