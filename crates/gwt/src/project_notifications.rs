//! Project-scoped notification qualification and delivery policy.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Weak,
    },
    time::{Duration, Instant},
};

use gwt_core::repo_hash::ProjectKey;
use serde::{Deserialize, Serialize, Serializer};

use crate::{issue_monitor::MonitorNotificationTransition, WindowProcessStatus};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationPermission {
    Granted,
    Denied,
    Default,
    Unsupported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationTransition {
    Stopped,
    Interrupted,
    Error,
    NeedsHuman,
}

/// What a notice asks of the user: a decision, or to read a completion report
/// or other information. The producer decides it (Issue #8522, SPEC #3206
/// FR-022); every surface shows this value and never infers one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationCategory {
    Decision,
    Report,
    Info,
}

impl From<NotificationTransition> for NotificationCategory {
    fn from(transition: NotificationTransition) -> Self {
        match transition {
            NotificationTransition::NeedsHuman => Self::Decision,
            NotificationTransition::Stopped => Self::Report,
            NotificationTransition::Interrupted | NotificationTransition::Error => Self::Info,
        }
    }
}

impl NotificationCategory {
    /// The category of an Issues notice: a typed NeedsHuman transition waits
    /// for the user at any level, and `done` reports finished work.
    pub fn for_monitor_notice(
        level: &str,
        transition: Option<MonitorNotificationTransition>,
    ) -> Self {
        match (transition, level) {
            (Some(MonitorNotificationTransition::NeedsHuman), _) => Self::Decision,
            (None, "done") => Self::Report,
            (None, _) => Self::Info,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NotificationIntent {
    pub transition_id: String,
    #[serde(serialize_with = "serialize_project_key")]
    pub project_key: ProjectKey,
    pub window_id: Option<String>,
    /// On the wire this is `category`: pages opened before an update match it
    /// against these four values, so its name and values never change.
    #[serde(rename = "category")]
    pub transition: NotificationTransition,
    pub notice_category: NotificationCategory,
    pub title: String,
    pub body: String,
    #[serde(skip)]
    generation: u64,
}

fn serialize_project_key<S: Serializer>(
    key: &ProjectKey,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(key.as_str())
}

#[derive(Debug, Clone)]
pub enum NotificationDelivery {
    Browser {
        client_id: String,
    },
    /// The gwt application's own notification. `consented` says that a client
    /// of this project reported a browser grant in this process; a platform
    /// whose setting is on by default needs it (project-per-browser-tab FR-041).
    Native {
        validity: Arc<AtomicBool>,
        consented: bool,
    },
    Suppressed,
}

#[derive(Debug, Default)]
pub struct NotificationCoordinator {
    projects: HashMap<ProjectKey, ProjectNotifications>,
    pending: VecDeque<NotificationIntent>,
    attention_sequence: u64,
}

#[derive(Debug)]
struct ProjectNotifications {
    generation: u64,
    windows: HashMap<String, WindowHistory>,
    clients: HashMap<String, ClientAttention>,
    last_known_granted: bool,
    monitor_sources: HashSet<String>,
    routed_transitions: HashSet<String>,
    native_authorizations: Vec<Weak<AtomicBool>>,
}

impl ProjectNotifications {
    fn new(generation: u64) -> Self {
        Self {
            generation,
            windows: HashMap::new(),
            clients: HashMap::new(),
            last_known_granted: false,
            monitor_sources: HashSet::new(),
            routed_transitions: HashSet::new(),
            native_authorizations: Vec::new(),
        }
    }

    fn invalidate_native_authorizations(&mut self) {
        for validity in self
            .native_authorizations
            .drain(..)
            .filter_map(|v| v.upgrade())
        {
            validity.store(false, Ordering::Release);
        }
    }
}

#[derive(Debug)]
struct WindowHistory {
    incarnation: u64,
    status: WindowProcessStatus,
    running_since: Option<Instant>,
}

#[derive(Debug)]
struct ClientAttention {
    visible: bool,
    focused: bool,
    permission: NotificationPermission,
    sequence: u64,
}

impl NotificationIntent {
    fn new(
        project_key: ProjectKey,
        generation: u64,
        window_id: Option<String>,
        transition: NotificationTransition,
    ) -> Self {
        let (title, body) = match transition {
            NotificationTransition::Stopped => (
                "gwt — Agent stopped",
                "An agent stopped after running for at least five minutes.",
            ),
            NotificationTransition::Interrupted => (
                "gwt — Agent interrupted",
                "An agent was interrupted after running for at least five minutes.",
            ),
            NotificationTransition::Error => (
                "gwt — Agent error",
                "An agent stopped with an error after running for at least five minutes.",
            ),
            NotificationTransition::NeedsHuman => {
                ("gwt — Attention needed", "An agent needs your attention.")
            }
        };
        Self {
            transition_id: uuid::Uuid::new_v4().to_string(),
            project_key,
            window_id,
            transition,
            notice_category: transition.into(),
            title: title.to_owned(),
            body: body.to_owned(),
            generation,
        }
    }
}

impl NotificationCoordinator {
    pub fn open_project(&mut self, key: ProjectKey, generation: u64) {
        if self
            .projects
            .get(&key)
            .is_some_and(|p| p.generation == generation)
        {
            return;
        }
        self.close_project(&key);
        self.projects
            .insert(key, ProjectNotifications::new(generation));
    }

    pub fn close_project(&mut self, key: &ProjectKey) {
        if let Some(mut project) = self.projects.remove(key) {
            project.invalidate_native_authorizations();
        }
        self.pending.retain(|intent| &intent.project_key != key);
    }

    pub fn retain_projects(&mut self, projects: &[(ProjectKey, u64)]) {
        let removed: Vec<_> = self
            .projects
            .keys()
            .filter(|key| !projects.iter().any(|(retained, _)| retained == *key))
            .cloned()
            .collect();
        for key in removed {
            self.close_project(&key);
        }
        for (key, generation) in projects {
            self.open_project(key.clone(), *generation);
        }
    }

    pub fn observe_runtime(
        &mut self,
        key: &ProjectKey,
        generation: u64,
        window_id: &str,
        incarnation: u64,
        status: WindowProcessStatus,
        now: Instant,
    ) {
        let Some(project) = self
            .projects
            .get_mut(key)
            .filter(|p| p.generation == generation)
        else {
            return;
        };
        let history = project
            .windows
            .entry(window_id.to_owned())
            .or_insert(WindowHistory {
                incarnation,
                status,
                running_since: (status == WindowProcessStatus::Running).then_some(now),
            });
        if history.incarnation != incarnation {
            *history = WindowHistory {
                incarnation,
                status,
                running_since: (status == WindowProcessStatus::Running).then_some(now),
            };
            return;
        }
        let qualified = history.status == WindowProcessStatus::Running
            && history.running_since.is_some_and(|since| {
                now.saturating_duration_since(since) >= Duration::from_secs(300)
            });
        let transition = if qualified {
            match status {
                WindowProcessStatus::Stopped => Some(NotificationTransition::Stopped),
                WindowProcessStatus::Interrupted => Some(NotificationTransition::Interrupted),
                WindowProcessStatus::Error => Some(NotificationTransition::Error),
                _ => None,
            }
        } else {
            None
        };
        if status != WindowProcessStatus::Running {
            history.running_since = None;
        } else if history.status != WindowProcessStatus::Running {
            history.running_since = Some(now);
        }
        history.status = status;
        if let Some(transition) = transition {
            self.pending.push_back(NotificationIntent::new(
                key.clone(),
                generation,
                Some(window_id.to_owned()),
                transition,
            ));
        }
    }

    pub fn observe_needs_human(&mut self, key: &ProjectKey, generation: u64, source_id: &str) {
        let Some(project) = self
            .projects
            .get_mut(key)
            .filter(|p| p.generation == generation)
        else {
            return;
        };
        if !source_id.is_empty() && project.monitor_sources.insert(source_id.to_owned()) {
            self.pending.push_back(NotificationIntent::new(
                key.clone(),
                generation,
                None,
                NotificationTransition::NeedsHuman,
            ));
        }
    }

    pub fn drain_intents(&mut self) -> Vec<NotificationIntent> {
        self.pending.drain(..).collect()
    }

    pub fn report_attention(
        &mut self,
        key: &ProjectKey,
        generation: u64,
        client_id: &str,
        visible: bool,
        focused: bool,
        permission: NotificationPermission,
    ) {
        let Some(project) = self
            .projects
            .get_mut(key)
            .filter(|p| p.generation == generation)
        else {
            return;
        };
        let granted = permission == NotificationPermission::Granted;
        // Pages also report when they lose focus, which changes nothing for a
        // notification on its way. Only a user who now looks at the project,
        // or a withdrawn grant, stops it.
        if (visible && focused) || (project.last_known_granted && !granted) {
            project.invalidate_native_authorizations();
        }
        self.attention_sequence = self.attention_sequence.saturating_add(1);
        project.last_known_granted = granted;
        project.clients.insert(
            client_id.to_owned(),
            ClientAttention {
                visible,
                focused,
                permission,
                sequence: self.attention_sequence,
            },
        );
    }

    pub fn route(
        &mut self,
        intent: &NotificationIntent,
        live_client_ids: &[String],
    ) -> NotificationDelivery {
        let Some(project) = self
            .projects
            .get_mut(&intent.project_key)
            .filter(|p| p.generation == intent.generation)
        else {
            return NotificationDelivery::Suppressed;
        };
        if !project
            .routed_transitions
            .insert(intent.transition_id.clone())
        {
            return NotificationDelivery::Suppressed;
        }
        project.clients.retain(|id, _| live_client_ids.contains(id));
        if project
            .clients
            .values()
            .any(|client| client.visible && client.focused)
        {
            return NotificationDelivery::Suppressed;
        }
        if let Some((client_id, _)) = project
            .clients
            .iter()
            .filter(|(_, client)| client.permission == NotificationPermission::Granted)
            .max_by_key(|(_, client)| client.sequence)
        {
            return NotificationDelivery::Browser {
                client_id: client_id.clone(),
            };
        }
        // A page that has not reported yet may be the one in use.
        if live_client_ids
            .iter()
            .any(|id| !project.clients.contains_key(id))
        {
            return NotificationDelivery::Suppressed;
        }
        let validity = Arc::new(AtomicBool::new(true));
        project
            .native_authorizations
            .retain(|token| token.strong_count() > 0);
        project
            .native_authorizations
            .push(Arc::downgrade(&validity));
        NotificationDelivery::Native {
            validity,
            consented: project.last_known_granted,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::atomic::Ordering, time::Duration};

    use super::*;

    fn setup() -> (NotificationCoordinator, ProjectKey, Instant) {
        let key = ProjectKey::parse("0123456789abcdef").unwrap();
        let mut coordinator = NotificationCoordinator::default();
        coordinator.open_project(key.clone(), 1);
        (coordinator, key, Instant::now())
    }

    fn needs_human(
        coordinator: &mut NotificationCoordinator,
        key: &ProjectKey,
        source_id: &str,
    ) -> NotificationIntent {
        coordinator.observe_needs_human(key, 1, source_id);
        coordinator.drain_intents().pop().expect("immediate intent")
    }

    fn native_validity(delivery: NotificationDelivery) -> Arc<AtomicBool> {
        match delivery {
            NotificationDelivery::Native { validity, .. } => validity,
            other => panic!("expected native delivery, got {other:?}"),
        }
    }

    /// Issue #8522: a page opened before an update keeps matching `category`
    /// against the four transitions, so that field never changes meaning. The
    /// frontend tests feed this same fixture to the previous and current client.
    #[test]
    fn intent_wire_form_keeps_category_for_pages_opened_before_an_update() {
        let (mut coordinator, key, now) = setup();
        for (window_id, status) in [
            ("agent-stopped", WindowProcessStatus::Stopped),
            ("agent-interrupted", WindowProcessStatus::Interrupted),
            ("agent-error", WindowProcessStatus::Error),
        ] {
            coordinator.observe_runtime(&key, 1, window_id, 1, WindowProcessStatus::Running, now);
            let ended = now + Duration::from_secs(300);
            coordinator.observe_runtime(&key, 1, window_id, 1, status, ended);
        }
        coordinator.observe_needs_human(&key, 1, "issue-8522");
        let mut wire = serde_json::to_value(coordinator.drain_intents()).unwrap();
        let expected: serde_json::Value = serde_json::from_str(include_str!(
            "../web/__tests__/fixtures/project-notification-intents.json"
        ))
        .unwrap();
        // The transition id is random; every other field is the contract.
        for (intent, expected) in wire
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .zip(expected.as_array().unwrap())
        {
            intent["transition_id"] = expected["transition_id"].clone();
        }
        assert_eq!(wire, expected);
    }

    #[test]
    fn running_five_minutes_qualifies_stopped_error_and_interrupted_once() {
        let (mut coordinator, key, now) = setup();
        coordinator.observe_runtime(&key, 1, "short", 1, WindowProcessStatus::Running, now);
        coordinator.observe_runtime(
            &key,
            1,
            "short",
            1,
            WindowProcessStatus::Stopped,
            now + Duration::from_secs(299),
        );
        assert!(coordinator.drain_intents().is_empty());

        coordinator.observe_runtime(&key, 1, "stopped", 1, WindowProcessStatus::Running, now);
        coordinator.observe_runtime(
            &key,
            1,
            "stopped",
            1,
            WindowProcessStatus::Running,
            now + Duration::from_secs(200),
        );
        coordinator.observe_runtime(
            &key,
            1,
            "stopped",
            1,
            WindowProcessStatus::Stopped,
            now + Duration::from_secs(300),
        );
        coordinator.observe_runtime(
            &key,
            1,
            "stopped",
            1,
            WindowProcessStatus::Stopped,
            now + Duration::from_secs(301),
        );
        coordinator.observe_runtime(&key, 1, "error", 1, WindowProcessStatus::Running, now);
        coordinator.observe_runtime(
            &key,
            1,
            "error",
            1,
            WindowProcessStatus::Error,
            now + Duration::from_secs(300),
        );
        for (window, seconds) in [("short-interrupted", 299), ("interrupted", 300)] {
            coordinator.observe_runtime(&key, 1, window, 1, WindowProcessStatus::Running, now);
            for elapsed in [seconds, seconds + 1] {
                coordinator.observe_runtime(
                    &key,
                    1,
                    window,
                    1,
                    WindowProcessStatus::Interrupted,
                    now + Duration::from_secs(elapsed),
                );
            }
        }
        let intents = coordinator.drain_intents();
        assert_eq!(intents.len(), 3);
        assert_eq!(intents[0].transition, NotificationTransition::Stopped);
        assert_eq!(intents[0].notice_category, NotificationCategory::Report);
        assert_eq!(intents[1].transition, NotificationTransition::Error);
        assert_eq!(intents[1].notice_category, NotificationCategory::Info);
        assert_ne!(intents[0].transition_id, intents[1].transition_id);
        let wire = serde_json::to_value(&intents[2]).unwrap();
        assert_eq!(wire["category"], "interrupted");
        assert_eq!(wire["notice_category"], "info");
        assert_eq!(wire["window_id"], "interrupted");
        assert_eq!(wire["title"], "gwt — Agent interrupted");
        assert_eq!(
            wire["body"],
            "An agent was interrupted after running for at least five minutes."
        );
    }

    #[test]
    fn idle_and_waiting_restart_the_running_interval() {
        let (mut coordinator, key, now) = setup();
        for (window, interruption) in [
            ("idle", WindowProcessStatus::Idle),
            ("waiting", WindowProcessStatus::Waiting),
        ] {
            coordinator.observe_runtime(&key, 1, window, 1, WindowProcessStatus::Running, now);
            coordinator.observe_runtime(
                &key,
                1,
                window,
                1,
                interruption,
                now + Duration::from_secs(200),
            );
            coordinator.observe_runtime(
                &key,
                1,
                window,
                1,
                WindowProcessStatus::Running,
                now + Duration::from_secs(201),
            );
            coordinator.observe_runtime(
                &key,
                1,
                window,
                1,
                WindowProcessStatus::Stopped,
                now + Duration::from_secs(400),
            );
            assert!(coordinator.drain_intents().is_empty());
            coordinator.observe_runtime(
                &key,
                1,
                window,
                1,
                WindowProcessStatus::Running,
                now + Duration::from_secs(401),
            );
            coordinator.observe_runtime(
                &key,
                1,
                window,
                1,
                WindowProcessStatus::Stopped,
                now + Duration::from_secs(701),
            );
            assert_eq!(coordinator.drain_intents().len(), 1);
        }
    }

    #[test]
    fn restored_status_and_new_incarnation_cannot_borrow_running_time() {
        let (mut coordinator, key, now) = setup();
        coordinator.observe_runtime(&key, 1, "restored", 1, WindowProcessStatus::Stopped, now);
        coordinator.observe_runtime(&key, 1, "restored", 1, WindowProcessStatus::Error, now);
        coordinator.observe_runtime(&key, 1, "replaced", 1, WindowProcessStatus::Running, now);
        coordinator.observe_runtime(
            &key,
            1,
            "replaced",
            2,
            WindowProcessStatus::Stopped,
            now + Duration::from_secs(600),
        );
        assert!(coordinator.drain_intents().is_empty());
        coordinator.observe_runtime(
            &key,
            1,
            "replaced",
            2,
            WindowProcessStatus::Running,
            now + Duration::from_secs(601),
        );
        coordinator.observe_runtime(
            &key,
            1,
            "replaced",
            2,
            WindowProcessStatus::Error,
            now + Duration::from_secs(901),
        );
        assert_eq!(coordinator.drain_intents().len(), 1);
    }

    #[test]
    fn needs_human_is_immediate_deduplicated_and_uses_safe_wire_text() {
        let (mut coordinator, key, _) = setup();
        let intent = needs_human(&mut coordinator, &key, "/private/raw-terminal-source");
        coordinator.observe_needs_human(&key, 1, "/private/raw-terminal-source");
        coordinator.observe_needs_human(&key, 1, "");
        assert!(coordinator.drain_intents().is_empty());
        assert!(uuid::Uuid::parse_str(&intent.transition_id).is_ok());
        let wire = serde_json::to_value(&intent).unwrap();
        assert_eq!(wire["project_key"], key.as_str());
        assert_eq!(wire["category"], "needs_human");
        assert_eq!(wire["notice_category"], "decision");
        assert!(wire["window_id"].is_null());
        assert!(wire.get("generation").is_none());
        assert_eq!(intent.title, "gwt — Attention needed");
        assert_eq!(intent.body, "An agent needs your attention.");
        for permission in ["granted", "denied", "default", "unsupported"] {
            assert!(serde_json::from_value::<NotificationPermission>(permission.into()).is_ok());
        }
    }

    #[test]
    fn current_visible_focused_browser_suppresses_without_retry() {
        let (mut coordinator, key, _) = setup();
        coordinator.report_attention(
            &key,
            1,
            "focused",
            true,
            true,
            NotificationPermission::Granted,
        );
        coordinator.report_attention(
            &key,
            1,
            "away",
            false,
            false,
            NotificationPermission::Granted,
        );
        let intent = needs_human(&mut coordinator, &key, "source");
        assert!(matches!(
            coordinator.route(&intent, &["focused".into(), "away".into()]),
            NotificationDelivery::Suppressed
        ));
        assert!(matches!(
            coordinator.route(&intent, &[]),
            NotificationDelivery::Suppressed
        ));
    }

    #[test]
    fn all_away_selects_latest_granted_report_from_live_project_clients() {
        let (mut coordinator, key, _) = setup();
        coordinator.report_attention(
            &key,
            1,
            "first",
            false,
            true,
            NotificationPermission::Granted,
        );
        coordinator.report_attention(
            &key,
            1,
            "second",
            true,
            false,
            NotificationPermission::Granted,
        );
        coordinator.report_attention(
            &key,
            1,
            "first",
            false,
            true,
            NotificationPermission::Granted,
        );
        let intent = needs_human(&mut coordinator, &key, "source");
        assert!(
            matches!(coordinator.route(&intent, &["first".into(), "second".into()]), NotificationDelivery::Browser { client_id } if client_id == "first")
        );
    }

    #[test]
    fn disconnected_attention_is_pruned_but_its_latest_grant_is_retained() {
        let (mut coordinator, key, _) = setup();
        coordinator.report_attention(&key, 1, "gone", true, true, NotificationPermission::Granted);
        coordinator.report_attention(
            &key,
            1,
            "live",
            false,
            false,
            NotificationPermission::Granted,
        );
        let intent = needs_human(&mut coordinator, &key, "live-source");
        assert!(
            matches!(coordinator.route(&intent, &["live".into()]), NotificationDelivery::Browser { client_id } if client_id == "live")
        );
        let intent = needs_human(&mut coordinator, &key, "closed-source");
        assert!(native_validity(coordinator.route(&intent, &[])).load(Ordering::Acquire));
    }

    /// Issue #3287: an open tab that is not in use and may not notify must not
    /// swallow the notification.
    #[test]
    fn open_tabs_without_a_grant_hand_over_to_the_native_channel_once() {
        for permission in [
            NotificationPermission::Default,
            NotificationPermission::Denied,
            NotificationPermission::Unsupported,
        ] {
            let (mut coordinator, key, _) = setup();
            coordinator.report_attention(&key, 1, "away", true, false, permission);
            let intent = needs_human(&mut coordinator, &key, "source");
            let live = ["away".to_owned()];
            let NotificationDelivery::Native {
                validity,
                consented,
            } = coordinator.route(&intent, &live)
            else {
                panic!("{permission:?} must reach the native channel");
            };
            assert!(!consented);
            assert!(matches!(
                coordinator.route(&intent, &live),
                NotificationDelivery::Suppressed
            ));
            coordinator.report_attention(&key, 1, "away", false, false, permission);
            assert!(validity.load(Ordering::Acquire), "blur keeps the delivery");
            coordinator.report_attention(&key, 1, "away", true, true, permission);
            assert!(
                !validity.load(Ordering::Acquire),
                "a look at the page stops it"
            );
        }
    }

    #[test]
    fn connected_unreported_clients_prevent_native_and_latest_permission_revokes_grant() {
        let (mut coordinator, key, _) = setup();
        coordinator.report_attention(
            &key,
            1,
            "old",
            false,
            false,
            NotificationPermission::Granted,
        );
        let intent = needs_human(&mut coordinator, &key, "unreported");
        assert!(matches!(
            coordinator.route(&intent, &["unreported".into()]),
            NotificationDelivery::Suppressed
        ));
        for permission in [
            NotificationPermission::Denied,
            NotificationPermission::Default,
            NotificationPermission::Unsupported,
        ] {
            coordinator.report_attention(
                &key,
                1,
                "old",
                false,
                false,
                NotificationPermission::Granted,
            );
            coordinator.report_attention(&key, 1, "latest", false, false, permission);
            let intent = needs_human(&mut coordinator, &key, &format!("{permission:?}"));
            assert!(matches!(
                coordinator.route(&intent, &[]),
                NotificationDelivery::Native {
                    consented: false,
                    ..
                }
            ));
        }
    }

    #[test]
    fn later_attention_invalidates_native_authorization_without_second_channel() {
        let (mut coordinator, key, _) = setup();
        coordinator.report_attention(
            &key,
            1,
            "old",
            false,
            false,
            NotificationPermission::Granted,
        );
        let intent = needs_human(&mut coordinator, &key, "source");
        let NotificationDelivery::Native {
            validity,
            consented: true,
        } = coordinator.route(&intent, &[])
        else {
            panic!("a grant of this process is consent");
        };
        coordinator.report_attention(&key, 1, "new", true, true, NotificationPermission::Granted);
        assert!(!validity.load(Ordering::Acquire));
        assert!(matches!(
            coordinator.route(&intent, &["new".into()]),
            NotificationDelivery::Suppressed
        ));
    }

    #[test]
    fn project_generation_change_and_close_clear_intents_attention_and_tokens() {
        let (mut coordinator, key, now) = setup();
        coordinator.report_attention(
            &key,
            1,
            "old",
            false,
            false,
            NotificationPermission::Granted,
        );
        let intent = needs_human(&mut coordinator, &key, "source");
        let validity = native_validity(coordinator.route(&intent, &[]));
        coordinator.observe_needs_human(&key, 1, "queued");
        coordinator.observe_runtime(&key, 1, "window", 1, WindowProcessStatus::Running, now);
        coordinator.open_project(key.clone(), 2);
        assert!(!validity.load(Ordering::Acquire));
        assert!(coordinator.drain_intents().is_empty());
        assert!(matches!(
            coordinator.route(&intent, &[]),
            NotificationDelivery::Suppressed
        ));
        coordinator.report_attention(
            &key,
            1,
            "stale",
            true,
            true,
            NotificationPermission::Granted,
        );
        coordinator.observe_runtime(
            &key,
            2,
            "window",
            1,
            WindowProcessStatus::Stopped,
            now + Duration::from_secs(600),
        );
        assert!(coordinator.drain_intents().is_empty());
        coordinator.observe_needs_human(&key, 2, "source");
        let fresh = coordinator.drain_intents().pop().unwrap();
        // The new generation carries no grant over from the closed one.
        assert!(matches!(
            coordinator.route(&fresh, &[]),
            NotificationDelivery::Native {
                consented: false,
                ..
            }
        ));
        coordinator.report_attention(
            &key,
            2,
            "fresh",
            false,
            false,
            NotificationPermission::Granted,
        );
        coordinator.observe_needs_human(&key, 2, "close");
        let closing = coordinator.drain_intents().pop().unwrap();
        let validity = native_validity(coordinator.route(&closing, &[]));
        coordinator.close_project(&key);
        assert!(!validity.load(Ordering::Acquire));
        assert!(matches!(
            coordinator.route(&closing, &[]),
            NotificationDelivery::Suppressed
        ));
    }

    #[test]
    fn retain_projects_clears_removed_project_intents() {
        let (mut coordinator, key, _) = setup();
        coordinator.observe_needs_human(&key, 1, "queued");
        coordinator.retain_projects(&[(key.clone(), 1)]);
        assert_eq!(coordinator.drain_intents().len(), 1);
        coordinator.observe_needs_human(&key, 1, "queued-two");
        coordinator.retain_projects(&[]);
        assert!(coordinator.drain_intents().is_empty());
        coordinator.observe_needs_human(&key, 1, "closed");
        assert!(coordinator.drain_intents().is_empty());
    }
}
