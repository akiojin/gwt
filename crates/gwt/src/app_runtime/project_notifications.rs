//! Runtime adapters for the process-local notification policy.

use std::path::Path;
use std::sync::{atomic::AtomicBool, Arc};
use std::time::Instant;

use gwt::notices::{NoticeAction, NoticeAgent, NoticeSignal};
use gwt::project_notifications::{NotificationCategory, NotificationDelivery, NotificationIntent};
use gwt_config::{NotificationsConfig, Settings};
use gwt_core::timestamp::UtcTimestamp;

use super::{
    AppRuntime, BackendEvent, ClientHub, DispatchTarget, OutboundEvent, WindowProcessStatus,
};

pub(crate) struct PendingNativeNotification {
    pub(crate) intent: NotificationIntent,
    pub(crate) validity: Arc<AtomicBool>,
    pub(crate) consented: bool,
    pub(crate) silent: bool,
}

fn load_settings(path: &Path) -> gwt_config::Result<NotificationsConfig> {
    if !path.exists() {
        return Ok(NotificationsConfig::default());
    }
    Ok(Settings::load_from_path(path)?.notifications)
}

/// Reads the settings, or saves `update` first, and answers the page.
pub(super) fn settings_events(
    client_id: super::ClientId,
    update: Option<NotificationsConfig>,
) -> Vec<OutboundEvent> {
    vec![OutboundEvent::reply(
        client_id,
        settings_event(&gwt_core::paths::gwt_config_path(), update),
    )]
}

fn settings_event(path: &Path, update: Option<NotificationsConfig>) -> BackendEvent {
    let saved = match update {
        Some(update) => update
            .quiet_hours
            .span()
            .map_err(str::to_owned)
            .and_then(|_| {
                Settings::update_at_path(path, |settings| {
                    settings.notifications = update;
                    Ok(())
                })
                .map_err(|error| error.to_string())
            }),
        None => Ok(()),
    };
    let (settings, unreadable) = match load_settings(path) {
        Ok(settings) => (settings, None),
        Err(error) => (NotificationsConfig::default(), Some(error.to_string())),
    };
    BackendEvent::NotificationSettings {
        settings,
        error: saved.err().or(unreadable),
    }
}

/// Whether the settings let a notice out of gwt at `minute` of the local day,
/// and if so whether it stays silent. Only a notice that waits for an answer
/// makes a sound.
fn desktop_silence(
    settings: &NotificationsConfig,
    category: NotificationCategory,
    minute: Option<u32>,
) -> Option<bool> {
    let enabled = match category {
        NotificationCategory::Decision => settings.decision,
        NotificationCategory::Report => settings.report,
        NotificationCategory::Info => settings.info,
    };
    let quiet = (category != NotificationCategory::Decision || settings.quiet_hours.decisions)
        && minute.is_some_and(|minute| settings.quiet_hours.contains(minute));
    (enabled && !quiet).then_some(!(settings.sound && category == NotificationCategory::Decision))
}

/// Minute of the day in this computer's time zone. Unknown when the zone
/// cannot be read, which never hides a notice.
fn local_minute() -> Option<u32> {
    let zone = gwt::usage_collection::landed_host_timezone().filter(|zone| !zone.is_unknown())?;
    let now = jiff::Timestamp::now().to_zoned_datetime(zone);
    Some(u32::try_from(now.hour()).ok()? * 60 + u32::try_from(now.minute()).ok()?)
}

impl AppRuntime {
    pub(crate) fn retain_notification_projects(&mut self) {
        let projects: Vec<_> = self
            .project_contexts()
            .into_iter()
            .map(|context| (context.project_key, context.generation))
            .collect();
        self.notification_coordinator.retain_projects(&projects);
    }

    pub(crate) fn observe_notification_transition_at(
        &mut self,
        window_id: &str,
        status: WindowProcessStatus,
        now: Instant,
    ) {
        if !self
            .window_preset(window_id)
            .is_some_and(|preset| preset.is_agent_terminal())
        {
            return;
        }
        let Some(context) = self
            .window_lookup
            .get(window_id)
            .and_then(|address| self.project_context(&address.tab_id))
        else {
            return;
        };
        let incarnation = self
            .runtimes
            .get(window_id)
            .map(|runtime| runtime.incarnation)
            .or_else(|| {
                self.window_lifecycle_generations
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get(window_id)
                    .copied()
            })
            .unwrap_or(0);
        self.notification_coordinator
            .open_project(context.project_key.clone(), context.generation);
        self.notification_coordinator.observe_runtime(
            &context.project_key,
            context.generation,
            window_id,
            incarnation,
            status,
            now,
        );
    }

    pub(crate) fn observe_notification_toasts(&mut self, events: &[OutboundEvent]) {
        self.retain_notification_projects();
        for event in events {
            let (
                DispatchTarget::Project(key),
                BackendEvent::SchedulerToast {
                    notification_transition:
                        Some(gwt::scheduler::MonitorNotificationTransition::NeedsHuman),
                    notification_transition_id: Some(source_id),
                    issue_number: Some(_),
                    ..
                },
            ) = (&event.target, &event.event)
            else {
                continue;
            };
            if let Some(context) = self
                .project_contexts()
                .into_iter()
                .find(|context| &context.project_key == key)
            {
                self.notification_coordinator.observe_needs_human(
                    key,
                    context.generation,
                    source_id,
                );
            }
        }
    }

    pub(crate) fn collect_project_notifications(
        &mut self,
        clients: &ClientHub,
    ) -> (Vec<OutboundEvent>, Vec<PendingNativeNotification>) {
        self.retain_notification_projects();
        let mut events = self.refresh_project_aggregates();
        events.extend(self.side_list_change());
        self.observe_notices(clients.take_notice_signals());
        self.tell_ended_board_copies();
        events.extend(self.notice_change());
        let mut native = Vec::new();
        let mut settings = None;
        for intent in self.notification_coordinator.drain_intents() {
            // A close/reopen drops old pending intents and invalidates native tokens.
            let Some(state) = self.project_aggregates.get_mut(&intent.project_key) else {
                continue;
            };
            self.next_project_aggregate_revision = self
                .next_project_aggregate_revision
                .checked_add(1)
                .expect("project aggregate revision exhausted");
            state.aggregate.unread = true;
            state.aggregate.revision = self.next_project_aggregate_revision;
            events.push(OutboundEvent::project(
                intent.project_key.clone(),
                BackendEvent::ProjectAgentAggregate {
                    aggregate: state.aggregate.clone(),
                },
            ));
            // Settings only decide what leaves gwt: the bell and the history
            // above and in the page keep every notice.
            let (settings, minute) = settings.get_or_insert_with(|| {
                let path = gwt_core::paths::gwt_config_path();
                let settings = load_settings(&path).unwrap_or_else(|error| {
                    tracing::warn!(%error, "notification settings could not be read; notifying");
                    NotificationsConfig::default()
                });
                (settings, local_minute())
            });
            let Some(silent) = desktop_silence(settings, intent.notice_category, *minute) else {
                tracing::info!(
                    transition_id = %intent.transition_id,
                    "desktop notification held back by the notification settings"
                );
                continue;
            };
            let live = clients.project_browser_client_ids(&intent.project_key);
            match self.notification_coordinator.route(&intent, &live) {
                NotificationDelivery::Browser { client_id } => events.push(OutboundEvent::reply(
                    &client_id,
                    BackendEvent::ProjectNotification {
                        notification: intent,
                        silent,
                    },
                )),
                NotificationDelivery::Native {
                    validity,
                    consented,
                } => native.push(PendingNativeNotification {
                    intent,
                    validity,
                    consented,
                    silent,
                }),
                NotificationDelivery::Suppressed => {}
            }
        }
        (events, native)
    }

    /// Each open project is looked at once in this run of gwt; what was told
    /// is remembered on the disk (board-remote-discussion-sync FR-038).
    fn tell_ended_board_copies(&mut self) {
        let mut ended = Vec::new();
        for context in self.project_contexts() {
            let key = context.project_key.to_string();
            if !self.board_copies_looked_at.insert(key.clone()) {
                continue;
            }
            if let Some(message) =
                gwt::board_discussion_sync::take_ended_notice(&context.project_root)
            {
                ended.push(NoticeSignal::project_info(key, message));
            }
        }
        self.observe_notices(ended);
    }

    fn observe_notices(&mut self, signals: Vec<NoticeSignal>) {
        if signals.is_empty() {
            return;
        }
        let now = UtcTimestamp::now();
        let mut notices = std::mem::take(&mut self.notices);
        let pms: std::collections::HashMap<&str, String> = (self.tabs.iter())
            .map(|tab| {
                let name = gwt::pm_look::called(self.pm_look(), &tab.title);
                (tab.id.as_str(), name)
            })
            .collect();
        for signal in signals {
            notices.observe(signal, now, |window_id| {
                let address = self.window_lookup.get(window_id)?;
                let tab = self.tab(&address.tab_id)?;
                let window = tab
                    .workspace
                    .window(&address.raw_id)
                    .filter(|window| window.preset.is_agent_terminal())?;
                let is_pm = self.window_is_pm(&tab.project_root, window_id, window);
                let pm = is_pm.then(|| pms.get(tab.id.as_str())).flatten();
                Some(NoticeAgent {
                    name: match pm {
                        Some(name) => name,
                        None => window.purpose_title.as_deref().unwrap_or(&window.title),
                    },
                    issue_number: window.linked_issue_number,
                    is_pm,
                    session_id: window.session_id.as_deref(),
                })
            });
        }
        self.notices = notices;
    }

    /// What gwt was told until it closes, also since the last paced refresh.
    pub(crate) fn keep_last_notices(&mut self, clients: &ClientHub) {
        self.observe_notices(clients.take_notice_signals());
        self.notices.keep_now();
    }

    fn listed_project_keys(&self) -> Vec<String> {
        self.listed_tabs()
            .filter_map(|tab| self.project_key_for_tab(&tab.id))
            .map(ToString::to_string)
            .collect()
    }

    /// The change since the last one, for every page: each has a Hub
    /// connection of its own. Runs with the aggregates' paced refresh.
    fn notice_change(&mut self) -> Option<OutboundEvent> {
        let projects = self.listed_project_keys();
        let change = self.notices.change(projects)?;
        Some(OutboundEvent::hub(change.into()))
    }

    pub(super) fn notice_list_reply(&mut self, client_id: &str) -> OutboundEvent {
        let projects = self.listed_project_keys();
        let list = self.notices.whole_for_new_page(|| projects);
        OutboundEvent::reply(client_id, list.into())
    }

    /// A person read or dismissed rows; every page hears it at once.
    pub(crate) fn mark_notices(
        &mut self,
        ids: &[String],
        action: NoticeAction,
    ) -> Vec<OutboundEvent> {
        self.notices.apply(ids, action);
        self.notice_change().into_iter().collect()
    }

    /// Answers a page's question about this computer's own permission, asking
    /// the user first when they pressed the button (`ask`). The system's
    /// question stays open until it is answered, so it never holds a thread of
    /// the shared pool.
    pub(crate) fn native_notification_permission_events(
        &self,
        context: Option<&super::ProjectContext>,
        client_id: &str,
        ask: bool,
    ) {
        let proxy = self.proxy_for(context);
        let client_id = client_id.to_owned();
        let spawned = std::thread::Builder::new()
            .name("notification-permission".into())
            .spawn(move || {
                let state =
                    gwt::native_notification_permission::native_notification_permission(ask)
                        .state();
                proxy.send(super::UserEvent::Dispatch(vec![OutboundEvent::reply(
                    &client_id,
                    BackendEvent::NativeNotificationPermission { state },
                )]));
            });
        if let Err(error) = spawned {
            tracing::warn!(%error, "notification permission check could not start");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_hold_back_the_category_or_the_hour_and_sound_marks_decisions() {
        use NotificationCategory::{Decision, Info, Report};
        let mut settings = NotificationsConfig::default();
        let night = Some(23 * 60);
        assert_eq!(desktop_silence(&settings, Decision, night), Some(false));
        assert_eq!(desktop_silence(&settings, Report, night), Some(true));
        settings.report = false;
        settings.sound = false;
        assert_eq!(desktop_silence(&settings, Report, night), None);
        assert_eq!(desktop_silence(&settings, Decision, night), Some(true));
        settings.quiet_hours.enabled = true;
        assert_eq!(desktop_silence(&settings, Decision, night), Some(true));
        settings.quiet_hours.decisions = true;
        assert_eq!(desktop_silence(&settings, Decision, night), None);
        assert_eq!(desktop_silence(&settings, Info, night), None);
        assert_eq!(desktop_silence(&settings, Info, Some(8 * 60)), Some(true));
        assert_eq!(desktop_silence(&settings, Info, None), Some(true));
    }

    #[test]
    fn an_update_is_saved_and_an_impossible_time_is_refused_with_its_reason() {
        let dir = tempfile::tempdir().unwrap();
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(dir.path());
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "debug = true\n").unwrap();
        let mut wanted = NotificationsConfig {
            report: false,
            ..NotificationsConfig::default()
        };
        let BackendEvent::NotificationSettings { settings, error } =
            settings_event(&path, Some(wanted.clone()))
        else {
            panic!("settings reply");
        };
        assert_eq!((&settings, error), (&wanted, None));
        assert!(Settings::load_from_path(&path).unwrap().debug);

        wanted.quiet_hours.end = wanted.quiet_hours.start.clone();
        let BackendEvent::NotificationSettings { settings, error } =
            settings_event(&path, Some(wanted))
        else {
            panic!("settings reply");
        };
        assert!(error.is_some_and(|error| error.contains("differ")));
        assert_eq!(settings.quiet_hours, gwt_config::QuietHours::default());

        std::fs::write(&path, "[notifications\n").unwrap();
        let BackendEvent::NotificationSettings { error, .. } = settings_event(&path, None) else {
            panic!("settings reply");
        };
        assert!(error.is_some());
    }
}
