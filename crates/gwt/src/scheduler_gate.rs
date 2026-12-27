//! SPEC #3200 — Issues Autonomous Mode: strong automated merge gate.
//! Composes CI required-check existence + gwt-verify matrix + independent review
//! into a fail-closed, reviewed-SHA-bound gate. Populated in Phase 3 (Gap #1/#6).
//!
//! This module also owns the deterministic **pre-launch acceptance-criteria
//! classifier** (FR-003(iii) / FR-014). It only decides, without invoking any
//! agent, whether an Issue carries a well-formed, machine-checkable
//! acceptance-criteria block and whether any criterion targets a visual surface.
//! Per-criterion verification is the review-time judgment (FR-015), kept
//! separate to break the chicken-and-egg between eligibility and review.

/// Why a text failed the acceptance-criteria classification (Issue #3930
/// AC-2). Names the element that is actually missing so the author can fix
/// the Issue without reverse-engineering the classifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcceptanceDefect {
    /// No recognized acceptance heading anywhere in the scanned text.
    MissingHeading,
    /// A recognized heading was found but no `- [ ]` / `- [x]` checklist item
    /// follows it before the next heading.
    NoChecklistItems {
        /// The heading as written (without the leading `#`s).
        heading: String,
    },
    /// SPEC #3836 AC-12: explicit `AC-N:` checklist items exist only inside
    /// the `tasks` section, which the classifier never reads as criteria.
    MisplacedInTasks,
}

/// Outcome of the deterministic pre-launch acceptance-criteria classification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcceptanceCriteria {
    /// Stable criterion ids found in the structured block (e.g. `AC-1`). An
    /// item written without the `AC-N:` prefix is numbered by its position in
    /// the block (Issue #3930 AC-5) unless the block already carries explicit
    /// ids, in which case only those count.
    pub ids: Vec<String>,
    /// Accepted criterion text paired with its stable id. Checkbox state is
    /// excluded so completion updates do not appear as criteria drift.
    pub criterion_texts: Vec<(String, String)>,
    /// True only when a well-formed acceptance-criteria block with at least one
    /// criterion is present. Absence / malformation ⇒ `false` ⇒ the Issue is
    /// ineligible for autonomous resolution (routes to `NeedsHuman`).
    pub machine_checkable: bool,
    /// True when any criterion is tagged as targeting a visual surface
    /// (`(visual)`), so review-time judgment must include visual assessment.
    pub visual_surface: bool,
    /// Criterion ids whose checklist box is not `[x]` (Issue #3917 AC-2).
    /// Unnumbered unchecked items in an explicitly numbered block retain their text.
    /// Kept separate from criterion identity: ticking a box is completion
    /// evidence, never drift in [`AcceptanceSnapshot`].
    pub unchecked: Vec<String>,
    /// `Some` exactly when `machine_checkable` is false: what is missing.
    pub defect: Option<AcceptanceDefect>,
}

impl AcceptanceCriteria {
    /// Whether a well-formed block exists and every criterion is checked. A
    /// missing block is never vacuously complete (fail-closed).
    pub fn all_checked(&self) -> bool {
        self.machine_checkable && self.unchecked.is_empty()
    }

    /// Only explicit tags may defer remaining work for production measurement.
    /// Unknown or mixed implementation criteria must keep the work runnable.
    pub fn only_measurement_remaining(&self) -> bool {
        self.machine_checkable
            && !self.unchecked.is_empty()
            && self.unchecked.iter().all(|id| {
                let mut matching = self
                    .criterion_texts
                    .iter()
                    .filter(|(criterion_id, _)| criterion_id == id)
                    .peekable();
                matching.peek().is_some()
                    && matching.all(|(_, text)| {
                        let text = text.to_ascii_lowercase();
                        text.contains("(measurement)") || text.contains("[measurement]")
                    })
            })
    }

    /// Whether every criterion that is left is checked after the merge by
    /// someone other than the agent: on a release or another host, or by the
    /// owner. It is opt-in by tag. Never infer such a wait from prose that
    /// could also describe implementation work.
    pub fn only_external_verification_remaining(&self) -> bool {
        let mut external = false;
        self.machine_checkable
            && !self.unchecked.is_empty()
            && self.unchecked.iter().all(|id| {
                let mut matching = self
                    .criterion_texts
                    .iter()
                    .filter(|(criterion_id, _)| criterion_id == id)
                    .peekable();
                matching.peek().is_some()
                    && matching.all(|(_, text)| {
                        let tagged = is_external_verification_text(text) || owner_judges(text);
                        external |= tagged;
                        let text = text.to_ascii_lowercase();
                        tagged || text.contains("(measurement)") || text.contains("[measurement]")
                    })
            })
            && external
    }

    /// Whether `reason` came from [`Self::rejection_reason`]. A persisted row
    /// keeps only the words, and the screen says the same in its own.
    pub fn is_rejection_reason(reason: &str) -> bool {
        [
            "no acceptance criteria heading found",
            "acceptance criteria heading `",
            "`AC-N:` checklist items were found only",
            "no machine-checkable acceptance criteria",
        ]
        .iter()
        .any(|start| reason.starts_with(start))
    }

    /// Actionable rejection reason naming the missing element (Issue #3930
    /// AC-2), or `None` when the criteria are machine-checkable.
    pub fn rejection_reason(&self) -> Option<String> {
        Some(match self.defect.as_ref()? {
            AcceptanceDefect::MissingHeading => "no acceptance criteria heading found (the Issue \
                 body is scanned, plus the `spec` section of a SPEC Issue wherever it is \
                 stored); add a `## 受け入れ基準` / `## 受け入れ条件` / `## Acceptance Criteria` \
                 heading followed by `- [ ] AC-1: ...` checklist items (`## 成功基準` is not \
                 scanned)"
                .to_string(),
            AcceptanceDefect::NoChecklistItems { heading } => format!(
                "acceptance criteria heading `## {heading}` found but no `- [ ]` checklist items \
                 under it; write each criterion as `- [ ] AC-1: ...` (a `- [ ]` line without \
                 the `AC-N:` prefix is accepted and numbered by position)"
            ),
            AcceptanceDefect::MisplacedInTasks => "`AC-N:` checklist items were found only \
                 inside the `tasks` section, which is never read as acceptance criteria; move \
                 them under a `## 受け入れ基準` / `## Acceptance Criteria` heading in the `spec` \
                 section (or the Issue body of a plain Issue)"
                .to_string(),
        })
    }

    /// Capture the launch-time snapshot used to detect post-launch drift
    /// (SPEC #3200 T-018 / FR-014). Criterion identity excludes checkbox state.
    pub fn snapshot(&self) -> AcceptanceSnapshot {
        AcceptanceSnapshot {
            ids: self.ids.clone(),
            criterion_texts: Some(self.criterion_texts.clone()),
            visual_surface: self.visual_surface,
        }
    }
}

/// Acceptance-criteria snapshot captured at autonomous launch (SPEC #3200
/// T-018). Re-classified criteria are compared against it at gate time so an
/// Issue body edited after launch (criteria added/removed/changed, or a visual
/// tag toggled) is detected and fails the autonomous merge closed (FR-014).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AcceptanceSnapshot {
    /// Stable criterion ids present at launch.
    pub ids: Vec<String>,
    /// Criterion text paired with each stable id at launch. Older persisted
    /// snapshots lack text and must be refreshed before they can match.
    #[serde(default)]
    pub criterion_texts: Option<Vec<(String, String)>>,
    /// Whether any criterion targeted a visual surface at launch.
    pub visual_surface: bool,
}

/// managed-hooks-v2 FR-061: how the criteria of a running task differ from the
/// ones it was started with.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CriteriaChange {
    /// When gwt saw it.
    pub noticed_at: String,
    /// Names the criteria as they are now, so a second change is told too.
    pub revision: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reworded: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<String>,
    /// When the agent at work was told, and when it read the criteria as they
    /// are now (Issue #9153). Projected by `scheduler.status`, never stored
    /// here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub told_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_at: Option<String>,
}

impl CriteriaChange {
    /// Only ids: the text is the Issue's, and is read there.
    pub fn describe(&self) -> String {
        [
            ("added", &self.added),
            ("reworded", &self.reworded),
            ("removed", &self.removed),
        ]
        .into_iter()
        .filter(|(_, ids)| !ids.is_empty())
        .map(|(what, ids)| format!("{what}: {}", ids.join(", ")))
        .collect::<Vec<_>>()
        .join("; ")
    }
}

impl AcceptanceSnapshot {
    /// What is different in `current`. `None` when nothing is, or when this
    /// snapshot is too old to tell: only a snapshot with texts can say so.
    pub fn change_to(&self, current: &AcceptanceCriteria, now: &str) -> Option<CriteriaChange> {
        let before = self.criterion_texts.as_ref()?;
        let text = |texts: &[(String, String)], id: &str| {
            texts
                .iter()
                .find(|(known, _)| known == id)
                .map(|(_, text)| text.clone())
        };
        let mut texts = current.criterion_texts.clone();
        texts.sort();
        let mut change = CriteriaChange {
            noticed_at: now.to_string(),
            revision: format!(
                "{:x}",
                <sha2::Sha256 as sha2::Digest>::digest(format!("{texts:?}"))
            ),
            added: Vec::new(),
            reworded: Vec::new(),
            removed: Vec::new(),
            told_at: None,
            read_at: None,
        };
        for (id, words) in &current.criterion_texts {
            match text(before, id) {
                None => change.added.push(id.clone()),
                Some(earlier) if earlier != *words => change.reworded.push(id.clone()),
                Some(_) => {}
            }
        }
        for (id, _) in before {
            if text(&current.criterion_texts, id).is_none() {
                change.removed.push(id.clone());
            }
        }
        (!change.describe().is_empty()).then_some(change)
    }

    /// The snapshot of an Issue whose criteria read `texts`.
    pub(crate) fn of(texts: &[(String, String)]) -> Self {
        Self {
            ids: texts.iter().map(|(id, _)| id.clone()).collect(),
            criterion_texts: Some(texts.to_vec()),
            visual_surface: texts.iter().any(|(_, text)| has_tag(text, "visual")),
        }
    }

    /// The criteria an independent review of the source can judge: not the
    /// owner's, and not a measurement.
    pub(crate) fn reviewed_ids(&self) -> Vec<String> {
        self.criterion_texts
            .iter()
            .flatten()
            .filter(|(_, text)| criterion_proof(text) == CriterionProof::ChecksAndReview)
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// Issue #7954: externally verified ids of the launch snapshot. A legacy
    /// snapshot without criterion text defers nothing (fail-closed).
    pub fn external_verification_ids(&self) -> Vec<String> {
        self.criterion_texts
            .as_ref()
            .map(|texts| external_verification_ids(&self.ids, texts))
            .unwrap_or_default()
    }

    /// Issue #7954 AC-1: the ids an independent review must cover — every id
    /// except the externally verified ones.
    pub fn review_required_ids(&self) -> Vec<String> {
        let external = self.external_verification_ids();
        self.ids
            .iter()
            .filter(|id| !external.contains(id))
            .cloned()
            .collect()
    }

    /// Fail-closed equality: the current criteria match the snapshot iff they
    /// carry the same ids and text (order-independent), with a known text
    /// snapshot and the same visual-surface flag. Checkbox state is ignored.
    pub fn matches(&self, current: &AcceptanceCriteria) -> bool {
        if self.visual_surface != current.visual_surface {
            return false;
        }
        if self.ids.len() != current.ids.len() {
            return false;
        }
        let mut want = self.ids.clone();
        let mut have = current.ids.clone();
        want.sort();
        have.sort();
        if want != have {
            return false;
        }
        let Some(mut want) = self.criterion_texts.clone() else {
            return false;
        };
        let mut have = current.criterion_texts.clone();
        want.sort();
        have.sort();
        want == have
    }
}

/// Issue #7954: explicit tags for criteria confirmed after merge (release,
/// `main`, or another host). Never inferred from prose.
fn is_external_verification_text(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    [
        "(release-verification)",
        "[release-verification]",
        "(main-verification)",
        "[main-verification]",
        "(host-verification)",
        "[host-verification]",
    ]
    .iter()
    .any(|tag| text.contains(tag))
}

fn external_verification_ids(ids: &[String], texts: &[(String, String)]) -> Vec<String> {
    ids.iter()
        .filter(|id| {
            let mut matching = texts.iter().filter(|(criterion_id, _)| criterion_id == *id);
            let mut any = false;
            matching.all(|(_, text)| {
                any = true;
                is_external_verification_text(text)
            }) && any
        })
        .cloned()
        .collect()
}

/// Heading lines (case-insensitive, trimmed of leading `#`/spaces) that open the
/// structured acceptance-criteria block. Japanese entries are stored in the
/// okurigana-less spelling `heading_text` normalizes to.
const ACCEPTANCE_HEADINGS: &[&str] = &[
    "acceptance criteria",
    "受入基準",
    "受入条件",
    "受入シナリオ",
];

/// The heading text without its `#` markers: lower-cased for matching and as
/// written for messages. `None` for a non-heading line.
///
/// Issue #7359: the matching form folds the okurigana variants of 受け入れ
/// (`受け入れ` / `受入れ` / `受け入` / `受入`) into `受入`, so `## 受入条件`
/// opens the block exactly like `## 受け入れ条件`.
fn heading_text(line: &str) -> Option<(String, String)> {
    let trimmed = line.trim_start();
    if !trimmed.starts_with('#') {
        return None;
    }
    let written = trimmed.trim_start_matches('#').trim();
    let matching = written
        .to_ascii_lowercase()
        .replace("受け入れ", "受入")
        .replace("受入れ", "受入")
        .replace("受け入", "受入");
    Some((matching, written.to_string()))
}

/// Whether a line belongs to the acceptance-criteria block. The one place that
/// knows where the block starts and ends, for every reader of it.
///
/// A recognized heading opens the block. A heading below it groups criteria and
/// stays inside; one on its level or above closes it.
#[derive(Debug, Default)]
pub(crate) struct AcceptanceBlock {
    opened_at: Option<usize>,
}

impl AcceptanceBlock {
    pub(crate) fn is_open(&self) -> bool {
        self.opened_at.is_some()
    }

    pub(crate) fn close(&mut self) {
        self.opened_at = None;
    }

    /// Take over a heading. Answers its text as written when it opened the
    /// block, and `None` for any other line that is not a heading.
    pub(crate) fn heading(&mut self, line: &str) -> Option<Option<String>> {
        let (heading, written) = heading_text(line)?;
        let level = line
            .trim_start()
            .bytes()
            .take_while(|byte| *byte == b'#')
            .count();
        if self.opened_at.is_some_and(|opened| level > opened) {
            return Some(None);
        }
        let opens = ACCEPTANCE_HEADINGS.contains(&heading.as_str());
        self.opened_at = opens.then_some(level);
        Some(opens.then_some(written))
    }
}

/// Split an item's text into its explicit `AC-<id>` (when the item starts with
/// a well-formed `AC-<id>:` token) and the remaining criterion text.
pub(crate) fn split_explicit_id(rest: &str) -> (Option<String>, &str) {
    if let Some(after_ac) = rest.strip_prefix("AC-") {
        if let Some(colon) = after_ac.find(':') {
            let id_part = after_ac[..colon].trim();
            if !id_part.is_empty()
                && id_part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
            {
                return (Some(format!("AC-{id_part}")), &after_ac[colon + 1..]);
            }
        }
    }
    (None, rest)
}

fn has_tag(text: &str, tag: &str) -> bool {
    let text = text.to_ascii_lowercase();
    text.contains(&format!("({tag})")) || text.contains(&format!("[{tag}]"))
}

/// What proves one acceptance criterion (issue-completion-settlement FR-011
/// to FR-013).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CriterionProof {
    /// Required CI and an independent review of the delivered source.
    ChecksAndReview,
    /// A measurement on a real machine or release, certified by the PM.
    Measurement,
    /// The owner's own word.
    Owner,
}

pub fn criterion_proof(criterion_text: &str) -> CriterionProof {
    if owner_judges(criterion_text) {
        CriterionProof::Owner
    } else if has_tag(criterion_text, "measurement")
        || is_external_verification_text(criterion_text)
    {
        CriterionProof::Measurement
    } else {
        CriterionProof::ChecksAndReview
    }
}

/// Who looks at a criterion once the change is merged
/// (issue-completion-settlement FR-031).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CriterionChecker {
    User,
    Measurement,
    Release,
    MainBranch,
    OtherComputer,
    ProjectManager,
}

/// The tags that say who proves a criterion, with who that is.
const CHECKER_TAGS: [(&str, CriterionChecker); 6] = [
    ("visual", CriterionChecker::User),
    ("owner", CriterionChecker::User),
    ("release-verification", CriterionChecker::Release),
    ("main-verification", CriterionChecker::MainBranch),
    ("host-verification", CriterionChecker::OtherComputer),
    ("measurement", CriterionChecker::Measurement),
];

pub fn criterion_checker(criterion_text: &str) -> CriterionChecker {
    CHECKER_TAGS
        .iter()
        .find(|(tag, _)| has_tag(criterion_text, tag))
        .map_or(CriterionChecker::ProjectManager, |(_, checker)| *checker)
}

/// The criterion as it is read aloud: without the tags above.
pub fn criterion_words(criterion_text: &str) -> String {
    let mut words = criterion_text.to_string();
    for (tag, _) in CHECKER_TAGS {
        for tag in [format!("({tag})"), format!("[{tag}]")] {
            // ASCII lowering keeps every byte offset.
            while let Some(at) = words.to_ascii_lowercase().find(&tag) {
                words.replace_range(at..at + tag.len(), "");
            }
        }
    }
    words.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Whether the project's owner judges this criterion: it is about how the
/// product looks (`(visual)`) or what it is meant to be (`(owner)`)
/// (issue-completion-settlement FR-013).
fn owner_judges(criterion_text: &str) -> bool {
    has_tag(criterion_text, "visual") || has_tag(criterion_text, "owner")
}

/// Deterministically classify the acceptance criteria in an Issue body (or
/// any other text the Monitor treats as the acceptance source).
///
/// The block is a heading from `ACCEPTANCE_HEADINGS` followed by checklist
/// items of the form `- [ ] AC-<id>: <text>` (optionally trailing `(visual)`).
/// Parsing stops at the next heading that is not below it. Issue #3930: a `- [ ]` item without the
/// `AC-<id>:` prefix is still a criterion and is numbered by position, unless
/// the text already carries explicit ids (then only those count, so launch
/// snapshots of well-formed Issues never drift). A bullet that is neither a
/// checkbox nor an explicit `AC-<id>:` item is prose, not a criterion. No agent
/// is invoked; this is coarse machine-checkability only.
pub fn classify_acceptance_criteria(issue_body: &str) -> AcceptanceCriteria {
    let mut block = AcceptanceBlock::default();
    let mut heading_found: Option<String> = None;
    // (explicit id, checked, criterion text) for every checklist / explicit-id
    // item. `checked` is Issue #3917 AC-2 completion evidence.
    let mut items: Vec<(Option<String>, bool, String)> = Vec::new();
    // SPEC #3836 AC-12: explicit `AC-N:` checklist items seen inside the
    // `tasks` section, used only to name the misplacement in the defect.
    let mut in_tasks_section = false;
    let mut tasks_section_ac_items = false;

    for line in issue_body.lines() {
        let item = line.trim_start();
        if item.starts_with("<!--") && item.contains("artifact:tasks ") {
            in_tasks_section = item.contains(" BEGIN");
            block.close();
            continue;
        }
        if let Some(opened) = block.heading(line) {
            if in_tasks_section {
                block.close();
            } else if heading_found.is_none() {
                heading_found = opened;
            }
            continue;
        }
        if !block.is_open() && !in_tasks_section {
            continue;
        }
        // A gwt-spec section boundary (`<!-- artifact:NAME BEGIN/END -->`)
        // closes the block too: a `tasks` section that follows without a
        // markdown heading must not contribute positional criteria.
        if item.starts_with("<!--") && item.contains("artifact:") {
            block.close();
            continue;
        }
        // Checklist item: `- [ ] AC-..:` or `- [x] AC-..:` (and `*` bullets).
        let after_bullet = item
            .strip_prefix("- ")
            .or_else(|| item.strip_prefix("* "))
            .map(str::trim_start);
        let Some(after_bullet) = after_bullet else {
            continue;
        };
        let checked = after_bullet.starts_with("[x]") || after_bullet.starts_with("[X]");
        let checkbox = after_bullet
            .strip_prefix("[ ]")
            .or_else(|| after_bullet.strip_prefix("[x]"))
            .or_else(|| after_bullet.strip_prefix("[X]"))
            .map(str::trim_start);
        let (explicit_id, text) = split_explicit_id(checkbox.unwrap_or(after_bullet));
        if in_tasks_section {
            tasks_section_ac_items |= checkbox.is_some() && explicit_id.is_some();
            continue;
        }
        if explicit_id.is_none() && checkbox.is_none() {
            continue;
        }
        items.push((explicit_id, checked, text.to_string()));
    }

    let has_explicit_ids = items.iter().any(|(id, _, _)| id.is_some());
    let accepted: Vec<(String, bool, &str)> = if has_explicit_ids {
        items
            .iter()
            .filter_map(|(id, checked, text)| id.clone().map(|id| (id, *checked, text.as_str())))
            .collect()
    } else {
        items
            .iter()
            .enumerate()
            .map(|(index, (_, checked, text))| {
                (format!("AC-{}", index + 1), *checked, text.as_str())
            })
            .collect()
    };
    let visual_surface = accepted.iter().any(|(_, _, text)| has_tag(text, "visual"));
    // Issue #3917 AC-2: an item without a ticked box is outstanding work.
    let unchecked: Vec<String> = items
        .iter()
        .enumerate()
        .filter(|(_, (_, checked, _))| !*checked)
        .map(|(index, (id, _, text))| {
            id.clone().unwrap_or_else(|| {
                if has_explicit_ids {
                    text.clone()
                } else {
                    format!("AC-{}", index + 1)
                }
            })
        })
        .collect();
    let criterion_texts = accepted
        .iter()
        .map(|(id, _, text)| (id.clone(), text.trim().to_string()))
        .collect();
    let ids: Vec<String> = accepted.into_iter().map(|(id, _, _)| id).collect();
    let defect = if !ids.is_empty() {
        None
    } else if tasks_section_ac_items {
        Some(AcceptanceDefect::MisplacedInTasks)
    } else if let Some(heading) = heading_found {
        Some(AcceptanceDefect::NoChecklistItems { heading })
    } else {
        Some(AcceptanceDefect::MissingHeading)
    };

    AcceptanceCriteria {
        machine_checkable: !ids.is_empty(),
        ids,
        criterion_texts,
        visual_surface,
        unchecked,
        defect,
    }
}

/// CI outcome for the reviewed SHA, as seen by the strong gate. Only a real,
/// non-vacuous success against the reviewed SHA may contribute to an autonomous
/// merge (SPEC #3200 FR-009). Every other state is fail-closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CiOutcome {
    /// Required checks completed successfully. `passed_checks` lists the check
    /// contexts that actually passed — empty means vacuous green (fail-closed).
    Success { passed_checks: Vec<String> },
    /// At least one required check is still pending / running. Fail-closed.
    Pending,
    /// A required check failed.
    Failed,
    /// No required checks ran at all (vacuous green). Fail-closed.
    Vacuous,
}

/// The composed result of the strong automated gate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateDecision {
    /// Every gate condition held against the reviewed SHA — `skipped(autonomous-mode)`
    /// may be set and the merge driven. The ONLY value that authorizes an
    /// autonomous merge.
    Pass,
    /// Fail-closed for every other case, with a machine-grep-able reason.
    Fail(String),
}

/// All inputs the strong gate composes. Bundled so the evaluation reads as one
/// fail-closed conjunction and callers cannot forget a condition.
#[derive(Debug, Clone)]
pub struct AutonomousGateInputs {
    /// Base-branch protection (must be `Verified` with ≥1 required check).
    pub branch_protection: gwt_git::branch_protection::BranchProtectionStatus,
    /// CI outcome for the reviewed SHA.
    pub ci: CiOutcome,
    /// Independent-review verdict (must be `Pass`).
    pub review: crate::scheduler_review::ReviewGateOutcome,
    /// Whether the launch-time acceptance snapshot still matches the Issue body.
    pub acceptance_unchanged: bool,
    /// The SHA the independent review actually evaluated.
    pub reviewed_sha: String,
    /// The current branch HEAD SHA that would be merged.
    pub head_sha: String,
    /// Issue #4726: whether GitHub can merge the PR as it stands. An armed
    /// auto-merge never gets past a conflicting or behind branch on its own.
    pub mergeability: gwt_git::pr_status::PrMergeability,
    /// pr-management FR-005: a reviewer returned the PR on GitHub.
    pub changes_requested: bool,
}

/// SPEC #3200 T-083/T-064/T-065/T-066 (FR-009..FR-016): the strong automated
/// gate. Returns [`GateDecision::Pass`] ONLY when every condition holds against
/// the reviewed SHA:
///
/// 1. base-branch protection is `Verified` with ≥1 required check,
/// 2. CI is a real, non-vacuous success covering every required check,
/// 3. the independent review verdict is `Pass`,
/// 4. the acceptance criteria are unchanged since launch (no tamper),
/// 5. the reviewed SHA equals the head SHA and is non-empty (TOCTOU binding),
/// 6. the PR is neither conflicting nor behind its base (Issue #4726),
/// 7. no reviewer's request for changes stands on GitHub.
///
/// Any divergence ⇒ [`GateDecision::Fail`] (fail-closed). This is the only
/// function permitted to authorize `skipped(autonomous-mode)`.
pub fn evaluate_autonomous_gate(inputs: &AutonomousGateInputs) -> GateDecision {
    use crate::scheduler_review::ReviewGateOutcome;

    let checks = evaluate_required_checks(inputs);
    if checks != GateDecision::Pass {
        return checks;
    }
    if inputs.review != ReviewGateOutcome::Pass {
        return GateDecision::Fail("independent review did not pass".to_string());
    }

    if !inputs.acceptance_unchanged {
        return GateDecision::Fail("acceptance criteria changed after launch".to_string());
    }

    if inputs.reviewed_sha.is_empty() || inputs.reviewed_sha != inputs.head_sha {
        return GateDecision::Fail(format!(
            "reviewed SHA {:?} is not the head SHA {:?} (TOCTOU)",
            inputs.reviewed_sha, inputs.head_sha
        ));
    }

    if let Some(reason) = unmergeable_reason(inputs.mergeability) {
        return GateDecision::Fail(reason.to_string());
    }

    if inputs.changes_requested {
        return GateDecision::Fail(CHANGES_REQUESTED.to_string());
    }

    GateDecision::Pass
}

fn evaluate_required_checks(inputs: &AutonomousGateInputs) -> GateDecision {
    let required_checks = match &inputs.branch_protection {
        gwt_git::branch_protection::BranchProtectionStatus::Verified { required_checks }
            if !required_checks.is_empty() =>
        {
            required_checks
        }
        _ => {
            return GateDecision::Fail("base-branch protection is not verified".to_string());
        }
    };

    let passed_checks = match &inputs.ci {
        CiOutcome::Success { passed_checks } if !passed_checks.is_empty() => passed_checks,
        CiOutcome::Success { .. } => {
            return GateDecision::Fail("CI reported success with no checks (vacuous)".to_string());
        }
        CiOutcome::Pending => return GateDecision::Fail("CI is still pending".to_string()),
        CiOutcome::Failed => return GateDecision::Fail("CI failed".to_string()),
        CiOutcome::Vacuous => {
            return GateDecision::Fail("CI ran no required checks (vacuous)".to_string());
        }
    };

    // Every branch-protection-required check must have actually passed.
    if let Some(missing) = required_checks
        .iter()
        .find(|required| !passed_checks.iter().any(|passed| passed == *required))
    {
        return GateDecision::Fail(format!("required check {missing} did not pass"));
    }

    GateDecision::Pass
}

/// Issue #7810 AC-2: every gate input that keeps the gate closed, named so
/// the log and `issue.monitor.status` say why nothing was merged. Empty when
/// the gate passes. `base_branch` is the branch whose protection was applied.
pub fn closed_gate_inputs(
    inputs: &AutonomousGateInputs,
    rollup_json: &str,
    base_branch: &str,
) -> Vec<String> {
    use crate::scheduler_review::ReviewGateOutcome;

    let mut closed = Vec::new();
    match &inputs.branch_protection {
        gwt_git::branch_protection::BranchProtectionStatus::Verified { required_checks }
            if !required_checks.is_empty() =>
        {
            let items: Vec<serde_json::Value> = match serde_json::from_str(rollup_json) {
                Ok(serde_json::Value::Array(items)) => items,
                _ => Vec::new(),
            };
            let unpassed: Vec<String> = required_checks
                .iter()
                .filter_map(|required| match required_check_state(&items, required) {
                    Some(CiItemState::Success) => None,
                    Some(CiItemState::Failed) => Some(format!("{required} (failed)")),
                    Some(CiItemState::Pending) => Some(format!("{required} (pending)")),
                    None => Some(format!("{required} (not reported)")),
                })
                .collect();
            if !unpassed.is_empty() {
                closed.push(format!(
                    "ci: required checks of {base_branch} not passed: {}",
                    unpassed.join(", ")
                ));
            }
        }
        _ => closed.push(format!(
            "branch protection: {base_branch} has no verified required checks"
        )),
    }
    if inputs.review != ReviewGateOutcome::Pass {
        closed.push("review: the independent review did not pass".to_string());
    }
    if inputs.changes_requested {
        closed.push(format!("review: {CHANGES_REQUESTED}"));
    }
    if !inputs.acceptance_unchanged {
        closed.push("acceptance: criteria changed after launch".to_string());
    }
    if inputs.reviewed_sha.is_empty() || inputs.reviewed_sha != inputs.head_sha {
        closed.push(format!(
            "sha: reviewed {:?} is not the head {:?}",
            inputs.reviewed_sha, inputs.head_sha
        ));
    }
    if let Some(reason) = unmergeable_reason(inputs.mergeability) {
        closed.push(format!("mergeability: {reason}"));
    }
    closed
}

/// Issue #4726: why GitHub will not merge a PR in this state, if it will not.
/// `Unknown` is not a refusal: GitHub is still computing, and the Delivering
/// merge-watch re-reads it every scan.
pub fn unmergeable_reason(
    mergeability: gwt_git::pr_status::PrMergeability,
) -> Option<&'static str> {
    use gwt_git::pr_status::PrMergeability;
    match mergeability {
        PrMergeability::Conflicting => Some("PR has merge conflicts with its base branch"),
        PrMergeability::Behind => Some("PR branch is behind its base branch"),
        PrMergeability::Mergeable | PrMergeability::Unknown => None,
    }
}

/// Classify a `gh pr view --json statusCheckRollup` body against the set of
/// `required_checks` into a [`CiOutcome`] (SPEC #3200 T-073/FR-009). Fail-closed:
///
/// - empty `required_checks` ⇒ `Vacuous` (nothing actually gates),
/// - several items for one required check ⇒ the worst of them counts,
/// - any required check absent or not COMPLETED ⇒ `Pending`,
/// - any required check COMPLETED with a non-success conclusion ⇒ `Failed`,
/// - an unparseable rollup ⇒ `Pending` (never a pass),
/// - only every required check COMPLETED + success ⇒ `Success`.
pub fn classify_ci_rollup(rollup_json: &str, required_checks: &[String]) -> CiOutcome {
    if required_checks.is_empty() {
        return CiOutcome::Vacuous;
    }
    let items: Vec<serde_json::Value> = match serde_json::from_str(rollup_json) {
        Ok(serde_json::Value::Array(items)) => items,
        _ => return CiOutcome::Pending,
    };

    let mut passed = Vec::new();
    for required in required_checks {
        match required_check_state(&items, required) {
            Some(CiItemState::Success) => passed.push(required.clone()),
            Some(CiItemState::Failed) => return CiOutcome::Failed,
            // Not reported yet ⇒ still pending.
            Some(CiItemState::Pending) | None => return CiOutcome::Pending,
        }
    }
    CiOutcome::Success {
        passed_checks: passed,
    }
}

enum CiItemState {
    Success,
    Failed,
    Pending,
}

/// The state of one required check across every rollup item with its name.
/// GitHub can report several runs of one check for a head, in any order, so a
/// single failed or unfinished run keeps the check from passing. `None` when
/// the check has not been reported.
fn required_check_state(items: &[serde_json::Value], required: &str) -> Option<CiItemState> {
    let mut state = None;
    for item in items
        .iter()
        .filter(|item| ci_item_name(item) == Some(required))
    {
        match ci_item_state(item) {
            CiItemState::Failed => return Some(CiItemState::Failed),
            CiItemState::Pending => state = Some(CiItemState::Pending),
            CiItemState::Success => {
                state.get_or_insert(CiItemState::Success);
            }
        }
    }
    state
}

/// Where GitHub shows the result of each required check that failed, by the
/// name of the check (task-conversation-screen FR-081). A check that names no
/// `https` page is left out.
pub fn failed_check_links(
    branch_protection: &gwt_git::branch_protection::BranchProtectionStatus,
    rollup_json: &str,
) -> std::collections::BTreeMap<String, String> {
    let gwt_git::branch_protection::BranchProtectionStatus::Verified { required_checks } =
        branch_protection
    else {
        return Default::default();
    };
    let items: Vec<serde_json::Value> = serde_json::from_str(rollup_json).unwrap_or_default();
    items
        .iter()
        .filter(|item| matches!(ci_item_state(item), CiItemState::Failed))
        .filter_map(|item| {
            let name = ci_item_name(item)
                .filter(|name| required_checks.iter().any(|required| required == name))?;
            let page = ["detailsUrl", "targetUrl"]
                .iter()
                .find_map(|field| item.get(field).and_then(serde_json::Value::as_str))
                .filter(|page| page.starts_with("https://"))?;
            Some((name.to_string(), page.to_string()))
        })
        .collect()
}

/// The check name for a rollup item: `name` for a CheckRun, `context` for a
/// legacy StatusContext.
fn ci_item_name(item: &serde_json::Value) -> Option<&str> {
    item.get("name")
        .and_then(serde_json::Value::as_str)
        .or_else(|| item.get("context").and_then(serde_json::Value::as_str))
}

/// Normalize a rollup item to success / failed / pending. A CheckRun is success
/// only when `status == COMPLETED` and `conclusion` is a success variant; a
/// StatusContext is success only when `state == SUCCESS`. Anything still running
/// is pending; any completed non-success is failed.
fn ci_item_state(item: &serde_json::Value) -> CiItemState {
    // Legacy StatusContext: a `state` field carries the whole verdict.
    if let Some(state) = item.get("state").and_then(serde_json::Value::as_str) {
        return match state.to_ascii_uppercase().as_str() {
            "SUCCESS" => CiItemState::Success,
            "PENDING" | "EXPECTED" => CiItemState::Pending,
            _ => CiItemState::Failed,
        };
    }
    // CheckRun: gate on status first, then conclusion.
    let status = item
        .get("status")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_ascii_uppercase();
    if status != "COMPLETED" {
        return CiItemState::Pending;
    }
    match item
        .get("conclusion")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_ascii_uppercase()
        .as_str()
    {
        "SUCCESS" | "NEUTRAL" | "SKIPPED" => CiItemState::Success,
        _ => CiItemState::Failed,
    }
}

/// The monitor action implied by a strong-gate evaluation (SPEC #3200 T-086).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateAction {
    /// Gate passed — authorize the autonomous merge through Deliver.
    Deliver,
    /// CI is still running — re-check on the next scan. Consumes NO attempt
    /// (waiting is not a failure).
    WaitForCi,
    /// Refresh a stale review, changed acceptance criteria, or branch base.
    Remediate(String),
    /// Ask the PM to steer an environment hold or failed work product.
    /// Keep reviewing without launching a new implementation attempt.
    Hold(String),
}

pub(crate) const FAILED_CHECK_STEERING: &str =
    "CI failed or independent review rejected — PM decision required";

/// How a closed gate names a PR a reviewer returned.
pub(crate) const CHANGES_REQUESTED: &str = "changes requested on GitHub";

/// What a delivered PR waits for when only a person's approval is missing.
pub(crate) const APPROVAL_REQUIRED: &str = "approval: required on GitHub";

pub(crate) const CHANGES_REQUESTED_STEERING: &str =
    "A reviewer asked for changes on GitHub. Have the comments addressed and the review updated there. Turn auto-merge on again once it is approved.";

/// What the PM is asked once the reviewer who returned a PR agrees. gwt turned
/// the auto-merge off when the PR came back, and does not turn it on itself.
pub(crate) const REVIEWER_AGREED_STEERING: &str =
    "The reviewer who asked for changes on GitHub agreed. Turn auto-merge on again if it is off.";

/// Whether passing the gate answers this request to the PM.
pub(crate) fn is_gate_steering(reason: &str) -> bool {
    [FAILED_CHECK_STEERING, CHANGES_REQUESTED_STEERING].contains(&reason)
}

/// Route a strong-gate evaluation to the monitor action (SPEC #3200 T-086).
///
/// - all conditions hold ⇒ [`GateAction::Deliver`];
/// - branch protection not verifiable ⇒ [`GateAction::Hold`] (repo settings
///   are not agent-fixable; Issue #3944 keeps it out of `needs_human`);
/// - acceptance criteria changed after launch ⇒ [`GateAction::Remediate`] (a
///   fresh attempt implements the moved spec against a new snapshot);
/// - HEAD advanced past the reviewed SHA ⇒ [`GateAction::Remediate`] (re-review
///   the new SHA, bounded by attempts);
/// - PR conflicting or behind its base ⇒ [`GateAction::Remediate`] (Issue #4726:
///   an armed auto-merge would sit on it forever; a fresh attempt updates it);
/// - a reviewer asked for changes on GitHub ⇒ [`GateAction::Hold`] (only that
///   reviewer can withdraw it; a new attempt could not open the gate);
/// - review passed and CI still pending ⇒ [`GateAction::WaitForCi`] (no attempt consumed);
/// - CI failed or review rejected ⇒ [`GateAction::Hold`] (PM decides how to proceed).
pub fn route_autonomous_gate(inputs: &AutonomousGateInputs) -> GateAction {
    if evaluate_autonomous_gate(inputs) == GateDecision::Pass {
        return GateAction::Deliver;
    }
    if !inputs.branch_protection.is_verified() {
        return GateAction::Hold("base-branch branch protection is not verified".to_string());
    }
    if !inputs.acceptance_unchanged {
        return GateAction::Remediate(
            "acceptance criteria changed after launch — relaunch against the new criteria"
                .to_string(),
        );
    }
    if inputs.reviewed_sha.is_empty() || inputs.reviewed_sha != inputs.head_sha {
        return GateAction::Remediate(
            "HEAD advanced past the reviewed SHA — re-review".to_string(),
        );
    }
    if let Some(reason) = unmergeable_reason(inputs.mergeability) {
        return GateAction::Remediate(format!("{reason} — update the branch"));
    }
    if inputs.changes_requested && inputs.review == crate::scheduler_review::ReviewGateOutcome::Pass
    {
        return GateAction::Hold(CHANGES_REQUESTED_STEERING.to_string());
    }
    if matches!(inputs.ci, CiOutcome::Pending)
        && inputs.review == crate::scheduler_review::ReviewGateOutcome::Pass
    {
        return GateAction::WaitForCi;
    }
    if inputs.review == crate::scheduler_review::ReviewGateOutcome::Findings
        && evaluate_required_checks(inputs) == GateDecision::Pass
    {
        return GateAction::Remediate(
            "Independent review found defects outside the acceptance criteria".into(),
        );
    }
    GateAction::Hold(FAILED_CHECK_STEERING.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issue_7954_review_required_ids_exclude_external_verification() {
        let c = classify_acceptance_criteria(
            "## Acceptance Criteria\n- [ ] AC-1: implement\n- [ ] AC-2: PM checks main [main-verification]\n- [ ] AC-3: Windows (host-verification)\n- [ ] AC-4: release [release-verification]\n- [ ] AC-5: observe (measurement)\n",
        );
        assert_eq!(c.snapshot().review_required_ids(), ["AC-1", "AC-5"]);
        assert_eq!(
            c.snapshot().external_verification_ids(),
            ["AC-2", "AC-3", "AC-4"]
        );
    }

    #[test]
    fn issue_7536_only_explicit_external_verification_can_wait() {
        let source = "## Acceptance Criteria\n- [x] AC-1: implement\n- [ ] AC-2: PM checks main [main-verification]\n- [ ] AC-3: owner checks Windows (host-verification)\n- [ ] AC-4: observe release [release-verification]\n- [ ] AC-5: observe results (measurement)\n";
        assert!(classify_acceptance_criteria(source).only_external_verification_remaining());
        for replacement in ["implement remaining work", "check main after release"] {
            let changed = source.replace("PM checks main [main-verification]", replacement);
            assert!(!classify_acceptance_criteria(&changed).only_external_verification_remaining());
        }
        let duplicate = "## Acceptance Criteria\n- [x] AC-1: [release-verification] check release\n- [ ] AC-1: implement\n";
        assert!(!classify_acceptance_criteria(duplicate).only_external_verification_remaining());
        assert!(!classify_acceptance_criteria(
            "## Acceptance Criteria\n- [ ] AC-1: (measurement) observe\n"
        )
        .only_external_verification_remaining());
    }

    /// issue-completion-settlement FR-033: no agent can finish what only the
    /// owner judges, so it waits for the owner instead of starting again.
    #[test]
    fn what_only_the_owner_judges_waits_like_an_external_check() {
        let waits = |rest: &str| {
            classify_acceptance_criteria(&format!(
                "## Acceptance Criteria\n- [x] AC-1: implement\n{rest}"
            ))
            .only_external_verification_remaining()
        };
        assert!(waits("- [ ] AC-2: The list reads well (visual)\n"));
        assert!(waits(
            "- [ ] AC-2: simple enough [owner]\n- [ ] AC-3: less CPU (measurement)\n"
        ));
        assert!(!waits("- [ ] AC-2: blue (visual)\n- [ ] AC-3: saves\n"));
        assert!(!waits("- [ ] AC-2: the owner sees the visual change\n"));
    }

    #[test]
    fn a_criterion_says_who_checks_it_and_reads_without_the_tag() {
        for (text, checker, words) in [
            ("Reads well (visual)", CriterionChecker::User, "Reads well"),
            ("[Owner] 使いやすい", CriterionChecker::User, "使いやすい"),
            (
                "On (main-verification) time",
                CriterionChecker::MainBranch,
                "On time",
            ),
            (
                "Ships [release-verification]",
                CriterionChecker::Release,
                "Ships",
            ),
            (
                "Opens (host-verification)",
                CriterionChecker::OtherComputer,
                "Opens",
            ),
            (
                "Less CPU (measurement)",
                CriterionChecker::Measurement,
                "Less CPU",
            ),
            (
                "Saves (twice)",
                CriterionChecker::ProjectManager,
                "Saves (twice)",
            ),
        ] {
            assert_eq!(criterion_checker(text), checker, "{text}");
            assert_eq!(criterion_words(text), words);
        }
    }

    #[test]
    fn issue_6994_duplicate_ids_cannot_borrow_a_measurement_tag() {
        let criteria = classify_acceptance_criteria(
            "## Acceptance Criteria\n- [x] AC-1: (measurement) observe results\n- [ ] AC-1: implement the fix\n",
        );
        assert!(!criteria.only_measurement_remaining());
    }

    #[test]
    fn register_spec_body_template_is_autonomy_eligible() {
        // Issue #3873 AC-4: writing a SPEC exactly as the canonical template
        // dictates must already satisfy the Monitor's eligibility classifier.
        // The template used to lack `## 受け入れ基準`, so every template-shaped
        // SPEC fell to needs_human.
        let template =
            include_str!("../../../.claude/skills/gwt-register-issue/references/body-template.md");
        let c = classify_acceptance_criteria(template);
        assert!(
            c.machine_checkable,
            "body-template.md must carry a `## 受け入れ基準` block with `- [ ] AC-N:` items"
        );
        assert!(c.ids.iter().any(|id| id == "AC-1"), "ids = {:?}", c.ids);
    }

    #[test]
    fn well_formed_block_is_machine_checkable() {
        let body = "## Background\nsome text\n\n## Acceptance Criteria\n- [ ] AC-1: the API returns 200\n- [ ] AC-2: the list is sorted\n\n## Notes\n";
        let c = classify_acceptance_criteria(body);
        assert!(c.machine_checkable);
        assert_eq!(c.ids, vec!["AC-1", "AC-2"]);
        assert!(!c.visual_surface);
    }

    #[test]
    fn japanese_heading_and_visual_tag_detected() {
        let body = "## 受け入れ基準\n- [ ] AC-1: ボタンが表示される (visual)\n- [x] AC-2: 値が保存される\n";
        let c = classify_acceptance_criteria(body);
        assert!(c.machine_checkable);
        assert_eq!(c.ids, vec!["AC-1", "AC-2"]);
        assert!(c.visual_surface, "(visual) tag marks a visual surface");
    }

    #[test]
    fn unchecked_criteria_are_reported_by_id() {
        // Issue #3917 AC-2: the merged-Issue close gate needs the checkbox
        // state, which `ids` deliberately discards for snapshot comparison.
        let body = "## Acceptance Criteria\n- [x] AC-1: done\n- [ ] AC-2: pending\n- [X] AC-3: done upper\n";
        let c = classify_acceptance_criteria(body);
        assert_eq!(c.ids, vec!["AC-1", "AC-2", "AC-3"]);
        assert_eq!(c.unchecked, vec!["AC-2"]);
        assert!(!c.all_checked());

        let done = classify_acceptance_criteria("## Acceptance Criteria\n- [x] AC-1: done\n");
        assert!(done.unchecked.is_empty());
        assert!(done.all_checked());

        let missing = classify_acceptance_criteria("no block");
        assert!(
            !missing.all_checked(),
            "a missing block is never vacuously complete"
        );
        // A bare item without any checkbox is not evidence of completion.
        let bare = classify_acceptance_criteria("## Acceptance Criteria\n- AC-1: no box\n");
        assert_eq!(bare.unchecked, vec!["AC-1"]);
        assert!(!bare.all_checked());
    }

    #[test]
    fn missing_block_is_not_machine_checkable() {
        let body = "Just a free-text issue describing a bug with no structured criteria.";
        let c = classify_acceptance_criteria(body);
        assert!(!c.machine_checkable);
        assert!(c.ids.is_empty());
    }

    #[test]
    fn plain_bullets_without_checkboxes_are_not_criteria() {
        // Issue #3930 AC-2: heading present but nothing under it is a
        // checklist item — the defect names the empty block, not a vague
        // "no block".
        let body = "## Acceptance Criteria\n- it should work\n- AC- : empty id\n";
        let c = classify_acceptance_criteria(body);
        assert!(!c.machine_checkable, "no checklist item under the heading");
        assert!(c.ids.is_empty());
        assert_eq!(
            c.defect,
            Some(AcceptanceDefect::NoChecklistItems {
                heading: "Acceptance Criteria".to_string()
            })
        );
        let reason = c.rejection_reason().expect("a defect carries a reason");
        assert!(
            reason.contains("`## Acceptance Criteria`") && reason.contains("- [ ]"),
            "reason must name the heading and the missing checklist shape: {reason}"
        );
    }

    #[test]
    fn missing_heading_defect_names_every_accepted_heading() {
        // Issue #3930 AC-2: a body with no recognized heading is told which
        // headings are scanned (and that 成功基準 is not).
        let c = classify_acceptance_criteria("## 成功基準\n- [ ] AC-1: wrong heading\n");
        assert!(!c.machine_checkable);
        assert_eq!(c.defect, Some(AcceptanceDefect::MissingHeading));
        let reason = c.rejection_reason().expect("a defect carries a reason");
        for needle in [
            "`## 受け入れ基準`",
            "`## 受け入れ条件`",
            "`## Acceptance Criteria`",
            "`## 成功基準` is not scanned",
            "- [ ] AC-1:",
        ] {
            assert!(reason.contains(needle), "missing {needle:?} in: {reason}");
        }
    }

    #[test]
    fn machine_checkable_criteria_carry_no_defect() {
        let c = classify_acceptance_criteria("## 受け入れ基準\n- [ ] AC-1: x\n");
        assert!(c.machine_checkable);
        assert_eq!(c.defect, None);
        assert_eq!(c.rejection_reason(), None);
    }

    #[test]
    fn japanese_conditions_heading_is_recognized() {
        // Issue #3930 AC-3: 23 of the 25 quarantined Issues in #3736 use
        // `## 受け入れ条件`.
        let body = "## 受け入れ条件\n- [ ] AC-1: 設定が保存される\n";
        let c = classify_acceptance_criteria(body);
        assert!(c.machine_checkable, "受け入れ条件 must open the block");
        assert_eq!(c.ids, vec!["AC-1"]);
    }

    #[test]
    fn japanese_headings_without_okurigana_are_recognized() {
        // Issue #7359 (feedback #6565): an ordinary Issue wrote its three
        // Japanese checkbox criteria under `## 受入条件`. The okurigana-less
        // spelling opened no block, so the independent review was dispatched
        // with zero required criteria and parked the Issue as needs_human.
        for heading in ["受入条件", "受入基準", "受入れ条件", "受け入れ条件"] {
            let body = format!(
                "## {heading}\n\
                 - [ ] 設定が保存される\n\
                 - [ ] 一覧が更新される\n\
                 - [ ] エラーが表示されない\n"
            );
            let c = classify_acceptance_criteria(&body);
            assert!(c.machine_checkable, "`## {heading}` must open the block");
            assert_eq!(c.ids, vec!["AC-1", "AC-2", "AC-3"], "{heading}");
            assert_eq!(c.rejection_reason(), None, "{heading}");
        }
    }

    #[test]
    fn unprefixed_checkboxes_get_positional_ids() {
        // Issue #3930 AC-5: a checklist whose items lack the `AC-N:` prefix is
        // still a machine-checkable block — ids are assigned by position so
        // the review verdict and the launch snapshot have stable handles.
        let body = "## 受け入れ条件\n\
                    - [ ] 設定が保存される\n\
                    - [x] 一覧がソートされる (visual)\n\
                    - AC- : a malformed id is still a checkbox-less bullet\n\
                    * [ ] star bullets count too\n";
        let c = classify_acceptance_criteria(body);
        assert!(c.machine_checkable);
        assert_eq!(c.ids, vec!["AC-1", "AC-2", "AC-3"]);
        assert!(
            c.visual_surface,
            "(visual) on an unprefixed item still counts"
        );
        assert_eq!(c.defect, None);
    }

    #[test]
    fn explicit_ids_win_over_unprefixed_items_in_the_same_text() {
        // A block that already carries explicit ids keeps exactly those ids:
        // launch-time snapshots of Issues that passed before #3930 must not
        // drift because a note-style checkbox sits next to the criteria.
        let body = "## Acceptance Criteria\n\
                    - [ ] AC-1: real\n\
                    - [ ] a sub-note without an id\n\
                    - [ ] AC-3: also real\n";
        let c = classify_acceptance_criteria(body);
        assert_eq!(c.ids, vec!["AC-1", "AC-3"]);
        // Issue #5126: preserving snapshot IDs must not hide unchecked work.
        let mixed = classify_acceptance_criteria(
            "## Acceptance Criteria\n- [x] AC-1: done\n- [ ] remaining check\n",
        );
        assert_eq!(mixed.ids, vec!["AC-1"]);
        assert_eq!(mixed.unchecked, vec!["remaining check"]);
        assert!(!mixed.all_checked());
    }

    #[test]
    fn artifact_section_markers_close_the_block() {
        // Issue #3930: with positional ids, a `tasks` section that follows the
        // spec section without a markdown heading must not be counted.
        let body = "## 受け入れ基準\n- [ ] first\n<!-- artifact:spec END -->\n\n\
                    <!-- artifact:tasks BEGIN -->\n- [ ] T-001\n<!-- artifact:tasks END -->\n";
        let c = classify_acceptance_criteria(body);
        assert_eq!(c.ids, vec!["AC-1"], "T-001 is a task, not a criterion");
    }

    #[test]
    fn issue_3836_ac_items_only_in_tasks_section_name_the_misplacement() {
        // SPEC #3836 AC-12: `AC-N:` items written in the `tasks` section stay
        // non-criteria, but the rejection reason must say where they went.
        let body = "<!-- artifact:spec BEGIN -->\n## Summary\ntext\n<!-- artifact:spec END -->\n\
                    <!-- artifact:tasks BEGIN -->\n## Phase 1\n- [ ] T-001 do it\n\
                    - [ ] AC-1: criterion in the wrong place\n<!-- artifact:tasks END -->\n";
        let c = classify_acceptance_criteria(body);
        assert!(!c.machine_checkable, "tasks-only criteria are not accepted");
        assert_eq!(c.defect, Some(AcceptanceDefect::MisplacedInTasks));
        let reason = c.rejection_reason().expect("a defect carries a reason");
        assert!(reason.contains("`tasks`"), "{reason}");
        assert!(reason.contains("`spec`"), "{reason}");
        assert!(!crate::scheduler::is_legacy_acceptance_failure(&reason));
    }

    #[test]
    fn issue_3836_ac_items_outside_tasks_keep_the_missing_heading_defect() {
        // SPEC #3836 AC-6: only the `tasks` placement changes the reason.
        let c = classify_acceptance_criteria("## Notes\n- [ ] AC-1: no heading\n");
        assert_eq!(c.defect, Some(AcceptanceDefect::MissingHeading));
        let after_tasks = classify_acceptance_criteria(
            "<!-- artifact:tasks BEGIN -->\n- [ ] T-001\n<!-- artifact:tasks END -->\n\
             ## Notes\n- [ ] AC-1: after the tasks section\n",
        );
        assert_eq!(after_tasks.defect, Some(AcceptanceDefect::MissingHeading));
    }

    #[test]
    fn readiness_matrix_prefix_by_heading() {
        // Issue #3930 AC-7 (text dimension): `AC-N:` present / absent ×
        // English / Japanese heading. Every cell is machine-checkable; the
        // body-vs-spec-comment dimension lives in scheduler_worker tests.
        for (heading, prefixed, want_ids) in [
            ("Acceptance Criteria", true, vec!["AC-7", "AC-8"]),
            ("Acceptance Criteria", false, vec!["AC-1", "AC-2"]),
            ("受け入れ基準", true, vec!["AC-7", "AC-8"]),
            ("受け入れ基準", false, vec!["AC-1", "AC-2"]),
            ("受け入れ条件", true, vec!["AC-7", "AC-8"]),
            ("受け入れ条件", false, vec!["AC-1", "AC-2"]),
        ] {
            let items = if prefixed {
                "- [ ] AC-7: first\n- [ ] AC-8: second\n"
            } else {
                "- [ ] first\n- [ ] second\n"
            };
            let body = format!("## Summary\ntext\n\n## {heading}\n{items}\n## Notes\n");
            let c = classify_acceptance_criteria(&body);
            assert!(
                c.machine_checkable,
                "heading={heading} prefixed={prefixed} must be machine-checkable"
            );
            assert_eq!(c.ids, want_ids, "heading={heading} prefixed={prefixed}");
        }
    }

    #[test]
    fn parsing_stops_at_next_heading() {
        let body = "## Acceptance Criteria\n- [ ] AC-1: real\n## Out of Scope\n- [ ] AC-9: not a criterion\n";
        let c = classify_acceptance_criteria(body);
        assert_eq!(
            c.ids,
            vec!["AC-1"],
            "AC-9 under a later heading is excluded"
        );
    }

    #[test]
    fn criteria_grouped_under_lower_headings_are_read() {
        let body = "## 受け入れ基準\n### 画面\n- [ ] AC-1: 一覧が出る (visual)\n\
                    #### 細部\n- [x] AC-2: 並び順\n### 保存\n- [ ] AC-3: 残る\n\
                    ## 補足\n### 受け入れ基準の補足\n- [ ] AC-9: 条件ではない\n";
        let c = classify_acceptance_criteria(body);
        assert_eq!(c.ids, vec!["AC-1", "AC-2", "AC-3"]);
        assert_eq!(c.unchecked, vec!["AC-1", "AC-3"]);
        assert!(c.visual_surface);

        // The block is as deep as its own heading.
        let nested = classify_acceptance_criteria(
            "## Spec\n### Acceptance Criteria\n#### Saving\n- [ ] first\n### Notes\n- [ ] other\n",
        );
        assert_eq!(nested.ids, vec!["AC-1"]);

        // A lower heading alone is no criterion.
        let empty = classify_acceptance_criteria("## Acceptance Criteria\n### Saving\ntext\n");
        assert_eq!(
            empty.defect,
            Some(AcceptanceDefect::NoChecklistItems {
                heading: "Acceptance Criteria".into()
            })
        );
        let tasks = classify_acceptance_criteria(
            "<!-- artifact:tasks BEGIN -->\n## Acceptance Criteria\n### Phase 1\n- [ ] AC-1: x\n<!-- artifact:tasks END -->\n",
        );
        assert_eq!(tasks.defect, Some(AcceptanceDefect::MisplacedInTasks));
    }

    #[test]
    fn snapshot_captures_ids_and_visual_flag() {
        let body = "## Acceptance Criteria\n- [ ] AC-1: x\n- [ ] AC-2: y (visual)\n";
        let snapshot = classify_acceptance_criteria(body).snapshot();
        assert_eq!(snapshot.ids, vec!["AC-1", "AC-2"]);
        assert_eq!(
            snapshot.criterion_texts,
            Some(vec![
                ("AC-1".to_string(), "x".to_string()),
                ("AC-2".to_string(), "y (visual)".to_string()),
            ])
        );
        assert!(snapshot.visual_surface);
    }

    #[test]
    fn snapshot_matches_identical_criteria() {
        let body = "## Acceptance Criteria\n- [ ] AC-1: x\n- [ ] AC-2: y\n";
        let snapshot = classify_acceptance_criteria(body).snapshot();
        // Re-classifying the same body yields criteria the snapshot accepts.
        assert!(snapshot.matches(&classify_acceptance_criteria(body)));
        assert!(
            snapshot.matches(&classify_acceptance_criteria(&body.replace("[ ]", "[x]"))),
            "checking criteria must not change their identity"
        );
    }

    #[test]
    fn snapshot_rejects_post_launch_criteria_drift() {
        // A snapshot taken at launch must FAIL CLOSED when the Issue body's
        // criteria are later edited (added / removed / visual-tag changed),
        // so a post-launch tamper cannot pass the autonomous gate (FR-014).
        let at_launch =
            classify_acceptance_criteria("## Acceptance Criteria\n- [ ] AC-1: x\n").snapshot();
        let added = classify_acceptance_criteria(
            "## Acceptance Criteria\n- [ ] AC-1: x\n- [ ] AC-2: new\n",
        );
        assert!(!at_launch.matches(&added), "added criterion must not match");
        let removed =
            classify_acceptance_criteria("## Acceptance Criteria\n- [ ] AC-9: different\n");
        assert!(!at_launch.matches(&removed), "changed id must not match");
        let edited =
            classify_acceptance_criteria("## Acceptance Criteria\n- [ ] AC-1: different\n");
        assert!(!at_launch.matches(&edited), "changed text must not match");
        let visual =
            classify_acceptance_criteria("## Acceptance Criteria\n- [ ] AC-1: x (visual)\n");
        assert!(
            !at_launch.matches(&visual),
            "visual-surface change must not match"
        );
    }

    #[test]
    fn snapshot_order_independent_for_ids() {
        // The same set of criterion ids in a different order is still a match;
        // ordering is not semantically meaningful, the id set is.
        let a =
            classify_acceptance_criteria("## Acceptance Criteria\n- [ ] AC-1: x\n- [ ] AC-2: y\n")
                .snapshot();
        let b =
            classify_acceptance_criteria("## Acceptance Criteria\n- [ ] AC-2: y\n- [ ] AC-1: x\n");
        assert!(a.matches(&b), "id set equality is order-independent");
    }

    #[test]
    fn legacy_snapshot_requires_fresh_criteria() {
        let current = classify_acceptance_criteria("## Acceptance Criteria\n- [ ] AC-1: x\n");
        let legacy: AcceptanceSnapshot =
            serde_json::from_str(r#"{"ids":["AC-1"],"visual_surface":false}"#).unwrap();
        assert!(
            !legacy.matches(&current),
            "unknown legacy text must not authorize matching current criteria"
        );

        let fresh = current.snapshot();
        let roundtrip: AcceptanceSnapshot =
            serde_json::from_str(&serde_json::to_string(&fresh).unwrap()).unwrap();
        assert!(roundtrip.matches(&current), "a fresh snapshot must recover");
    }

    mod gate {
        use super::super::*;
        use crate::scheduler_review::ReviewGateOutcome;
        use gwt_git::branch_protection::BranchProtectionStatus;

        fn verified() -> BranchProtectionStatus {
            BranchProtectionStatus::Verified {
                required_checks: vec!["build".to_string(), "test".to_string()],
            }
        }

        fn real_ci() -> CiOutcome {
            CiOutcome::Success {
                passed_checks: vec!["build".to_string(), "test".to_string()],
            }
        }

        fn all_pass_inputs() -> AutonomousGateInputs {
            AutonomousGateInputs {
                branch_protection: verified(),
                ci: real_ci(),
                review: ReviewGateOutcome::Pass,
                acceptance_unchanged: true,
                reviewed_sha: "abc123".to_string(),
                head_sha: "abc123".to_string(),
                mergeability: gwt_git::pr_status::PrMergeability::Mergeable,
                changes_requested: false,
            }
        }

        /// pr-management AC-008: gwt's own review and green checks do not
        /// outvote a reviewer who returned the PR on GitHub.
        #[test]
        fn a_pr_returned_on_github_is_held_until_the_reviewer_agrees() {
            for ci in [real_ci(), CiOutcome::Pending, CiOutcome::Failed] {
                let inputs = AutonomousGateInputs {
                    ci,
                    changes_requested: true,
                    ..all_pass_inputs()
                };
                assert!(matches!(
                    evaluate_autonomous_gate(&inputs),
                    GateDecision::Fail(_)
                ));
                assert_eq!(
                    route_autonomous_gate(&inputs),
                    GateAction::Hold(CHANGES_REQUESTED_STEERING.to_string())
                );
                assert!(closed_gate_inputs(&inputs, "[]", "develop")
                    .contains(&"review: changes requested on GitHub".to_string()));
            }
            // A new head is reviewed first, and defects gwt found itself are
            // still an attempt's work.
            for inputs in [
                AutonomousGateInputs {
                    changes_requested: true,
                    head_sha: "def456".to_string(),
                    ..all_pass_inputs()
                },
                AutonomousGateInputs {
                    changes_requested: true,
                    review: ReviewGateOutcome::Findings,
                    ..all_pass_inputs()
                },
            ] {
                assert!(matches!(
                    route_autonomous_gate(&inputs),
                    GateAction::Remediate(_)
                ));
            }
            assert!(is_gate_steering(CHANGES_REQUESTED_STEERING));
            assert!(!is_gate_steering("something the PM was asked otherwise"));
        }

        /// Issue #4726 AC-1: CI green and review Pass must not arm an
        /// auto-merge GitHub will never carry out.
        #[test]
        fn conflicting_or_behind_pr_is_never_delivered() {
            use gwt_git::pr_status::PrMergeability;
            for mergeability in [PrMergeability::Conflicting, PrMergeability::Behind] {
                let inputs = AutonomousGateInputs {
                    mergeability,
                    ..all_pass_inputs()
                };
                assert!(
                    matches!(evaluate_autonomous_gate(&inputs), GateDecision::Fail(_)),
                    "{mergeability:?} must fail the gate"
                );
                assert!(
                    matches!(route_autonomous_gate(&inputs), GateAction::Remediate(_)),
                    "{mergeability:?} must route to Remediate"
                );
            }
            let unknown = AutonomousGateInputs {
                mergeability: PrMergeability::Unknown,
                ..all_pass_inputs()
            };
            assert_eq!(route_autonomous_gate(&unknown), GateAction::Deliver);
        }

        #[test]
        fn all_conditions_pass_yields_pass() {
            assert_eq!(
                evaluate_autonomous_gate(&all_pass_inputs()),
                GateDecision::Pass
            );
        }

        fn req(ids: &[&str]) -> Vec<String> {
            ids.iter().map(|s| s.to_string()).collect()
        }

        #[test]
        fn ci_rollup_all_required_success_is_success() {
            let rollup = r#"[
                {"__typename":"CheckRun","name":"build","status":"COMPLETED","conclusion":"SUCCESS"},
                {"__typename":"StatusContext","context":"test","state":"SUCCESS"}
            ]"#;
            assert_eq!(
                classify_ci_rollup(rollup, &req(&["build", "test"])),
                CiOutcome::Success {
                    passed_checks: req(&["build", "test"])
                }
            );
        }

        #[test]
        fn ci_rollup_pending_required_check_is_pending() {
            let rollup = r#"[
                {"__typename":"CheckRun","name":"build","status":"COMPLETED","conclusion":"SUCCESS"},
                {"__typename":"CheckRun","name":"test","status":"IN_PROGRESS","conclusion":null}
            ]"#;
            assert_eq!(
                classify_ci_rollup(rollup, &req(&["build", "test"])),
                CiOutcome::Pending
            );
        }

        #[test]
        fn ci_rollup_failed_required_check_is_failed() {
            let rollup = r#"[
                {"__typename":"CheckRun","name":"build","status":"COMPLETED","conclusion":"FAILURE"}
            ]"#;
            assert_eq!(
                classify_ci_rollup(rollup, &req(&["build"])),
                CiOutcome::Failed
            );
        }

        /// task-conversation-screen FR-081: only a required check that failed
        /// is led to, and only to a web page.
        #[test]
        fn a_failed_required_check_names_the_page_of_its_result() {
            let protection = gwt_git::branch_protection::BranchProtectionStatus::Verified {
                required_checks: req(&["build", "lint", "test", "old"]),
            };
            let run = |name: &str, conclusion: &str, page: &str| {
                serde_json::json!({"__typename": "CheckRun", "name": name, "status": "COMPLETED",
                    "conclusion": conclusion, "detailsUrl": page})
            };
            let rollup = serde_json::json!([
                run("build", "FAILURE", "https://github.com/o/r/actions/runs/1/job/2"),
                run("lint", "SUCCESS", "https://github.com/o/r/actions/runs/1/job/3"),
                run("test", "FAILURE", "javascript:alert(1)"),
                run("optional", "FAILURE", "https://github.com/o/r/actions/runs/1/job/4"),
                {"__typename": "StatusContext", "context": "old", "state": "ERROR",
                    "targetUrl": "https://ci.example.com/5"},
            ])
            .to_string();
            let links: Vec<_> = failed_check_links(&protection, &rollup)
                .into_iter()
                .collect();
            assert_eq!(
                links,
                [
                    (
                        "build".to_string(),
                        "https://github.com/o/r/actions/runs/1/job/2".to_string()
                    ),
                    ("old".to_string(), "https://ci.example.com/5".to_string()),
                ]
            );
            assert!(failed_check_links(&protection, "not json").is_empty());
        }

        /// GitHub returns concurrent runs of one check in no fixed order.
        #[test]
        fn a_required_check_reported_twice_passes_only_when_every_run_passed() {
            let run = |status: &str, conclusion: &str| {
                serde_json::json!({"__typename": "CheckRun", "name": "build",
                    "status": status, "conclusion": conclusion})
            };
            let passed = run("COMPLETED", "SUCCESS");
            for (other, outcome, closed) in [
                (
                    run("COMPLETED", "FAILURE"),
                    CiOutcome::Failed,
                    "build (failed)",
                ),
                (
                    run("IN_PROGRESS", ""),
                    CiOutcome::Pending,
                    "build (pending)",
                ),
            ] {
                for rollup in [
                    serde_json::json!([passed, other]),
                    serde_json::json!([other, passed]),
                ] {
                    let rollup = rollup.to_string();
                    assert_eq!(classify_ci_rollup(&rollup, &req(&["build"])), outcome);
                    let inputs = AutonomousGateInputs {
                        branch_protection: BranchProtectionStatus::Verified {
                            required_checks: req(&["build"]),
                        },
                        ..all_pass_inputs()
                    };
                    let reasons = closed_gate_inputs(&inputs, &rollup, "develop");
                    assert!(
                        reasons.iter().any(|reason| reason.contains(closed)),
                        "{reasons:?}"
                    );
                }
            }
            assert_eq!(
                classify_ci_rollup(
                    &serde_json::json!([passed, passed]).to_string(),
                    &req(&["build"])
                ),
                CiOutcome::Success {
                    passed_checks: req(&["build"])
                }
            );
        }

        #[test]
        fn ci_rollup_missing_required_check_is_pending() {
            // A required check absent from the rollup has not run yet ⇒ pending,
            // never a pass.
            let rollup = r#"[{"__typename":"CheckRun","name":"build","status":"COMPLETED","conclusion":"SUCCESS"}]"#;
            assert_eq!(
                classify_ci_rollup(rollup, &req(&["build", "test"])),
                CiOutcome::Pending
            );
        }

        #[test]
        fn ci_rollup_no_required_checks_is_vacuous() {
            assert_eq!(classify_ci_rollup("[]", &req(&[])), CiOutcome::Vacuous);
        }

        #[test]
        fn ci_rollup_unparseable_fails_closed() {
            // A rollup we cannot read must not be treated as success.
            assert_eq!(
                classify_ci_rollup("not json", &req(&["build"])),
                CiOutcome::Pending
            );
        }

        #[test]
        fn route_all_pass_delivers() {
            assert_eq!(
                route_autonomous_gate(&all_pass_inputs()),
                GateAction::Deliver
            );
        }

        #[test]
        fn route_unverified_protection_holds_without_escalating() {
            // Issue #3944 AC-1: repo settings are not a human decision the
            // agent asked for — the gate holds (no attempt, no merge) and the
            // PM is asked to steer; it is re-evaluated on the next scan.
            let inputs = AutonomousGateInputs {
                branch_protection: BranchProtectionStatus::Absent,
                ..all_pass_inputs()
            };
            match route_autonomous_gate(&inputs) {
                GateAction::Hold(reason) => {
                    assert!(reason.contains("branch protection"), "{reason}")
                }
                other => panic!("expected Hold, got {other:?}"),
            }
        }

        #[test]
        fn route_acceptance_drift_remediates() {
            // Issue #3944 AC-1: a spec edited after launch is implemented by a
            // fresh attempt against the new criteria — an automatic recovery,
            // never a park.
            let inputs = AutonomousGateInputs {
                acceptance_unchanged: false,
                ..all_pass_inputs()
            };
            match route_autonomous_gate(&inputs) {
                GateAction::Remediate(reason) => {
                    assert!(reason.contains("acceptance criteria"), "{reason}")
                }
                other => panic!("expected Remediate, got {other:?}"),
            }
        }

        #[test]
        fn route_head_advance_remediates() {
            // A new commit after review is agent-fixable: re-review the new SHA.
            let inputs = AutonomousGateInputs {
                head_sha: "def456".to_string(),
                ..all_pass_inputs()
            };
            assert!(matches!(
                route_autonomous_gate(&inputs),
                GateAction::Remediate(_)
            ));
        }

        #[test]
        fn route_ci_pending_waits_without_consuming_attempt() {
            let inputs = AutonomousGateInputs {
                ci: CiOutcome::Pending,
                ..all_pass_inputs()
            };
            assert_eq!(route_autonomous_gate(&inputs), GateAction::WaitForCi);
        }

        #[test]
        fn route_ci_failure_and_review_rejection_hold_for_pm() {
            let ci_failed = AutonomousGateInputs {
                ci: CiOutcome::Failed,
                ..all_pass_inputs()
            };
            assert!(matches!(
                route_autonomous_gate(&ci_failed),
                GateAction::Hold(_)
            ));
            let review_rejected = AutonomousGateInputs {
                review: ReviewGateOutcome::Fail("nope".to_string()),
                ..all_pass_inputs()
            };
            assert!(matches!(
                route_autonomous_gate(&review_rejected),
                GateAction::Hold(_)
            ));
            let pending_ci = AutonomousGateInputs {
                ci: CiOutcome::Pending,
                ..review_rejected
            };
            assert!(matches!(
                route_autonomous_gate(&pending_ci),
                GateAction::Hold(_)
            ));
        }

        #[test]
        fn unverified_branch_protection_fails_closed() {
            for bp in [
                BranchProtectionStatus::Absent,
                BranchProtectionStatus::Unreadable("403".to_string()),
                BranchProtectionStatus::Verified {
                    required_checks: vec![],
                },
            ] {
                let inputs = AutonomousGateInputs {
                    branch_protection: bp,
                    ..all_pass_inputs()
                };
                assert!(matches!(
                    evaluate_autonomous_gate(&inputs),
                    GateDecision::Fail(_)
                ));
            }
        }

        #[test]
        fn non_real_ci_fails_closed() {
            for ci in [
                CiOutcome::Pending,
                CiOutcome::Failed,
                CiOutcome::Vacuous,
                CiOutcome::Success {
                    passed_checks: vec![],
                },
            ] {
                let inputs = AutonomousGateInputs {
                    ci,
                    ..all_pass_inputs()
                };
                assert!(matches!(
                    evaluate_autonomous_gate(&inputs),
                    GateDecision::Fail(_)
                ));
            }
        }

        #[test]
        fn ci_missing_a_required_check_fails_closed() {
            // Vacuous-green defense: every branch-protection required check must
            // have actually passed; a missing one is not a real green.
            let inputs = AutonomousGateInputs {
                ci: CiOutcome::Success {
                    passed_checks: vec!["build".to_string()], // "test" missing
                },
                ..all_pass_inputs()
            };
            assert!(matches!(
                evaluate_autonomous_gate(&inputs),
                GateDecision::Fail(_)
            ));
        }

        #[test]
        fn review_not_pass_fails_closed() {
            let inputs = AutonomousGateInputs {
                review: ReviewGateOutcome::Fail("rejected".to_string()),
                ..all_pass_inputs()
            };
            assert!(matches!(
                evaluate_autonomous_gate(&inputs),
                GateDecision::Fail(_)
            ));
        }

        #[test]
        fn acceptance_drift_fails_closed() {
            let inputs = AutonomousGateInputs {
                acceptance_unchanged: false,
                ..all_pass_inputs()
            };
            assert!(matches!(
                evaluate_autonomous_gate(&inputs),
                GateDecision::Fail(_)
            ));
        }

        #[test]
        fn reviewed_sha_mismatch_fails_closed_toctou() {
            // TOCTOU: the merge SHA must be exactly the reviewed SHA. A HEAD
            // advance after review must invalidate the gate.
            let advanced = AutonomousGateInputs {
                head_sha: "def456".to_string(),
                ..all_pass_inputs()
            };
            assert!(matches!(
                evaluate_autonomous_gate(&advanced),
                GateDecision::Fail(_)
            ));
            let empty = AutonomousGateInputs {
                reviewed_sha: String::new(),
                head_sha: String::new(),
                ..all_pass_inputs()
            };
            assert!(
                matches!(evaluate_autonomous_gate(&empty), GateDecision::Fail(_)),
                "empty SHAs never satisfy the binding"
            );
        }
    }
}
