//! Issues handed to one agent together (the Issues specification, FR-089 and
//! FR-091 to FR-093).
//!
//! `Bundle-with:` in the body of an Issue makes it the primary of the Issues
//! it names. The primary starts for all of them; a member never starts by
//! itself while its primary is open. Everything here is read from the Issue
//! bodies of the latest scan, so removing the marker undoes the bundle at the
//! next one.
use super::*;

/// What a launch delivery adds to the launch prompt.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SchedulerLaunchDeliveryNotes {
    /// Issue #4630: the operator's reason for the requeue this launch consumed.
    pub requeue_reason: Option<String>,
    /// FR-089: the Issues the launch takes on beside its own.
    pub bundle: Vec<u64>,
}

/// The notes of the exact durable launch delivery being materialized. Empty
/// when there is no delivery id or the delivery is gone; an unreadable prefs
/// file degrades to the ordinary prompt rather than refusing the launch.
pub fn scheduler_launch_delivery_notes(
    prefs_path: &Path,
    issue_number: u64,
    delivery_id: Option<&str>,
) -> SchedulerLaunchDeliveryNotes {
    delivery_id
        .and_then(|delivery_id| {
            pending_delivery(prefs_path, |delivery| {
                delivery.issue_number == issue_number && delivery.delivery_id == delivery_id
            })
        })
        .map(|delivery| SchedulerLaunchDeliveryNotes {
            requeue_reason: delivery.requeue_reason,
            bundle: delivery.bundle,
        })
        .unwrap_or_default()
}

/// The Issues the launch now being materialized for `issue_number` takes on
/// beside its own. Empty for a launch the scheduler did not make.
pub fn scheduler_pending_launch_bundle(prefs_path: &Path, issue_number: u64) -> Vec<u64> {
    pending_delivery(prefs_path, |delivery| delivery.issue_number == issue_number)
        .map(|delivery| delivery.bundle)
        .unwrap_or_default()
}

fn pending_delivery(
    prefs_path: &Path,
    wanted: impl Fn(&PendingSchedulerLaunchDelivery) -> bool,
) -> Option<PendingSchedulerLaunchDelivery> {
    load_scheduler_prefs(prefs_path)
        .ok()?
        .pending_launch_deliveries
        .into_iter()
        .find(wanted)
}

/// Append what the delivery adds to an already composed launch prompt.
pub fn append_scheduler_delivery_notes(
    prompt: String,
    number: u64,
    notes: &SchedulerLaunchDeliveryNotes,
) -> String {
    append_scheduler_requeue_reason(
        append_scheduler_bundle(prompt, number, &notes.bundle),
        notes.requeue_reason.as_deref(),
    )
}

fn append_scheduler_bundle(prompt: String, number: u64, bundle: &[u64]) -> String {
    if bundle.is_empty() {
        return prompt;
    }
    let members = issue_list(bundle);
    format!(
        "{prompt}\n\nThis launch also covers {members}. The PM bundled them with Issue #{number}, so no other agent works on them. Read each one, and deliver all of them from this work branch in the same pull request, naming every Issue in its body. Every rule above about remaining acceptance criteria applies to each Issue separately: report which Issue each criterion and its evidence belongs to, and ask the Project Manager to certify each Issue with its own issue.settle."
    )
}

pub(super) fn issue_list(numbers: &[u64]) -> String {
    numbers
        .iter()
        .map(|number| format!("#{number}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// FR-091: one bundled Issue as the independent review of the primary's pull
/// request judges it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundledReview {
    pub issue_number: u64,
    /// `(id, text)` of its criteria a reviewer can judge, with its own ids.
    /// Empty when the Issue as a whole is the one criterion.
    pub criteria: Vec<(String, String)>,
}

impl BundledReview {
    /// `None` when every criterion of the Issue is confirmed after the merge,
    /// so that no review of the source can judge it.
    pub fn of(issue: &SchedulerIssue) -> Option<Self> {
        let body = issue.body.as_deref().unwrap_or_default();
        // The acceptance of a SPEC spans many pull requests.
        let criteria = if scheduler_linked_issue_kind(issue) == LinkedIssueKind::Spec {
            Vec::new()
        } else {
            let snapshot = crate::scheduler_gate::classify_acceptance_criteria(body).snapshot();
            let required = snapshot.review_required_ids();
            if required.is_empty() && !snapshot.ids.is_empty() {
                return None;
            }
            let texts = snapshot.criterion_texts.unwrap_or_default();
            required
                .into_iter()
                .map(|id| {
                    let text = texts
                        .iter()
                        .find(|(known, _)| *known == id)
                        .map_or_else(String::new, |(_, text)| text.clone());
                    (id, text)
                })
                .collect()
        };
        Some(Self {
            issue_number: issue.number,
            criteria,
        })
    }

    /// The criteria as the review of the primary names them: `#43 AC-1`.
    pub fn named_criteria(&self) -> Vec<(String, String)> {
        let number = self.issue_number;
        if self.criteria.is_empty() {
            return vec![(
                format!("#{number}"),
                format!("read Issue #{number}, which this pull request also covers. The pull request delivers what it asks for, or the part of it that the pull request body names"),
            )];
        }
        self.criteria
            .iter()
            .map(|(id, text)| (format!("#{number} {id}"), text.clone()))
            .collect()
    }
}

impl SchedulerState {
    /// Every member with the primary it is bundled with. Primaries are taken
    /// in ascending order, so of two Issues that name each other the lower one
    /// is the primary, and an Issue belongs to one bundle. A member's own
    /// `Bundle-with:` has no effect.
    fn bundle_primaries(&self) -> BTreeMap<u64, u64> {
        let mut members = BTreeMap::new();
        let mut primaries = BTreeSet::new();
        for &primary in &self.bundle_declarers {
            if members.contains_key(&primary) || self.dependency_is_done(primary) {
                continue;
            }
            let Some(facts) = self.dependency_facts.get(&primary) else {
                continue;
            };
            for &member in &facts.declarations.bundle_with {
                if primaries.contains(&member)
                    || members.contains_key(&member)
                    || !self.dependency_facts.contains_key(&member)
                    || self.dependency_is_done(member)
                {
                    continue;
                }
                members.insert(member, primary);
                primaries.insert(primary);
            }
        }
        members
    }

    /// The open primary this Issue is bundled with.
    pub fn bundle_primary(&self, number: u64) -> Option<u64> {
        if self.bundle_declarers.is_empty() {
            return None;
        }
        self.bundle_primaries().get(&number).copied()
    }

    /// The Issues a launch of `number` takes on beside its own.
    pub fn bundle_members(&self, number: u64) -> Vec<u64> {
        if !self.bundle_declarers.contains(&number) {
            return Vec::new();
        }
        self.bundle_primaries()
            .into_iter()
            .filter(|(_, primary)| *primary == number)
            .map(|(member, _)| member)
            .collect()
    }

    /// Why the bundle keeps `number` from starting: it is a member, or one of
    /// its members already has an agent of its own.
    pub(super) fn bundle_exclusion(&self, number: u64) -> Option<String> {
        if let Some(primary) = self.bundle_primary(number) {
            return Some(format!("Bundled with #{primary}"));
        }
        let running = self
            .bundle_members(number)
            .into_iter()
            .filter(|member| {
                self.active_launches.contains(member) || self.has_monitor_pane_for_issue(*member)
            })
            .collect::<Vec<_>>();
        (!running.is_empty()).then(|| {
            format!(
                "Waiting for {} of its bundle, which an agent already works on",
                issue_list(&running)
            )
        })
    }

    /// The bundle a started primary works on, without the dependencies that
    /// no longer hold it.
    pub(super) fn bundle_status(&self, number: u64) -> Option<SchedulerDependencyStatus> {
        let bundle_with = self.bundle_members(number);
        (!bundle_with.is_empty()).then_some(SchedulerDependencyStatus {
            blocked_by: Vec::new(),
            cycle: false,
            bundle_with,
            bundled_with: None,
        })
    }

    pub(super) fn track_bundle_declaration(
        &mut self,
        number: u64,
        facts: &SchedulerDependencyFacts,
    ) {
        if facts.declarations.bundle_with.is_empty() {
            self.bundle_declarers.remove(&number);
        } else {
            self.bundle_declarers.insert(number);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gwt_github::issue_auto_claim::{
        acquire_bundle_claim_mutation, render_claim_comment, ClaimAcquireOutcome, ClaimComment,
        ClaimStatus,
    };
    use gwt_github::{FakeIssueClient, FetchResult, IssueSnapshot, IssueState, UpdatedAt};

    const NOW: &str = "2026-12-24T00:00:00Z";

    fn issue(number: u64, body: &str) -> SchedulerIssue {
        SchedulerIssue {
            number,
            author_login: None,
            title: format!("Issue {number}"),
            labels: Vec::new(),
            state: SchedulerIssueState::Open,
            body: Some(body.to_string()),
            url: None,
            readiness: SchedulerReadiness::NotApplicable,
            updated_at: Some(NOW.to_string()),
        }
    }

    fn monitor(queued: &[u64], issues: &[SchedulerIssue]) -> SchedulerState {
        let mut monitor = SchedulerState::with_prefs(
            SchedulerConfig::default(),
            SchedulerPrefs {
                enabled: true,
                launch_profiles: vec![serde_json::from_value(
                    serde_json::json!({"agent_id": "codex"}),
                )
                .unwrap()],
                ..SchedulerPrefs::default()
            },
        );
        monitor.set_source_repository(Some(("example", "project")));
        monitor.set_gui_connected(true);
        monitor.terminal_queue_push(queued, "test", NOW);
        scan_scheduler_candidates(&mut monitor, issues, NOW);
        monitor
    }

    fn row(monitor: &SchedulerState, number: u64) -> SchedulerInboxItem {
        monitor
            .inbox_view_at(NOW)
            .into_iter()
            .find(|item| item.issue.number == number)
            .unwrap()
    }

    #[test]
    fn one_launch_takes_the_whole_bundle_and_its_members_never_start_alone() {
        let issues = [
            issue(42, "Bundle-with: #43 #44"),
            issue(43, "x"),
            issue(44, "Blocked-by: #42"),
            issue(45, "x"),
        ];
        let mut monitor = monitor(&[43, 42, 44, 45], &issues);
        assert_eq!(monitor.bundle_members(42), vec![43, 44]);
        assert_eq!(monitor.bundle_primary(43), Some(42));
        assert!(!monitor.apply_confirmed_claim(43, "claim-43", "owner", "effect-43", NOW));
        let member = row(&monitor, 43);
        assert_eq!(member.state, MonitorInboxState::BundledWith);
        assert_eq!(member.exclusion_reason.as_deref(), Some("Bundled with #42"));
        assert_eq!(member.dependency.unwrap().bundled_with, Some(42));
        let waits = monitor.start_waits_at(43, NOW);
        assert_eq!(waits.len(), 1);
        assert_eq!(waits[0].code, IssueStartWaitCode::BundledWith);
        assert_eq!(waits[0].message, "Worked on together with #42.");

        assert!(monitor.apply_confirmed_claim(42, "claim-42", "owner", "effect-42", NOW));
        assert_eq!(monitor.active_count(), 1);
        let left = monitor
            .prefs()
            .terminal_queues
            .values()
            .flat_map(|queue| queue.entries.iter())
            .map(|entry| entry.number)
            .collect::<Vec<_>>();
        assert_eq!(left, vec![42, 45], "the members left the queue");
        assert_eq!(
            monitor.prefs().pending_launch_deliveries[0].bundle,
            vec![43, 44]
        );
        assert_eq!(
            row(&monitor, 42).dependency.unwrap().bundle_with,
            vec![43, 44]
        );

        // A failed launch keeps the bundle, and only the body undoes it.
        monitor.terminal_queue_push(&[43], "test", NOW);
        assert!(monitor.scan_dependency_exclusion(43).is_some());
        scan_scheduler_candidates(
            &mut monitor,
            &[
                issue(42, "x"),
                issue(43, "x"),
                issue(44, "x"),
                issue(45, "x"),
            ],
            NOW,
        );
        assert!(monitor.scan_dependency_exclusion(43).is_none());
    }

    #[test]
    fn an_issue_belongs_to_one_bundle_and_a_running_member_holds_the_primary() {
        let issues = [
            issue(42, "Bundle-with: #43 #999"),
            issue(43, "Bundle-with: #42 #44"),
            issue(44, "x"),
            issue(45, "Bundle-with: #43 #46"),
            issue(46, "x"),
        ];
        let mut monitor = monitor(&[42, 45], &issues);
        assert_eq!(monitor.bundle_members(42), vec![43]);
        assert_eq!(monitor.bundle_primary(42), None);
        assert_eq!(
            monitor.bundle_primary(44),
            None,
            "a member's own marker is void"
        );
        assert_eq!(monitor.bundle_members(45), vec![46]);
        assert_eq!(monitor.scan_dependency_exclusion(42), None);

        monitor.active_launches.push(43);
        assert_eq!(
            monitor.scan_dependency_exclusion(42).as_deref(),
            Some("Waiting for #43 of its bundle, which an agent already works on")
        );
        assert_eq!(
            monitor.start_waits_at(42, NOW)[0].code,
            IssueStartWaitCode::BundledWith
        );
    }

    #[test]
    fn a_finished_primary_releases_its_members() {
        let mut monitor = monitor(&[43], &[issue(42, "Bundle-with: #43"), issue(43, "x")]);
        assert_eq!(monitor.bundle_primary(43), Some(42));
        monitor.merged_issues.insert(42);
        assert_eq!(monitor.bundle_primary(43), None);
    }

    #[test]
    fn the_prompt_names_every_issue_of_the_bundle_and_the_delivery_carries_it() {
        let mut monitor = monitor(
            &[42],
            &[
                issue(42, "Bundle-with: #43 #44"),
                issue(43, "x"),
                issue(44, "x"),
            ],
        );
        assert!(monitor.apply_confirmed_claim(42, "claim-42", "owner", "effect-42", NOW));
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("issue-monitor.json");
        std::fs::write(&path, serde_json::to_string(&monitor.prefs()).unwrap()).unwrap();
        assert_eq!(scheduler_pending_launch_bundle(&path, 42), vec![43, 44]);
        assert!(scheduler_pending_launch_bundle(&path, 43).is_empty());
        let notes = scheduler_launch_delivery_notes(&path, 42, Some("launch:effect-42"));
        let prompt = append_scheduler_delivery_notes("start".into(), 42, &notes);
        assert!(
            prompt.contains("This launch also covers #43, #44."),
            "{prompt}"
        );
        assert_eq!(
            append_scheduler_delivery_notes(
                "start".into(),
                42,
                &SchedulerLaunchDeliveryNotes::default()
            ),
            "start"
        );
    }

    #[test]
    fn a_foreign_claim_on_a_member_blocks_the_bundle_before_anything_is_written() {
        let claim = |number: u64, owner: &str| ClaimComment {
            comment_id: None,
            claim_id: format!("claim-{number}-{owner}"),
            owner: owner.to_string(),
            issue_number: number,
            status: ClaimStatus::Active,
            heartbeat_at: NOW.to_string(),
            expires_at: "2026-12-24T01:00:00Z".to_string(),
            launched_work_id: None,
        };
        let client = FakeIssueClient::new();
        for number in [42, 43] {
            client.seed(IssueSnapshot {
                author_login: None,
                number: IssueNumber(number),
                title: format!("Issue {number}"),
                body: String::new(),
                labels: Vec::new(),
                state: IssueState::Open,
                updated_at: UpdatedAt::new("t1"),
                comments: Vec::new(),
            });
        }
        client
            .create_comment(
                IssueNumber(43),
                &render_claim_comment(&claim(43, "other:u:1")),
            )
            .unwrap();
        let acquire = || {
            acquire_bundle_claim_mutation(&client, IssueNumber(42), claim(42, "me:u:1"), &[43], NOW)
                .unwrap()
        };
        assert!(matches!(
            acquire(),
            ClaimAcquireOutcome::Blocked(blocking) if blocking.owner == "other:u:1"
        ));
        let Ok(FetchResult::Updated(primary)) = client.fetch(IssueNumber(42), None) else {
            panic!("the primary is readable");
        };
        assert!(primary.comments.is_empty());
    }
}
