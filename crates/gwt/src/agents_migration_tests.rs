//! Issue #8550: the Phase 1a conversion, pinned on a fixture shaped like the
//! Windows machine inventoried for #8541 on 2026-12-11.
//!
//! Names, paths and ids are replaced; the shapes and counts that decide the
//! conversion are kept: seven registered PMs, four of whose Sessions carry no
//! member id (bound only by the legacy proof and a `pm-legacy:` reservation)
//! and five of which record no account; superseded PM conversations in a
//! project that has a registered PM and in one that has none; one account
//! per tool.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use serde_json::{json, Value};

use super::*;

struct PmCase {
    key: &'static str,
    /// The Session records its member id (otherwise only the legacy proof binds it).
    member_on_session: bool,
    account: bool,
    status: gwt_agent::AgentStatus,
}

const PM_CASES: [PmCase; 7] = [
    PmCase {
        key: "a100000000000001",
        member_on_session: false,
        account: false,
        status: gwt_agent::AgentStatus::Stopped,
    },
    PmCase {
        key: "a100000000000002",
        member_on_session: true,
        account: true,
        status: gwt_agent::AgentStatus::Running,
    },
    PmCase {
        key: "a100000000000003",
        member_on_session: false,
        account: false,
        status: gwt_agent::AgentStatus::Idle,
    },
    PmCase {
        key: "a100000000000004",
        member_on_session: true,
        account: false,
        status: gwt_agent::AgentStatus::Idle,
    },
    PmCase {
        key: "a100000000000005",
        member_on_session: true,
        account: true,
        status: gwt_agent::AgentStatus::Running,
    },
    PmCase {
        key: "a100000000000006",
        member_on_session: false,
        account: false,
        status: gwt_agent::AgentStatus::Stopped,
    },
    PmCase {
        key: "a100000000000007",
        member_on_session: false,
        account: false,
        status: gwt_agent::AgentStatus::Stopped,
    },
];

/// A project with superseded PM conversations and no registered PM.
const UNREGISTERED_KEY: &str = "b200000000000009";

struct Fixture {
    _temp: tempfile::TempDir,
    home: PathBuf,
}

fn member_id(key: &str) -> String {
    format!("member-{key}")
}

fn pm_session_id(key: &str) -> String {
    format!("00000000-0000-4000-8000-{}", &key[4..])
}

fn old_pm_session_id(key: &str, n: u8) -> String {
    format!("00000000-0000-4000-9{n:03}-{}", &key[4..])
}

fn project_dir(home: &Path, key: &str) -> PathBuf {
    home.join("projects").join(key)
}

fn session(
    home: &Path,
    key: &str,
    id: &str,
    agent: gwt_agent::AgentId,
    status: gwt_agent::AgentStatus,
) -> gwt_agent::Session {
    let worktree = project_dir(home, key).join("pm/worktree");
    let mut session = gwt_agent::Session::new(&worktree, "main", agent);
    session.id = id.into();
    session.worktree_path = worktree;
    session.repo_hash = Some(key.into());
    session.status = status;
    session.agent_session_id = Some(format!("conversation-{id}"));
    session
}

fn account(id: &str) -> gwt_agent::ExecutionAccount {
    gwt_agent::ExecutionAccount {
        account_id: id.into(),
        env_key: "CLAUDE_CONFIG_DIR".into(),
        credential_home: None,
        owner_identity: None,
    }
}

fn write_json(path: &Path, value: &Value) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, serde_json::to_vec_pretty(value).unwrap()).unwrap();
}

fn environments(home: &Path, claude_accounts: &[&str]) {
    let mut accounts: Vec<Value> = claude_accounts
        .iter()
        .map(|id| json!({"id": id, "tool": "claude", "name": id}))
        .collect();
    for tool in ["codex", "grok", "gh"] {
        accounts.push(json!({"id": format!("{tool}-account"), "tool": tool, "name": tool}));
    }
    write_json(
        &home.join("machine-state/execution-environments.json"),
        &json!({"schema_version": 1, "accounts": accounts, "environments": []}),
    );
}

fn build() -> Fixture {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join(".gwt");
    let sessions = home.join("sessions");
    fs::create_dir_all(&sessions).unwrap();
    let mut members = Vec::new();
    let mut profiles = serde_json::Map::new();
    let mut pm_projects = serde_json::Map::new();
    let mut assignments = serde_json::Map::new();
    for case in &PM_CASES {
        let dir = project_dir(&home, case.key);
        fs::create_dir_all(dir.join("pm/worktree")).unwrap();
        fs::create_dir_all(dir.join("project-state")).unwrap();
        let member = member_id(case.key);
        let sid = pm_session_id(case.key);
        let mut pm = session(
            &home,
            case.key,
            &sid,
            gwt_agent::AgentId::ClaudeCode,
            case.status,
        );
        if case.member_on_session {
            pm.agent_member_id = Some(member.clone());
        }
        if case.account {
            pm.execution_account = Some(account("claude-account"));
        }
        pm.save(&sessions).unwrap();
        for n in 1..=2 {
            session(
                &home,
                case.key,
                &old_pm_session_id(case.key, n),
                gwt_agent::AgentId::ClaudeCode,
                gwt_agent::AgentStatus::Stopped,
            )
            .save(&sessions)
            .unwrap();
        }
        write_json(
            &dir.join("project-state/pm.json"),
            &json!({
                "registration": {
                    "session_id": sid,
                    "agent_id": "claude",
                    "worktree_path": dir.join("pm/worktree"),
                    "created_at": "2026-10-31T01:36:41Z",
                    "consecutive_crashes": 0,
                    "next_not_before": null
                },
                "settings": {"paused": false, "auto_start": true, "loop_interval_secs": 60}
            }),
        );
        let mut legacy = serde_json::Map::new();
        let reservation = if case.member_on_session {
            format!("reservation-{}", case.key)
        } else {
            let identity =
                crate::agent_registry::pm_session_identity_in(&dir, case.key, &pm).unwrap();
            legacy.insert(
                sid.clone(),
                json!({
                    "member_id": member,
                    "session_identity_sha256": identity,
                    "registration_identity_sha256": "0".repeat(64),
                    "imported_at": "2026-11-16T10:13:58Z"
                }),
            );
            crate::agent_registry::legacy_pm_reservation(case.key, &sid, &identity)
        };
        pm_projects.insert(
            case.key.into(),
            json!({"member_id": member, "legacy_sessions": legacy, "quarantined_assignments": {}}),
        );
        assignments.insert(
            case.key.into(),
            json!({ member.clone(): {
                "role": "pm",
                "project_key": case.key,
                "reservation_id": reservation,
                "session_id": sid,
                "issue_number": null,
                "spec_number": null,
                "delivery_id": null,
                "host_id": "",
                "host_pid": 0,
                "host_started_at": null
            }}),
        );
        members.push(json!({
            "agent_member_id": member,
            "agent_id": "claude",
            "name": format!("Member {}", &case.key[12..]),
            "pm_eligible": true,
            "created_at": "2026-10-01T00:00:00Z",
            "last_issue_number": null,
            "last_spec_number": null,
            "last_owner_project_key": null,
            "assignment": null
        }));
        profiles.insert(
            member,
            json!({"agent_id": "claude", "model": null, "reasoning": null, "version": "installed", "fast_mode": false, "codex_speed": "off"}),
        );
    }
    let unregistered = project_dir(&home, UNREGISTERED_KEY);
    fs::create_dir_all(unregistered.join("project-state")).unwrap();
    fs::create_dir_all(unregistered.join("pm/worktree")).unwrap();
    session(
        &home,
        UNREGISTERED_KEY,
        &old_pm_session_id(UNREGISTERED_KEY, 1),
        gwt_agent::AgentId::Codex,
        gwt_agent::AgentStatus::Stopped,
    )
    .save(&sessions)
    .unwrap();
    write_json(
        &home.join("machine-state/agent-registry.json"),
        &json!({
            "schema_version": 4,
            "phase": "active",
            "revision": 7591,
            "roster": {"schema_version": 3, "revision": 120, "members": members},
            "profiles": profiles,
            "sources": {},
            "project_assignments": assignments,
            "pm_projects": pm_projects
        }),
    );
    environments(&home, &["claude-account"]);
    Fixture { _temp: temp, home }
}

fn never_alive(_: &crate::agent_names::AgentMemberAssignment) -> Option<bool> {
    None
}

fn migrate(fixture: &Fixture, key: &str) -> ProjectMigration {
    let inputs = MachineInputs::load(&fixture.home).unwrap();
    migrate_project(
        &fixture.home,
        &inputs,
        key,
        "2026-12-12T00:00:00Z",
        &never_alive,
    )
    .unwrap()
}

fn agents(fixture: &Fixture, key: &str) -> ProjectAgents {
    serde_json::from_slice(
        &fs::read(project_dir(&fixture.home, key).join("project-state/agents.json")).unwrap(),
    )
    .unwrap()
}

/// Every file under the home with its bytes, new outputs excluded.
fn legacy_bytes(home: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut stack = vec![home.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if path.is_dir() {
                if name != QUARANTINE_DIR {
                    stack.push(path);
                }
            } else if ![AGENTS_FILE, MARKER_FILE, ROSTER_FILE].contains(&name.as_str()) {
                files.insert(path.clone(), fs::read(&path).unwrap());
            }
        }
    }
    files
}

#[test]
fn ac1_every_registered_pm_converts_including_legacy_members_and_missing_accounts() {
    let fixture = build();
    for case in &PM_CASES {
        assert_eq!(
            migrate(&fixture, case.key),
            ProjectMigration::Migrated { quarantined: false }
        );
        let agents = agents(&fixture, case.key);
        let pm = agents.pm.as_ref().expect("registered PM converts");
        assert_eq!(pm.member_id, member_id(case.key));
        assert_eq!(pm.session_id, pm_session_id(case.key));
        assert_eq!(pm.agent_id, "claude");
        assert_eq!(
            pm.agent_session_id.as_deref(),
            Some(format!("conversation-{}", pm_session_id(case.key)).as_str())
        );
        assert_eq!(
            agents.pm_member_id.as_deref(),
            Some(member_id(case.key).as_str())
        );
        assert!(agents.pm_review.is_none());
    }
    let inferred = PM_CASES
        .iter()
        .filter(|case| {
            agents(&fixture, case.key).session_accounts[&pm_session_id(case.key)]
                == SessionAccount::Inferred {
                    account_id: "claude-account".into(),
                }
        })
        .count();
    assert_eq!(
        inferred, 5,
        "the five PMs without an account take the only Claude account"
    );
}

#[test]
fn selecting_a_successor_preserves_the_registered_pm_before_and_after_reaping() {
    let fixture = build();
    let registry_path = fixture.home.join("machine-state/agent-registry.json");
    let mut registry: Value = serde_json::from_slice(&fs::read(&registry_path).unwrap()).unwrap();
    let successor = member_id(PM_CASES[2].key);
    // Reap both legacy and current reservations, and keep a third one intact.
    for case in &PM_CASES[..2] {
        registry["project_assignments"][case.key] = json!({});
    }
    for case in [&PM_CASES[0], &PM_CASES[1], &PM_CASES[3]] {
        let key = case.key;
        registry["pm_projects"][key]["member_id"] = json!(successor);
        write_json(&registry_path, &registry);

        assert_eq!(
            migrate(&fixture, key),
            ProjectMigration::Migrated { quarantined: false }
        );
        let project = agents(&fixture, key);
        assert_eq!(project.pm_member_id.as_ref(), Some(&successor));
        let pm = project.pm.unwrap();
        assert_eq!(pm.member_id, member_id(key));
        assert_eq!(pm.session_id, pm_session_id(key));
    }
}

#[test]
fn ac2_disagreeing_pm_records_register_no_pm_and_are_quarantined_with_a_reason() {
    let fixture = build();
    let key = PM_CASES[1].key;
    let registry_path = fixture.home.join("machine-state/agent-registry.json");
    let mut registry: Value = serde_json::from_slice(&fs::read(&registry_path).unwrap()).unwrap();
    registry["project_assignments"][key][member_id(key)]["session_id"] =
        json!(old_pm_session_id(key, 1));
    write_json(&registry_path, &registry);

    assert_eq!(
        migrate(&fixture, key),
        ProjectMigration::Migrated { quarantined: true }
    );
    let agents = agents(&fixture, key);
    assert!(agents.pm.is_none());
    let review = agents.pm_review.expect("the conflict is kept for repair");
    assert_eq!(
        review.session_id.as_deref(),
        Some(pm_session_id(key).as_str())
    );
    let quarantine = project_dir(&fixture.home, key)
        .join("project-state")
        .join(QUARANTINE_DIR)
        .join(&review.quarantine);
    let reason: Value =
        serde_json::from_slice(&fs::read(quarantine.join("reason.json")).unwrap()).unwrap();
    assert_eq!(reason["reason"], json!(review.reason));
    assert!(review.reason.contains("assignment"), "{}", review.reason);
    assert!(quarantine.join("pm.json").is_file());
    assert!(quarantine.join("registry.json").is_file());
    assert!(quarantine
        .join(format!("{}.toml", pm_session_id(key)))
        .is_file());
}

#[test]
fn ac3_superseded_pm_conversations_are_marked_and_never_restore_automatically() {
    let fixture = build();
    let key = PM_CASES[0].key;
    migrate(&fixture, key);
    let agents = agents(&fixture, key);
    let old: Vec<String> = (1..=2).map(|n| old_pm_session_id(key, n)).collect();
    assert_eq!(agents.legacy_pm_sessions, old);
    for id in &old {
        assert!(!agents.auto_restorable(id));
    }
    assert!(agents.auto_restorable(&pm_session_id(key)));

    assert_eq!(
        migrate(&fixture, UNREGISTERED_KEY),
        ProjectMigration::Migrated { quarantined: false }
    );
    let unregistered = self::agents(&fixture, UNREGISTERED_KEY);
    assert!(unregistered.pm.is_none());
    assert_eq!(
        unregistered.legacy_pm_sessions,
        vec![old_pm_session_id(UNREGISTERED_KEY, 1)]
    );
}

#[test]
fn ac4_missing_accounts_fill_only_from_a_single_account_for_the_tool() {
    let fixture = build();
    environments(&fixture.home, &["claude-account", "claude-second"]);
    let key = PM_CASES[0].key;
    migrate(&fixture, key);
    let accounts = agents(&fixture, key).session_accounts;
    assert_eq!(accounts[&pm_session_id(key)], SessionAccount::Unknown);

    let recorded = PM_CASES[1].key;
    migrate(&fixture, recorded);
    assert_eq!(
        agents(&fixture, recorded).session_accounts[&pm_session_id(recorded)],
        SessionAccount::Recorded {
            account_id: "claude-account".into()
        }
    );

    migrate(&fixture, UNREGISTERED_KEY);
    assert_eq!(
        agents(&fixture, UNREGISTERED_KEY).session_accounts
            [&old_pm_session_id(UNREGISTERED_KEY, 1)],
        SessionAccount::Inferred {
            account_id: "codex-account".into()
        }
    );
}

#[test]
fn ac5_migration_is_idempotent_and_leaves_legacy_bytes_untouched() {
    let fixture = build();
    let before = legacy_bytes(&fixture.home);
    let inputs = MachineInputs::load(&fixture.home).unwrap();
    assert!(migrate_machine(&fixture.home, &inputs).unwrap());
    let roster = fs::read(fixture.home.join("machine-state").join(ROSTER_FILE)).unwrap();
    let mut first = BTreeMap::new();
    for key in PM_CASES
        .iter()
        .map(|case| case.key)
        .chain([UNREGISTERED_KEY])
    {
        migrate(&fixture, key);
        first.insert(
            key,
            fs::read(project_dir(&fixture.home, key).join("project-state/agents.json")).unwrap(),
        );
    }

    assert!(!migrate_machine(&fixture.home, &inputs).unwrap());
    for (key, bytes) in &first {
        assert_eq!(migrate(&fixture, key), ProjectMigration::AlreadyMigrated);
        assert_eq!(
            &fs::read(project_dir(&fixture.home, key).join("project-state/agents.json")).unwrap(),
            bytes
        );
    }
    assert_eq!(
        fs::read(fixture.home.join("machine-state").join(ROSTER_FILE)).unwrap(),
        roster
    );
    assert_eq!(legacy_bytes(&fixture.home), before);
}

#[test]
fn roster_moves_members_and_profiles_unchanged() {
    let fixture = build();
    let inputs = MachineInputs::load(&fixture.home).unwrap();
    migrate_machine(&fixture.home, &inputs).unwrap();
    let registry: Value = serde_json::from_slice(
        &fs::read(fixture.home.join("machine-state/agent-registry.json")).unwrap(),
    )
    .unwrap();
    let roster: Value = serde_json::from_slice(
        &fs::read(fixture.home.join("machine-state").join(ROSTER_FILE)).unwrap(),
    )
    .unwrap();
    assert_eq!(roster["roster"], registry["roster"]);
    assert_eq!(roster["profiles"], registry["profiles"]);
    assert_eq!(roster["registry_revision"], json!(7591));
}

#[test]
fn implementation_assignments_keep_only_decidable_hosts() {
    let fixture = build();
    let key = PM_CASES[1].key;
    let registry_path = fixture.home.join("machine-state/agent-registry.json");
    let mut registry: Value = serde_json::from_slice(&fs::read(&registry_path).unwrap()).unwrap();
    for (member, pid) in [
        ("worker-ended", 11),
        ("worker-unknown", 0),
        ("worker-live", 12),
    ] {
        registry["project_assignments"][key][member] = json!({
            "role": "implementation",
            "reservation_id": format!("reservation-{member}"),
            "session_id": null,
            "issue_number": 42,
            "spec_number": null,
            "delivery_id": null,
            "host_id": "host",
            "host_pid": pid,
            "host_started_at": null
        });
    }
    write_json(&registry_path, &registry);
    let inputs = MachineInputs::load(&fixture.home).unwrap();
    let alive = |assignment: &crate::agent_names::AgentMemberAssignment| match assignment.host_pid {
        11 => Some(false),
        12 => Some(true),
        _ => None,
    };
    migrate_project(&fixture.home, &inputs, key, "2026-12-12T00:00:00Z", &alive).unwrap();
    let states: Vec<(String, AssignmentState)> = agents(&fixture, key)
        .assignments
        .into_iter()
        .map(|entry| (entry.member_id, entry.state))
        .collect();
    assert_eq!(
        states,
        vec![
            ("worker-ended".into(), AssignmentState::Ended),
            ("worker-live".into(), AssignmentState::Active),
        ]
    );
}
