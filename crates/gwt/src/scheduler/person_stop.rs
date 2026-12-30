//! What a person turned off on gwt's screen (pm-agent FR-175): only a person
//! turns it on again. The PM keeps its right to recover what stopped by
//! itself, and to turn things off.
use super::*;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersonStops {
    /// When a person stopped the project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// When a person turned automatic work off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automatic: Option<String>,
}

fn switched(stop: &mut Option<String>, on: Option<bool>, now: &str) {
    match on {
        Some(true) => *stop = None,
        Some(false) => {
            stop.get_or_insert_with(|| now.to_string());
        }
        None => {}
    }
}

impl PersonStops {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Why a switch-on that no person made is refused.
    pub fn refusal(
        &self,
        enabled: Option<bool>,
        autonomous_mode: Option<bool>,
    ) -> Option<&'static str> {
        if enabled == Some(true) && self.project.is_some() {
            return Some(
                "person_stopped: a person stopped this project, so only a person starts it \
                 again, with Start on the project. Nothing changed. Tell them why it should \
                 run again and let them decide",
            );
        }
        (autonomous_mode == Some(true) && self.automatic.is_some()).then_some(
            "person_stopped: a person turned automatic work off, so only a person turns it on \
             again, in the project's settings. Nothing changed. Tell them why it should run \
             again and let them decide",
        )
    }
}

/// Save, before a project opens, that a person left it stopped: nothing
/// starts until a person starts it (first-run-setup FR-048).
pub fn stop_project_for_person(project_root: &Path) -> io::Result<()> {
    let path = scheduler_prefs_path_for_repo_path(project_root);
    let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds();
    mutate_scheduler_prefs(&path, |prefs| {
        prefs.enabled = false;
        switched(&mut prefs.person_stops.project, Some(false), &now);
    })
    .map(|_| ())
}

impl SchedulerState {
    /// Record what a person just switched on the screen. Call it with the
    /// switch itself, so both are saved together.
    pub fn note_person_switch(
        &mut self,
        enabled: Option<bool>,
        autonomous_mode: Option<bool>,
        now: &str,
    ) {
        switched(&mut self.person_stops.project, enabled, now);
        switched(&mut self.person_stops.automatic, autonomous_mode, now);
        if enabled.is_some() {
            self.start_gate.person_switched();
        } else if autonomous_mode == Some(false) {
            // Also after it is turned on again.
            self.start_gate.leave_the_start_to_a_person();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_persons_stop_is_kept_until_a_person_starts_again() {
        let mut monitor = SchedulerState::new(SchedulerConfig::default());
        assert_eq!(
            monitor.prefs().person_stops.refusal(Some(true), Some(true)),
            None
        );

        monitor.note_person_switch(Some(false), None, "2026-12-26T00:00:00Z");
        monitor.note_person_switch(Some(false), None, "2026-12-26T01:00:00Z");
        let saved = serde_json::to_string(&monitor.prefs()).unwrap();
        let saved: SchedulerPrefs = serde_json::from_str(&saved).unwrap();
        assert_eq!(
            saved.person_stops.project.as_deref(),
            Some("2026-12-26T00:00:00Z")
        );
        assert!(saved.person_stops.refusal(Some(true), None).is_some());
        assert_eq!(saved.person_stops.refusal(Some(false), Some(true)), None);

        let mut restored = SchedulerState::with_prefs(SchedulerConfig::default(), saved.clone());
        assert_eq!(restored.status_view().person_stops, saved.person_stops);
        restored.note_person_switch(None, Some(false), "2026-12-26T02:00:00Z");
        restored.note_person_switch(Some(true), None, "2026-12-26T03:00:00Z");
        let stops = restored.prefs().person_stops;
        assert_eq!(stops.refusal(Some(true), None), None);
        assert!(stops.refusal(Some(true), Some(true)).is_some());
        restored.note_person_switch(None, Some(true), "2026-12-26T04:00:00Z");
        assert!(restored.prefs().person_stops.is_empty());
    }

    #[test]
    fn preferences_from_before_the_record_stop_nobody() {
        let mut saved = serde_json::to_value(SchedulerPrefs::default()).unwrap();
        assert!(saved.get("person_stops").is_none());
        saved["enabled"] = serde_json::json!(false);
        let prefs: SchedulerPrefs = serde_json::from_value(saved).unwrap();
        assert!(prefs.person_stops.is_empty());
    }
}
