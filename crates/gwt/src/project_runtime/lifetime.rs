//! Connection-owned GUI presence; standalone daemons retain their existing lifetime.
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};
use tokio::sync::Notify;

const INITIAL_ATTACH_GRACE: Duration = Duration::from_secs(30);
const RECONNECT_GRACE: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DaemonStartupIntent {
    #[default]
    Standalone,
    GuiProject,
}

struct LifetimeState {
    intent: DaemonStartupIntent,
    presences: HashMap<String, u64>,
    generation: u64,
    deadline: Option<Instant>,
    stopped: bool,
}

impl LifetimeState {
    fn new(intent: DaemonStartupIntent, now: Instant) -> Self {
        Self {
            intent,
            presences: HashMap::new(),
            generation: 0,
            deadline: (intent == DaemonStartupIntent::GuiProject)
                .then_some(now + INITIAL_ATTACH_GRACE),
            stopped: false,
        }
    }

    fn expire(&mut self, now: Instant) -> bool {
        if self.deadline.is_some_and(|deadline| now >= deadline) {
            self.stopped = true;
        }
        self.stopped
    }

    fn attach(&mut self, client_id: String, now: Instant) -> Option<u64> {
        if self.expire(now) {
            return None;
        }
        self.generation = self.generation.checked_add(1)?;
        self.presences.insert(client_id, self.generation);
        self.deadline = None;
        Some(self.generation)
    }

    fn detach(&mut self, client_id: &str, generation: u64, now: Instant) {
        if self.presences.get(client_id) != Some(&generation) {
            return;
        }
        self.presences.remove(client_id);
        if self.presences.is_empty() && self.intent == DaemonStartupIntent::GuiProject {
            self.deadline = Some(now + RECONNECT_GRACE);
        }
    }
}

pub struct ProjectLifetime {
    state: Mutex<LifetimeState>,
    changed: Notify,
}

impl ProjectLifetime {
    pub fn new(intent: DaemonStartupIntent) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(LifetimeState::new(intent, Instant::now())),
            changed: Notify::new(),
        })
    }

    /// Call only after authenticating a Rust GUI's project connection.
    /// A reconnect supersedes the old connection without allowing its late
    /// disconnect to release the replacement's presence.
    pub fn attach(self: &Arc<Self>, client_id: String) -> Option<PresenceGuard> {
        let generation = self
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .attach(client_id.clone(), Instant::now())?;
        self.changed.notify_waiters();
        Some(PresenceGuard {
            lifetime: Arc::clone(self),
            client_id,
            generation,
        })
    }

    /// Resolves only when this GUI-started daemon has no remaining presence
    /// after the attach/reconnect grace. Standalone daemons never expire here.
    pub async fn wait_for_shutdown(&self) {
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let deadline = {
                let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                if state.expire(Instant::now()) {
                    return;
                }
                state.deadline
            };
            match deadline {
                Some(deadline) => tokio::select! {
                    _ = &mut changed => {},
                    _ = tokio::time::sleep_until(deadline.into()) => {},
                },
                None => changed.await,
            }
        }
    }
}

pub struct PresenceGuard {
    lifetime: Arc<ProjectLifetime>,
    client_id: String,
    generation: u64,
}

impl Drop for PresenceGuard {
    fn drop(&mut self) {
        self.lifetime
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .detach(&self.client_id, self.generation, Instant::now());
        self.lifetime.changed.notify_waiters();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standalone_has_no_presence_deadline_but_gui_initial_attach_is_bounded() {
        let now = std::time::Instant::now();
        let mut standalone = LifetimeState::new(DaemonStartupIntent::Standalone, now);
        assert!(!standalone.expire(now + INITIAL_ATTACH_GRACE));
        let mut gui = LifetimeState::new(DaemonStartupIntent::GuiProject, now);
        assert!(!gui.expire(now));
        assert!(gui.expire(now + INITIAL_ATTACH_GRACE));
        assert!(gui
            .attach("late".into(), now + INITIAL_ATTACH_GRACE)
            .is_none());
    }

    #[test]
    fn current_presence_and_replacement_generation_survive_old_disconnect() {
        let now = std::time::Instant::now();
        let mut state = LifetimeState::new(DaemonStartupIntent::GuiProject, now);
        let old = state.attach("gui-a".into(), now).unwrap();
        let replacement = state.attach("gui-a".into(), now).unwrap();
        let other = state.attach("gui-b".into(), now).unwrap();
        state.detach("gui-a", old, now);
        state.detach("gui-b", other, now);
        assert!(!state.expire(now + INITIAL_ATTACH_GRACE));
        state.detach("gui-a", replacement, now + INITIAL_ATTACH_GRACE);
        assert!(!state.expire(now + INITIAL_ATTACH_GRACE));
        assert!(state.expire(now + INITIAL_ATTACH_GRACE + RECONNECT_GRACE));
    }

    #[test]
    fn reconnect_during_grace_cancels_shutdown_and_guard_drop_releases_presence() {
        let now = std::time::Instant::now();
        let lifetime = ProjectLifetime::new(DaemonStartupIntent::GuiProject);
        let first = lifetime.attach("gui".into()).unwrap();
        drop(first);
        let reconnect = lifetime.attach("gui".into()).unwrap();
        assert!(!lifetime
            .state
            .lock()
            .unwrap()
            .expire(now + INITIAL_ATTACH_GRACE));
        drop(reconnect);
        let mut state = lifetime.state.lock().unwrap();
        let deadline = state.deadline.unwrap();
        assert!(state.expire(deadline));
    }
}
