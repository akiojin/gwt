//! What a computer keeps from the time when agents were registered on it
//! (work-slots FR-017 to FR-019): it is read here and never changed.

use std::{collections::BTreeSet, io};

use serde::{Deserialize, Serialize};

use crate::agent_names::TraitSpeed;

/// How an agent was told to work. New work does not get it; the person can
/// read it and copy it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Personality {
    pub name: String,
    pub text: String,
}

/// Take over the one speed of this computer: the one the Project Manager and
/// all agents share, or the standard one where they differ. Nothing is decided
/// where nobody ever chose a speed. While a project cannot be read it fails,
/// so that it is tried again.
pub fn settle_speed() -> io::Result<()> {
    if crate::execution_environments::load()?.speed.is_some() {
        return Ok(());
    }
    let projects = crate::machine_agent_settings::projects()?
        .ok_or_else(|| io::Error::other("a project cannot be read"))?;
    let registered = crate::agent_registry::SessionMemberSnapshot::load()?;
    let mut speeds: BTreeSet<_> = registered
        .members()
        .iter()
        .map(|member| member.traits.speed)
        .collect();
    for project in projects {
        let roster = project
            .agent_roster
            .iter()
            .flat_map(|roster| &roster.members);
        speeds.extend(roster.map(|member| project.project_crew.traits(member).speed));
    }
    let Some(speed) = shared(speeds) else {
        return Ok(());
    };
    crate::execution_environments::mutate(|store| {
        store.speed.get_or_insert(speed);
        Ok(())
    })
    .map(|_| ())
}

fn shared(speeds: BTreeSet<Option<TraitSpeed>>) -> Option<TraitSpeed> {
    let chosen = |speed: Option<TraitSpeed>| speed.unwrap_or(TraitSpeed::Normal);
    let first = speeds.iter().flatten().next().copied()?;
    let same = speeds.iter().all(|speed| chosen(*speed) == first);
    Some(if same { first } else { TraitSpeed::Normal })
}

/// Decide once whether to say that agents are no longer registered: only a
/// computer that had projects before this version knew registered agents.
pub fn settle_notice() -> io::Result<()> {
    if crate::execution_environments::load()?
        .registration_notice
        .is_some()
    {
        return Ok(());
    }
    // A project that cannot be read is a project too.
    let in_use =
        crate::machine_agent_settings::projects()?.is_none_or(|projects| !projects.is_empty());
    crate::execution_environments::mutate(|store| {
        store.registration_notice.get_or_insert(in_use);
        Ok(())
    })
    .map(|_| ())
}

/// The personalities saved here, also those of one project only.
pub fn personalities() -> io::Result<Vec<Personality>> {
    let registered = crate::agent_registry::SessionMemberSnapshot::load()?;
    let mut found: Vec<Personality> = Vec::new();
    let mut add = |name: &str, text: Option<String>| {
        let text = text.filter(|text| found.iter().all(|other| &other.text != text));
        found.extend(text.map(|text| Personality {
            name: name.to_owned(),
            text,
        }));
    };
    for member in registered.members() {
        add(&member.name, member.traits.personality.clone());
    }
    for project in crate::machine_agent_settings::projects()?.unwrap_or_default() {
        for member in project
            .agent_roster
            .iter()
            .flat_map(|roster| &roster.members)
        {
            add(
                &member.name,
                project.project_crew.traits(member).personality,
            );
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use TraitSpeed::{Fast, Fastest, Normal};

    #[test]
    fn a_speed_everybody_shares_stays_and_a_mixed_one_becomes_the_standard() {
        let of = |speeds: &[Option<TraitSpeed>]| shared(speeds.iter().copied().collect());
        assert_eq!(of(&[]), None);
        assert_eq!(of(&[None]), None, "nobody ever chose one");
        assert_eq!(of(&[Some(Fast)]), Some(Fast));
        assert_eq!(of(&[Some(Fast), None]), Some(Normal));
        assert_eq!(of(&[Some(Fast), Some(Fastest)]), Some(Normal));
        assert_eq!(of(&[Some(Normal), None]), Some(Normal));
    }

    /// work-slots AC-015: a new computer is never told what it had before.
    #[test]
    fn a_new_computer_has_nothing_to_say_also_after_its_first_project() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let notice = || {
            crate::execution_environments::load()
                .unwrap()
                .registration_notice
        };
        assert_eq!(notice(), None);
        settle_notice().unwrap();
        assert_eq!(notice(), Some(false));
        let path = home
            .path()
            .join("projects/a/project-state/issue-monitor.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{}").unwrap();
        settle_notice().unwrap();
        assert_eq!(notice(), Some(false));
    }

    /// work-slots AC-009 and AC-010.
    #[test]
    fn a_computer_with_agents_takes_their_speed_over_and_keeps_what_was_saved() {
        for (second, speed) in [("fast", Fast), ("normal", Normal)] {
            let home = tempfile::tempdir().unwrap();
            let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
            let root = home.path().join("repo");
            std::fs::create_dir_all(&root).unwrap();
            let path = crate::issue_monitor_prefs_path_for_repo_path(&root);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let mut prefs = serde_json::to_value(crate::IssueMonitorPrefs::default()).unwrap();
            let member = |id: u8, name: &str, traits: serde_json::Value| {
                serde_json::json!({
                    "agent_member_id": format!("00000000-0000-4000-8000-00000000000{id}"),
                    "agent_id": "codex", "name": name, "enabled": true,
                    "created_at": "2026-10-01T00:00:00Z", "traits": traits,
                })
            };
            prefs["agent_roster"] = serde_json::json!({"schema_version": 1, "revision": 1, "members": [
                member(1, "Cedar", serde_json::json!({"speed": "fast", "personality": "Measure first."})),
                member(2, "Birch", serde_json::json!({"speed": second})),
            ]});
            let raw = serde_json::to_string_pretty(&prefs).unwrap();
            std::fs::write(&path, &raw).unwrap();
            std::fs::write(path.with_extension("committed.json"), &raw).unwrap();
            crate::agent_registry::ensure_active_for_project(&root).unwrap();

            let registry = || {
                std::fs::read(gwt_core::paths::gwt_home().join("machine-state/roster.json")).ok()
            };
            let before = registry();
            settle_notice().unwrap();
            settle_speed().unwrap();
            let store = crate::execution_environments::load().unwrap();
            assert_eq!(store.speed, Some(speed));
            assert_eq!(
                store.registration_notice,
                Some(true),
                "it had agents: say so"
            );
            assert!(!store.paid_speed_allowed, "nothing pays by itself");
            assert_eq!(
                personalities().unwrap(),
                [Personality {
                    name: "Cedar".into(),
                    text: "Measure first.".into()
                }]
            );
            assert_eq!(registry(), before);

            // It is taken over once; the person's own choice stays.
            crate::execution_environments::mutate(|store| {
                store.speed = Some(Fastest);
                Ok(())
            })
            .unwrap();
            settle_speed().unwrap();
            let store = crate::execution_environments::load().unwrap();
            assert_eq!(store.speed, Some(Fastest));
        }
    }
}
