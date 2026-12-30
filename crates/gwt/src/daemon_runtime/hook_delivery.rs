//! Coalesce undelivered runtime state across short-lived hook processes.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use fs2::FileExt;
use serde::{Deserialize, Serialize};

use super::{
    RuntimeHookEvent, RuntimeHookEventKind, PM_STATUS_CHANGED_SOURCE_EVENT,
    TURN_REFUSED_SOURCE_EVENT,
};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookLiveDeliveryHealth {
    pub consecutive_failures: u64,
    pub last_failure_at: Option<String>,
    pub last_error: Option<String>,
    pub last_success_at: Option<String>,
    pub pending_runtime_state: bool,
}

/// A hook holds the record while it sends, for half a second at most.
#[cfg_attr(not(unix), allow(dead_code))]
const MOVE_WAITS_FOR_A_HOOK: std::time::Duration = std::time::Duration::from_secs(2);

#[derive(Debug, Default, Serialize, Deserialize)]
struct DeliveryState {
    health: HookLiveDeliveryHealth,
    pending: Option<RuntimeHookEvent>,
    /// That an error ended the turn, while no hook of a later one ran. It is
    /// newer than `pending`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    refused: Option<RuntimeHookEvent>,
}

fn delivery_path(runtime_path: &Path) -> Option<PathBuf> {
    let sessions_dir = gwt_agent::sessions_dir_from_runtime_path(runtime_path)?;
    let host = runtime_path.parent()?.file_name()?;
    Some(
        sessions_dir
            .join("hook-live")
            .join(host)
            .join(runtime_path.file_name()?),
    )
}

pub fn hook_live_delivery_health(runtime_path: &Path) -> Option<HookLiveDeliveryHealth> {
    let bytes = std::fs::read(delivery_path(runtime_path)?).ok()?;
    serde_json::from_slice::<DeliveryState>(&bytes)
        .ok()
        .map(|state| state.health)
}

pub(super) fn deliver(
    runtime_path: &Path,
    event: &RuntimeHookEvent,
    mut send: impl FnMut(&RuntimeHookEvent) -> Result<(), String>,
) -> Result<(), String> {
    let mut send = |notice: &RuntimeHookEvent| {
        // Journal preparation uses the aggregate hook deadline. Start the
        // missing-GUI transport cap only after pending state is published;
        // entering a nested deadline still preserves any shorter aggregate.
        // Scope it to this runtime-state invocation, not a later Forward replay.
        let _live_deadline = (event.kind == RuntimeHookEventKind::RuntimeState
            && event.source_event.as_deref() == Some("UserPromptSubmit"))
        .then(|| {
            gwt_core::operation_deadline::ScopedOperationDeadline::enter(
                gwt_core::operation_deadline::now()
                    + super::USER_PROMPT_SUBMIT_HOOK_LIVE_BUDGET.resolve(),
            )
        });
        send(notice)
    };
    // An inherited environment must never journal a different Session's hook.
    if event.gwt_session_id.as_deref() != runtime_path.file_stem().and_then(|id| id.to_str()) {
        return send(event);
    }
    let Some(path) = delivery_path(runtime_path) else {
        return send(event);
    };
    deliver_journaled(&path, event, &mut send)
        .map_err(|error| format!("hook live delivery journal: {error}"))?
}

fn deliver_journaled(
    path: &Path,
    event: &RuntimeHookEvent,
    send: &mut impl FnMut(&RuntimeHookEvent) -> Result<(), String>,
) -> io::Result<Result<(), String>> {
    let lock = super::profile_hook_live_phase(event, "hook-live/journal-prepare", || {
        fs::create_dir_all(path.parent().expect("delivery path has a parent"))?;
        fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path.with_extension("lock"))
    })?;
    // Serialize this Session only, including its bounded POST, so an older
    // attempt cannot clear or replay state after a newer hook has delivered it.
    super::profile_hook_live_phase(event, "hook-live/journal-lock", || {
        gwt_core::operation_deadline::lock_exclusive(&lock)
    })?;
    let mut state: DeliveryState =
        super::profile_hook_live_phase(event, "hook-live/journal-read", || match fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(DeliveryState::default()),
            Err(error) => Err(error),
        })?;
    let refused = event.source_event.as_deref() == Some(TURN_REFUSED_SOURCE_EVENT);
    let kept = refused || event.kind == RuntimeHookEventKind::RuntimeState;
    // After any other hook the agent goes on, also when the state it told of
    // was not sent. A command that ran on beside it says nothing about it.
    if refused {
        state.refused = Some(event.clone());
    } else if event.source_event.as_deref() != Some(PM_STATUS_CHANGED_SOURCE_EVENT) {
        state.refused = None;
    }
    if kept {
        if !refused {
            state.pending = Some(event.clone());
        }
        state.health.pending_runtime_state = true;
        // Publish before attempting the POST; process exit cannot discard it.
        super::profile_hook_live_phase(event, "hook-live/journal-pending-save", || {
            state.save(path)
        })?;
    }
    let mut result = Ok(());
    for untold in [&mut state.pending, &mut state.refused] {
        let Some(news) = untold.as_ref() else {
            continue;
        };
        result = send(news);
        state.health.observe(&result);
        if result.is_err() {
            break;
        }
        *untold = None;
    }
    if result.is_ok() && !kept {
        result = send(event);
        state.health.observe(&result);
    }
    state.health.pending_runtime_state = state.pending.is_some() || state.refused.is_some();
    super::profile_hook_live_phase(event, "hook-live/journal-health-save", || state.save(path))?;
    Ok(result)
}

/// Hand the owner what the hooks of this Session could not tell it: its newest
/// state, and after that the error that ended the turn since. A hook gives up
/// long before a busy owner is free again, and the last one of a turn has none
/// after it that would send the state once more. While a hook is sending there
/// is nothing to hand over, and none can send a newer one before `tell` is done
/// with this one.
pub(crate) fn tell_untold_state(
    runtime_path: &Path,
    tell: impl FnOnce(Vec<RuntimeHookEvent>),
) -> io::Result<()> {
    let Some(path) = delivery_path(runtime_path).filter(|path| path.exists()) else {
        return Ok(());
    };
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path.with_extension("lock"))?;
    match FileExt::try_lock_exclusive(&lock) {
        Ok(()) => {}
        Err(error) if gwt_core::operation_deadline::is_lock_contended(&error) => return Ok(()),
        Err(error) => return Err(error),
    }
    let mut state: DeliveryState =
        serde_json::from_slice(&fs::read(&path)?).map_err(io::Error::other)?;
    let session = runtime_path.file_stem().and_then(|id| id.to_str());
    let news: Vec<_> = [state.pending.take(), state.refused.take()]
        .into_iter()
        .flatten()
        .filter(|event| event.gwt_session_id.as_deref() == session)
        .collect();
    if news.is_empty() {
        return Ok(());
    }
    state.health.observe(&Ok(()));
    state.health.pending_runtime_state = false;
    state.save(&path)?;
    tell(news);
    Ok(())
}

/// Take what nobody heard along when another owner takes the agent over: it
/// looks only at the record under its own process. What a hook has kept there
/// since is newer and stays. `from` and `to` are the runtime paths of one
/// Session. Nothing is left at the old place, so nothing is told twice.
#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) fn move_untold_state(from: &Path, to: &Path) -> io::Result<()> {
    let (Some(old), Some(new)) = (delivery_path(from), delivery_path(to)) else {
        return Ok(());
    };
    if old == new || !old.exists() {
        return Ok(());
    }
    fs::create_dir_all(new.parent().expect("delivery path has a parent"))?;
    let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
        gwt_core::operation_deadline::now() + MOVE_WAITS_FOR_A_HOOK,
    );
    let mut locks = Vec::new();
    for path in [&new, &old] {
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path.with_extension("lock"))?;
        gwt_core::operation_deadline::lock_exclusive(&lock)?;
        locks.push(lock);
    }
    let left: DeliveryState = serde_json::from_slice(&fs::read(&old)?).map_err(io::Error::other)?;
    let mut state: DeliveryState = match fs::read(&new) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => DeliveryState::default(),
        Err(error) => return Err(error),
    };
    if state.pending.is_none() && state.refused.is_none() {
        state.pending = left.pending;
        state.refused = left.refused;
        state.health.pending_runtime_state = state.pending.is_some() || state.refused.is_some();
        state.save(&new)?;
    }
    fs::remove_file(&old)
}

impl HookLiveDeliveryHealth {
    fn observe(&mut self, result: &Result<(), String>) {
        let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_millis();
        match result {
            Ok(()) => {
                self.consecutive_failures = 0;
                self.last_success_at = Some(now);
            }
            Err(error) => {
                self.consecutive_failures = self.consecutive_failures.saturating_add(1);
                self.last_failure_at = Some(now);
                self.last_error = Some(gwt_core::error_ledger::sanitize_error_message(error));
            }
        }
    }
}

impl DeliveryState {
    fn save(&self, path: &Path) -> io::Result<()> {
        let bytes = serde_json::to_vec(self).map_err(io::Error::other)?;
        gwt_github::cache::write_atomic_with_durability(
            path,
            &bytes,
            gwt_github::cache::Durability::RenameOnly,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon_runtime::RuntimeHookEventKind;
    use gwt_core::operation_deadline::{self, ScopedOperationClock, ScopedOperationDeadline};
    use std::time::{Duration, Instant};

    fn event(kind: RuntimeHookEventKind, status: Option<&str>) -> RuntimeHookEvent {
        RuntimeHookEvent {
            kind,
            source_event: Some("PreToolUse".into()),
            gwt_session_id: Some("session-test".into()),
            continuation_readiness_nonce: None,
            native_prompt_id: None,
            turn_failure: None,
            agent_session_id: Some("provider-session".into()),
            project_root: Some("/project".into()),
            branch: Some("work/test".into()),
            status: status.map(str::to_string),
            tool_name: None,
            message: None,
            occurred_at: "2026-10-15T00:00:00Z".into(),
        }
    }

    #[test]
    fn user_prompt_submit_transport_budget_begins_after_pending_publication() {
        let home = tempfile::tempdir().unwrap();
        let runtime_path = home.path().join("runtime/123/session-test.json");
        let journal = delivery_path(&runtime_path).unwrap();
        let mut runtime = event(RuntimeHookEventKind::RuntimeState, Some("Running"));
        runtime.source_event = Some("UserPromptSubmit".into());
        let now = Instant::now();
        let _clock = ScopedOperationClock::set(now);
        let aggregate = now + Duration::from_secs(1);
        let _aggregate = ScopedOperationDeadline::enter(aggregate);
        let budget = &super::super::USER_PROMPT_SUBMIT_HOOK_LIVE_BUDGET;
        let live_budget = budget.default_value();
        let _live = gwt_core::deadline_budget::ScopedDeadlineBudget::pin(budget, live_budget);

        deliver(&runtime_path, &runtime, |sent| {
            let saved: DeliveryState =
                serde_json::from_slice(&fs::read(&journal).unwrap()).unwrap();
            assert_eq!(saved.pending.as_ref(), Some(sent));
            assert_eq!(operation_deadline::current(), Some(now + live_budget));
            Ok(())
        })
        .unwrap();
        assert_eq!(operation_deadline::current(), Some(aggregate));

        // A shorter aggregate remainder is never replenished by the live cap.
        let aggregate = now + live_budget / 2;
        let _shorter_aggregate = ScopedOperationDeadline::enter(aggregate);
        deliver(&runtime_path, &runtime, |_| {
            assert_eq!(operation_deadline::current(), Some(aggregate));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn expired_aggregate_refuses_journal_delivery_without_losing_pending_state() {
        let home = tempfile::tempdir().unwrap();
        let runtime_path = home.path().join("runtime/123/session-test.json");
        let runtime = event(RuntimeHookEventKind::RuntimeState, Some("Running"));
        assert!(deliver(&runtime_path, &runtime, |_| Err("offline".into())).is_err());
        let journal = delivery_path(&runtime_path).unwrap();
        let before = fs::read(&journal).unwrap();
        let deadline = Instant::now();
        let _clock = ScopedOperationClock::set(deadline);
        let _aggregate = ScopedOperationDeadline::enter(deadline);
        let mut attempts = 0;
        let result = deliver(
            &runtime_path,
            &event(RuntimeHookEventKind::Forward, None),
            |_| {
                attempts += 1;
                Ok(())
            },
        );
        assert!(result.unwrap_err().contains("deadline expired"));
        assert_eq!(attempts, 0);
        assert_eq!(fs::read(journal).unwrap(), before);
    }

    #[test]
    fn issue_4905_later_forward_recovers_failed_runtime_state_and_health() {
        let _env = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let profile = home.path().join("hook-profile.jsonl");
        let _profile =
            gwt_core::test_support::ScopedEnvOverride::set("GWT_HOOK_PROFILE_PATH", &profile);
        let path = home.path().join("runtime/123/session-test.json");
        let runtime = event(RuntimeHookEventKind::RuntimeState, Some("Running"));
        for _ in 0..2 {
            assert!(deliver(&path, &runtime, |_| Err("scripted timeout".into())).is_err());
        }
        let health = hook_live_delivery_health(&path).expect("failure survives hook process exit");
        assert_eq!(health.consecutive_failures, 2);
        assert!(health.pending_runtime_state);
        assert_eq!(health.last_error.as_deref(), Some("scripted timeout"));
        assert!(health.last_failure_at.is_some());

        let mut sent = Vec::new();
        let forward = event(RuntimeHookEventKind::Forward, None);
        deliver(&path, &forward, |event| {
            sent.push(event.clone());
            Ok(())
        })
        .unwrap();
        assert_eq!(sent, vec![runtime, forward]);
        let health = hook_live_delivery_health(&path).unwrap();
        assert_eq!(health.consecutive_failures, 0);
        assert!(!health.pending_runtime_state);
        assert!(health.last_success_at.is_some());
        assert!(
            profile.exists(),
            "journal stages must be observable without a live Host"
        );
        let records: Vec<serde_json::Value> = fs::read_to_string(profile)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        for stage in ["prepare", "lock", "read", "pending-save", "health-save"] {
            let name = format!("hook-live/journal-{stage}");
            assert!(
                records.iter().any(|record| record["handler"] == name),
                "missing {name}"
            );
        }
    }

    #[test]
    fn the_owner_is_handed_the_newest_untold_state_once() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("runtime/123/session-test.json");
        let handed = || {
            let mut handed = Vec::new();
            tell_untold_state(&path, |news| handed.extend(news)).unwrap();
            handed
        };
        assert!(handed().is_empty(), "no hook has sent anything yet");

        let running = event(RuntimeHookEventKind::RuntimeState, Some("Running"));
        deliver(&path, &running, |_| Ok(())).unwrap();
        assert!(handed().is_empty(), "the owner heard it");

        let mut stop = event(RuntimeHookEventKind::RuntimeState, Some("Idle"));
        stop.source_event = Some("Stop".into());
        assert!(deliver(&path, &stop, |_| {
            assert!(handed().is_empty(), "the hook is still at it");
            Err("scripted timeout".into())
        })
        .is_err());
        assert_eq!(handed(), vec![stop]);
        assert!(handed().is_empty());
        let health = hook_live_delivery_health(&path).unwrap();
        assert!(!health.pending_runtime_state);
        assert_eq!(health.consecutive_failures, 0);
    }

    #[test]
    fn an_untold_refusal_is_kept_until_it_is_told_or_the_agent_goes_on() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("runtime/123/session-test.json");
        let offline = |event: &RuntimeHookEvent| {
            assert!(deliver(&path, event, |_| Err("scripted timeout".into())).is_err());
        };
        let working = event(RuntimeHookEventKind::RuntimeState, Some("Running"));
        let mut refused = event(RuntimeHookEventKind::Forward, None);
        refused.source_event = Some(TURN_REFUSED_SOURCE_EVENT.into());

        // The owner that looks is told once, after the state before it.
        offline(&working);
        offline(&refused);
        assert!(
            hook_live_delivery_health(&path)
                .unwrap()
                .pending_runtime_state
        );
        let mut handed = Vec::new();
        for _ in 0..2 {
            tell_untold_state(&path, |news| handed.extend(news)).unwrap();
        }
        assert_eq!(handed, [working.clone(), refused.clone()]);

        // A refusal that was heard is not told again.
        deliver(&path, &refused, |_| Ok(())).unwrap();
        tell_untold_state(&path, |_| panic!("it was heard")).unwrap();

        // A command that ran on beside the agent is no sign that it goes on.
        offline(&refused);
        let mut beside = event(RuntimeHookEventKind::CoordinationEvent, None);
        beside.source_event = Some(PM_STATUS_CHANGED_SOURCE_EVENT.into());
        offline(&beside);
        handed.clear();
        tell_untold_state(&path, |news| handed.extend(news)).unwrap();
        assert_eq!(handed, std::slice::from_ref(&refused));

        // An agent that works again was not refused, as far as anyone knows.
        for next in [&working, &event(RuntimeHookEventKind::Forward, None)] {
            offline(&refused);
            let mut sent = Vec::new();
            deliver(&path, next, |event| {
                sent.push(event.clone());
                Ok(())
            })
            .unwrap();
            assert_eq!(sent, std::slice::from_ref(next));
            tell_untold_state(&path, |_| panic!("the agent went on")).unwrap();
        }
    }

    #[test]
    fn another_owner_takes_along_what_nobody_heard() {
        let home = tempfile::tempdir().unwrap();
        let [old, new] = [123, 456].map(|owner| {
            home.path()
                .join(format!("runtime/{owner}/session-test.json"))
        });
        let handed = |path: &Path| {
            let mut handed = Vec::new();
            tell_untold_state(path, |news| handed.extend(news)).unwrap();
            handed
        };
        move_untold_state(&old, &new).unwrap();
        assert!(!delivery_path(&new).unwrap().exists(), "no hook ever ran");

        let mut stop = event(RuntimeHookEventKind::RuntimeState, Some("Idle"));
        stop.source_event = Some("Stop".into());
        let lost = |path: &Path, event: &RuntimeHookEvent| {
            assert!(deliver(path, event, |_| Err("nobody is there".into())).is_err());
        };
        lost(&old, &stop);
        move_untold_state(&old, &new).unwrap();
        assert!(handed(&old).is_empty(), "it is told once");
        assert_eq!(handed(&new), vec![stop.clone()]);
        assert!(handed(&new).is_empty());

        // A hook that already found the new place has the newer word.
        lost(&old, &stop);
        let running = event(RuntimeHookEventKind::RuntimeState, Some("Running"));
        lost(&new, &running);
        move_untold_state(&old, &new).unwrap();
        assert!(handed(&old).is_empty());
        assert_eq!(handed(&new), vec![running]);

        // The same owner goes on.
        lost(&new, &stop);
        move_untold_state(&new, &new).unwrap();
        assert_eq!(handed(&new), vec![stop]);
    }

    #[test]
    fn another_sessions_untold_state_stays_where_it_is() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("runtime/123/session-test.json");
        let stop = event(RuntimeHookEventKind::RuntimeState, Some("Idle"));
        assert!(deliver(&path, &stop, |_| Err("scripted timeout".into())).is_err());
        let journal = delivery_path(&path).unwrap();
        let other = delivery_path(&home.path().join("runtime/123/other.json")).unwrap();
        fs::copy(&journal, &other).unwrap();
        let before = fs::read(&other).unwrap();
        tell_untold_state(&home.path().join("runtime/123/other.json"), |_| {
            panic!("this Session did not say it")
        })
        .unwrap();
        assert_eq!(fs::read(&other).unwrap(), before);
    }

    #[test]
    fn issue_4905_new_runtime_state_supersedes_pending_without_replaying_stale_state() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("runtime/123/session-test.json");
        let old = event(RuntimeHookEventKind::RuntimeState, Some("Running"));
        assert!(deliver(&path, &old, |_| Err("scripted timeout".into())).is_err());
        let mut latest = event(RuntimeHookEventKind::RuntimeState, Some("Idle"));
        latest.source_event = Some("Stop".into());
        let mut sent = Vec::new();
        deliver(&path, &latest, |event| {
            sent.push(event.clone());
            Ok(())
        })
        .unwrap();
        assert_eq!(sent, vec![latest]);
        assert!(
            !hook_live_delivery_health(&path)
                .unwrap()
                .pending_runtime_state
        );
    }
}
