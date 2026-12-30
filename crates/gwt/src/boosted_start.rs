//! New work that starts with the strength of a boost (the boost
//! specification, FR-004 and FR-008).
//!
//! Nothing is saved with an Issue. The strongest level and the deepest
//! thinking are laid over what it has while its start is chosen, and only
//! together with the account that the person said yes to. A start that does
//! not fit a boost is an ordinary one.

use std::path::Path;

use gwt_agent::{AgentId, LaunchBoost, LaunchConfig};
use gwt_core::{
    boost::{boost_record_path, Boost, BoostRecord, BoostStanding},
    project_execution_policy::project_key,
    timestamp::UtcTimestamp,
    usage::ProviderUsage,
};

use crate::{
    account_switch::PoolAccountLaunch,
    agent_names::{Proficiency, TraitReasoningLevel},
    boost_account::{keeps_to_the_plan, may_boost},
    execution_environments::{load_for_work, load_for_work_of_project, Store},
    project_runtime::installation::SCHEDULER_SPAWN_ADMISSION_STALE,
    scheduler::Raised,
    IssueWorkSettings, SchedulerPrefs,
};

/// The boost that one start belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoostedStart {
    boost: LaunchBoost,
    tool: &'static str,
}

impl BoostedStart {
    /// Raise `work` when this start is its.
    pub(crate) fn raise(&self, issue_number: u64, work: &mut IssueWorkSettings) {
        if issue_number != self.boost.issue_number {
            return;
        }
        work.boosted = Some(Raised {
            tool: self.tool.into(),
            from: (work.level, work.reasoning),
        });
        work.level = Proficiency::Level3;
        work.reasoning = TraitReasoningLevel::Max;
    }

    pub(crate) fn launch(&self) -> &LaunchBoost {
        &self.boost
    }
}

impl SchedulerPrefs {
    /// Let the new work on `issue_number` start boosted, where a boost of the
    /// project at `project_root` runs for it now.
    ///
    /// Only what starts work on its own asks this. A review, work that a person
    /// starts with a tool of their choice, and what a screen shows do not.
    pub fn take_up_boost(&mut self, project_root: &Path, issue_number: u64) {
        let record = BoostRecord::read(&boost_record_path());
        self.boosted = record.running().and_then(|boost| {
            let store = load_for_work().ok()?;
            let rows = crate::usage_reading::accounts();
            self.boosted_start(
                boost,
                &store,
                project_root,
                issue_number,
                &rows,
                UtcTimestamp::now(),
            )
        });
    }

    fn boosted_start(
        &self,
        boost: &Boost,
        store: &Store,
        project_root: &Path,
        issue_number: u64,
        rows: &[ProviderUsage],
        now: UtcTimestamp,
    ) -> Option<BoostedStart> {
        let tool = boost.provider.agent_command();
        let goes = boost.is_for(&project_key(project_root), issue_number)
            && runs_now(boost, &store.used_by(self), rows, now)
            && self.may_start_strongest(store, tool, now)
            // A conversation that is there goes on. It is not new work.
            && self.saved_switch_resume(issue_number).is_none()
            && crate::work_results::last_tool(project_root, issue_number)
                .is_none_or(|last| last == tool);
        goes.then(|| BoostedStart {
            boost: LaunchBoost {
                id: boost.id.clone(),
                account: boost.account.clone(),
                issue_number,
            },
            tool,
        })
    }
}

fn runs_now(boost: &Boost, store: &Store, rows: &[ProviderUsage], now: UtcTimestamp) -> bool {
    may_boost(store, &boost.account, rows, now).is_ok_and(|reading| {
        matches!(
            boost.standing(now, Some(&reading)),
            BoostStanding::Active { .. }
        )
    })
}

/// The last look at a start, with everything known that leads its tool
/// somewhere. What only shows here would show again at the next try, so the
/// Issue is left out of the boost, and then starts as usual.
pub(crate) fn last_check(
    boost: &LaunchBoost,
    config: &LaunchConfig,
    project_root: Option<&Path>,
    folder: &Path,
    launch: Option<&PoolAccountLaunch>,
) -> Result<(), String> {
    last_check_at(
        &boost_record_path(),
        boost,
        config,
        folder,
        launch,
        |running| {
            let store = project_root.and_then(|root| load_for_work_of_project(root).ok());
            let rows = crate::usage_reading::accounts();
            store.is_some_and(|store| runs_now(running, &store, &rows, UtcTimestamp::now()))
        },
    )
}

fn last_check_at(
    path: &Path,
    boost: &LaunchBoost,
    config: &LaunchConfig,
    folder: &Path,
    launch: Option<&PoolAccountLaunch>,
    runs: impl FnOnce(&Boost) -> bool,
) -> Result<(), String> {
    let stale = || Err(SCHEDULER_SPAWN_ADMISSION_STALE.to_string());
    let on_its_account = launch.is_some_and(|launch| {
        launch.account.account_id == boost.account
            && launch.key.is_none()
            && !launch.account.is_model_server()
    });
    let claude = config.agent_id == AgentId::ClaudeCode;
    if !on_its_account || !keeps_to_the_plan(claude, &config.env_vars, folder) {
        tracing::info!(
            issue_number = boost.issue_number,
            "this work does not fit a boost and starts as usual"
        );
        BoostRecord::leave_out(path, &boost.id, boost.issue_number)
            .map_err(|error| format!("The boost could not be read: {error}"))?;
        return stale();
    }
    // Over, paused, or paid use was turned on: the next try sees that itself.
    let record = BoostRecord::read(path);
    match record.running().filter(|running| running.id == boost.id) {
        Some(running) if runs(running) => Ok(()),
        _ => stale(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        boost_account::tests::{on_plans, rows, t},
        execution_environments::{candidate_with_boost, mutate},
        SchedulerLaunchProfile,
    };
    use gwt_agent::{ExecutionAccount, LaunchRuntimeTarget};
    use gwt_core::{
        boost::{BoostReason, BoostScope},
        test_support::ScopedGwtHome,
        usage::UsageProvider,
    };

    const HOUR: i64 = 3600;

    struct Desk {
        _home: ScopedGwtHome,
        temp: tempfile::TempDir,
        store: Store,
        rows: Vec<ProviderUsage>,
        prefs: SchedulerPrefs,
        boost: Boost,
    }

    impl Desk {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let home = ScopedGwtHome::set(temp.path().join("home"));
            let root = temp.path().join("shop");
            std::fs::create_dir_all(&root).unwrap();
            let store = on_plans(temp.path());
            let rows = rows(temp.path());
            // The file has them too: a candidate reads it.
            mutate(|saved| {
                for tool in ["claude", "codex"] {
                    saved.register_account(tool);
                }
                Ok(())
            })
            .unwrap();
            let entry = |tool: &str| crate::ProjectExecutionEnvironment {
                environment_id: tool.into(),
                tool: tool.into(),
                ..Default::default()
            };
            let prefs = SchedulerPrefs {
                execution_environments: vec![entry("claude"), entry("codex")],
                ..Default::default()
            };
            let boost = Boost {
                id: "boost-a".into(),
                project_key: project_key(&root),
                decision_id: "a".into(),
                reason: BoostReason::Spare,
                scope: BoostScope::Queue,
                provider: UsageProvider::Codex,
                account: "codex".into(),
                identity: rows[1].account_id.clone().unwrap(),
                started_at: t(-HOUR),
                ends_at: t(2 * HOUR),
                week_percent_at_start: 45.0,
                week_resets_at: t(9 * HOUR),
                budget_percent: 15.0,
                left_out: Vec::new(),
                ended: None,
            };
            Self {
                _home: home,
                temp,
                store,
                rows,
                prefs,
                boost,
            }
        }

        fn root(&self) -> std::path::PathBuf {
            self.temp.path().join("shop")
        }

        fn start(&self, issue_number: u64) -> Option<BoostedStart> {
            self.prefs.boosted_start(
                &self.boost,
                &self.store,
                &self.root(),
                issue_number,
                &self.rows,
                t(0),
            )
        }
    }

    fn candidate(tool: &str) -> SchedulerLaunchProfile {
        SchedulerLaunchProfile {
            agent_member_id: Some("member".into()),
            ..SchedulerLaunchProfile::for_tool(tool)
        }
    }

    /// AC-008: the value kept with the Issue stays, and the other tool starts
    /// with it.
    #[test]
    fn only_the_tool_of_the_boost_starts_stronger_and_nothing_is_saved() {
        let mut desk = Desk::new();
        let saved = desk.prefs.clone();
        let usual = |tool| candidate_with_boost(&saved, candidate(tool), Some(7));
        desk.prefs.boosted = Some(desk.start(7).expect("it runs"));
        let started = |tool, issue| candidate_with_boost(&desk.prefs, candidate(tool), Some(issue));

        let (strong, boost) = started("codex", 7);
        assert_eq!(
            boost,
            Some(LaunchBoost {
                id: "boost-a".into(),
                account: "codex".into(),
                issue_number: 7
            })
        );
        let mut asked = saved.clone();
        let change = serde_json::json!({"level": "level_3", "reasoning": "max"});
        asked
            .set_issue_work_settings(
                7,
                serde_json::from_value(change).unwrap(),
                crate::WorkSettingsAuthor::Pm,
            )
            .unwrap();
        let strongest = candidate_with_boost(&asked, candidate("codex"), Some(7)).0;
        assert_eq!(strong, strongest);
        assert_ne!(strong, usual("codex").0);
        assert_eq!(started("claude", 7), usual("claude"));
        assert_eq!(started("codex", 8), usual("codex"), "another task");

        let work = desk.prefs.work_to_start(Some(&desk.store), 7, None);
        let tool = |usable: &dyn Fn(&str) -> bool| {
            desk.prefs
                .agent_environment_tool(&desk.store, Some(work.clone()), usable)
        };
        assert_eq!(tool(&|_| true).as_deref(), Some("codex"));
        assert_eq!(tool(&|tool| tool != "codex").as_deref(), Some("claude"));
        assert_eq!(
            desk.prefs.issue_work_settings(7),
            saved.issue_work_settings(7)
        );
        assert_eq!(
            serde_json::to_value(&desk.prefs).unwrap(),
            serde_json::to_value(&saved).unwrap()
        );

        // A project from before there were agents starts as usual.
        let without_agent = || SchedulerLaunchProfile::for_tool("codex");
        assert_eq!(
            candidate_with_boost(&desk.prefs, without_agent(), Some(7)),
            candidate_with_boost(&saved, without_agent(), Some(7))
        );

        // Docker signs in by itself.
        let mut in_docker = desk.prefs.clone();
        in_docker.runs_on = Some(LaunchRuntimeTarget::Docker);
        assert_eq!(
            candidate_with_boost(&in_docker, candidate("codex"), Some(7)).1,
            None
        );
    }

    #[test]
    fn a_start_that_does_not_fit_is_an_ordinary_one() {
        type Change = fn(&mut Desk);
        let changes: [(&str, Change); 9] = [
            ("another project", |desk| {
                desk.boost.project_key = "another".into()
            }),
            ("another task", |desk| {
                desk.boost.scope = BoostScope::Issue { number: 8 }
            }),
            ("left out", |desk| desk.boost.left_out.push(7)),
            ("its time is over", |desk| desk.boost.ends_at = t(-1)),
            ("its share is used", |desk| desk.boost.budget_percent = 5.0),
            ("somebody else", |desk| {
                desk.boost.identity = "another".into()
            }),
            ("paid use on", |desk| {
                desk.rows[1].credits.as_mut().unwrap().has_credits = true
            }),
            ("not read", |desk| desk.rows.clear()),
            ("not the project's tool", |desk| {
                desk.prefs.execution_environments.pop();
            }),
        ];
        assert!(Desk::new().start(7).is_some());
        for (name, change) in changes {
            let mut desk = Desk::new();
            change(&mut desk);
            assert!(desk.start(7).is_none(), "{name}");
        }
        // Work that another tool began goes on there.
        for (tool, boosted) in [("codex", true), ("claude", false)] {
            let desk = Desk::new();
            let start = crate::work_results::WorkStart {
                tool,
                model: None,
                kind: None,
                level: None,
                sent_back: false,
                boosted: false,
                limited: Vec::new(),
                queued_at: None,
                chosen: None,
            };
            crate::work_results::record_start(&desk.root(), 7, start).unwrap();
            assert_eq!(desk.start(7).is_some(), boosted, "{tool}");
        }
    }

    /// FR-008: right before the start, and what only shows there is not tried
    /// again and again.
    #[test]
    fn the_last_look_stops_a_start_and_leaves_its_task_out() {
        let account = |id: &str| PoolAccountLaunch {
            account: ExecutionAccount {
                account_id: id.into(),
                env_key: "CODEX_HOME".into(),
                credential_home: None,
                owner_identity: None,
            },
            choice: gwt_agent::session::AccountChoice::Asked,
            copilot: None,
            key: None,
        };
        let right = account("codex");
        let wrong = account("codex-2");
        for (name, launch, file, runs, goes, left_out) in [
            ("fits", Some(&right), "", true, true, false),
            ("another account", Some(&wrong), "", true, false, true),
            ("its own sign-in", None, "", true, false, true),
            (
                "the repository leads away",
                Some(&right),
                "model_provider = \"another\"",
                true,
                false,
                true,
            ),
            ("over or paused", Some(&right), "", false, false, false),
        ] {
            let desk = Desk::new();
            let path = desk.temp.path().join("boost.json");
            BoostRecord::start(&path, desk.boost.clone()).unwrap();
            let config = gwt_agent::AgentLaunchBuilder::new(AgentId::Codex).build();
            std::fs::create_dir_all(desk.root().join(".codex")).unwrap();
            std::fs::write(desk.root().join(".codex/config.toml"), file).unwrap();
            let boost = LaunchBoost {
                id: "boost-a".into(),
                account: "codex".into(),
                issue_number: 7,
            };
            let last = last_check_at(&path, &boost, &config, &desk.root(), launch, |_| runs);
            assert_eq!(last.is_ok(), goes, "{name}");
            if let Err(error) = last {
                assert_eq!(error, SCHEDULER_SPAWN_ADMISSION_STALE);
            }
            let record = BoostRecord::read(&path);
            let kept = &record.running().unwrap().left_out;
            assert_eq!(!kept.is_empty(), left_out, "{name}");
        }
    }

    /// What gwt itself gives an ordinary start does not lead away.
    #[test]
    fn an_ordinary_start_keeps_to_the_plan() {
        let folder = tempfile::tempdir().unwrap();
        for (agent, claude) in [(AgentId::ClaudeCode, true), (AgentId::Codex, false)] {
            let config = gwt_agent::AgentLaunchBuilder::new(agent).build();
            assert!(keeps_to_the_plan(claude, &config.env_vars, folder.path()));
        }
    }
}
