//! GUI residency is an in-memory lifetime state of the existing project owner.
use gwt_core::daemon::DaemonStartIntent;
use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

const INITIAL_ATTACH_GRACE: Duration = Duration::from_secs(15);
const RECONNECT_GRACE: Duration = Duration::from_secs(15);
pub(crate) const GUI_QUIT_CLOSE_REASON: &str = "gwt-quit";
/// The GUI leaves for an update and the next one takes the seats over. An
/// owner that does not know this reason treats it as a lost connection.
pub(crate) const GUI_UPDATE_CLOSE_REASON: &str = "gwt-update";
pub(crate) const GUI_INSTANCE_HEADER: &str = "x-gwt-gui-instance";

/// Why one GUI connection ended.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum GuiDetach {
    #[default]
    Lost,
    Quit,
    Update,
}
impl GuiDetach {
    pub(crate) fn from_close_reason(reason: Option<&str>) -> Self {
        match reason {
            Some(GUI_QUIT_CLOSE_REASON) => Self::Quit,
            Some(GUI_UPDATE_CLOSE_REASON) => Self::Update,
            _ => Self::Lost,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct ResidencySnapshot {
    pub(crate) startup_intent: DaemonStartIntent,
    pub(crate) exit_started: bool,
}
impl Default for ResidencySnapshot {
    fn default() -> Self {
        Self {
            startup_intent: DaemonStartIntent::Standalone,
            exit_started: false,
        }
    }
}

#[derive(Default)]
pub(crate) struct GuiPresence {
    intent: DaemonStartIntent,
    connections: HashMap<u64, uuid::Uuid>,
    deadline: Option<Instant>,
    quitting: HashSet<uuid::Uuid>,
    quit_requested: bool,
    /// The newest leaving GUI is being updated rather than quit.
    updating: bool,
}
impl GuiPresence {
    pub(crate) fn new(intent: DaemonStartIntent, now: Instant) -> Self {
        Self {
            intent,
            connections: HashMap::new(),
            deadline: (intent == DaemonStartIntent::GuiManaged).then(|| now + INITIAL_ATTACH_GRACE),
            quitting: HashSet::new(),
            quit_requested: false,
            updating: false,
        }
    }
    pub(crate) fn intent(&self) -> DaemonStartIntent {
        self.intent
    }
    pub(crate) fn attach(&mut self, id: u64, gui_instance: uuid::Uuid) {
        self.connections.insert(id, gui_instance);
        self.deadline = None;
        self.updating = false;
    }
    pub(crate) fn detach(&mut self, id: u64, now: Instant) {
        let Some(gui_instance) = self.connections.remove(&id) else {
            return;
        };
        let group_finished = !self
            .connections
            .values()
            .any(|instance| *instance == gui_instance);
        let quit = group_finished && self.quitting.remove(&gui_instance);
        if self.connections.is_empty() && self.intent == DaemonStartIntent::GuiManaged {
            self.quit_requested = quit;
            self.deadline = Some(now + RECONNECT_GRACE);
        }
    }
    pub(crate) fn detach_for_quit(&mut self, id: u64, now: Instant) {
        if let Some(gui_instance) = self.connections.get(&id) {
            if self.intent == DaemonStartIntent::GuiManaged {
                // Retain Quit only for this GUI's outstanding background leases.
                // The final detach retires its intent even if another GUI stays.
                self.quitting.insert(*gui_instance);
            }
        }
        self.detach(id, now);
    }
    /// Leave this owner for an updated GWT, which takes its hosted seats over.
    pub(crate) fn detach_for_update(&mut self, id: u64, now: Instant) {
        self.updating = true;
        self.detach_for_quit(id, now);
    }
    /// The GUI quit without this owner hearing it.
    pub(crate) fn quit_while_away(&mut self) {
        if self.connections.is_empty() && self.intent == DaemonStartIntent::GuiManaged {
            self.updating = false;
            self.quit_requested = true;
        }
    }
    /// Whether this owner lives for a GUI and none is there.
    pub(crate) fn waits_for_gui(&self) -> bool {
        self.deadline.is_some() && self.connections.is_empty()
    }
    /// Whether the requested end is that of an update.
    pub(crate) fn update_requested(&self) -> bool {
        self.updating && self.quit_requested()
    }
    pub(crate) fn quit_requested(&self) -> bool {
        self.quit_requested
            && self.connections.is_empty()
            && self.intent == DaemonStartIntent::GuiManaged
    }
    pub(crate) fn promote(&mut self) {
        self.intent = DaemonStartIntent::Standalone;
        self.deadline = None;
        self.quitting.clear();
        self.quit_requested = false;
    }
    pub(crate) fn count(&self) -> usize {
        self.connections.len()
    }
    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.deadline
    }
    pub(crate) fn expired(&self, now: Instant) -> bool {
        self.deadline.is_some_and(|deadline| now >= deadline)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_quit_drains_only_after_the_last_managed_gui_detaches() {
        let now = Instant::now();
        let mut presence = GuiPresence::new(DaemonStartIntent::GuiManaged, now);
        presence.attach(1, uuid::Uuid::from_u128(1));
        presence.attach(2, uuid::Uuid::from_u128(2));
        presence.detach_for_quit(1, now);
        assert!(!presence.quit_requested());
        presence.detach_for_quit(2, now);
        assert!(presence.quit_requested());

        let mut background_lease = GuiPresence::new(DaemonStartIntent::GuiManaged, now);
        background_lease.attach(1, uuid::Uuid::from_u128(1));
        background_lease.attach(2, uuid::Uuid::from_u128(1));
        background_lease.detach_for_quit(1, now);
        assert!(!background_lease.quit_requested());
        background_lease.detach(2, now);
        assert!(background_lease.quit_requested());

        let mut standalone = GuiPresence::new(DaemonStartIntent::Standalone, now);
        standalone.attach(1, uuid::Uuid::from_u128(1));
        standalone.detach_for_quit(1, now);
        assert!(!standalone.quit_requested());
        let mut disconnected = GuiPresence::new(DaemonStartIntent::GuiManaged, now);
        disconnected.attach(1, uuid::Uuid::from_u128(1));
        disconnected.detach(1, now);
        assert!(!disconnected.quit_requested());
    }

    #[test]
    fn quit_cannot_override_another_gui_disconnect_or_replacement() {
        let now = Instant::now();
        let mut presence = GuiPresence::new(DaemonStartIntent::GuiManaged, now);
        presence.attach(1, uuid::Uuid::from_u128(1));
        presence.attach(2, uuid::Uuid::from_u128(2));
        presence.detach_for_quit(1, now);
        presence.detach(2, now);
        assert!(
            !presence.quit_requested(),
            "another GUI keeps ordinary grace and Continue"
        );
        assert!(!presence.expired(now));
        assert!(presence.expired(now + RECONNECT_GRACE));

        let mut replacement = GuiPresence::new(DaemonStartIntent::GuiManaged, now);
        replacement.attach(1, uuid::Uuid::from_u128(1));
        replacement.attach(2, uuid::Uuid::from_u128(2));
        replacement.detach_for_quit(1, now);
        replacement.attach(3, uuid::Uuid::from_u128(3));
        replacement.detach(2, now);
        replacement.detach(3, now);
        assert!(
            !replacement.quit_requested(),
            "replacement GUI cannot inherit another GUI's Quit"
        );
    }

    #[test]
    fn gui_presence_cancels_old_grace_and_standalone_never_expires() {
        let now = Instant::now();
        let mut presence = GuiPresence::new(DaemonStartIntent::GuiManaged, now);
        assert!(presence.expired(now + INITIAL_ATTACH_GRACE));
        presence.attach(1, uuid::Uuid::from_u128(1));
        presence.attach(2, uuid::Uuid::from_u128(2));
        presence.detach(1, now);
        assert!(presence.deadline().is_none());
        presence.detach(2, now);
        assert!(presence.expired(now + RECONNECT_GRACE));
        presence.attach(3, uuid::Uuid::from_u128(3));
        assert!(!presence.expired(now + RECONNECT_GRACE));
        presence.detach(3, now);
        presence.promote();
        assert!(!presence.expired(now + INITIAL_ATTACH_GRACE + RECONNECT_GRACE));
        assert_eq!(presence.intent(), DaemonStartIntent::Standalone);
        assert!(GuiPresence::new(DaemonStartIntent::Standalone, now)
            .deadline()
            .is_none());
    }
}
