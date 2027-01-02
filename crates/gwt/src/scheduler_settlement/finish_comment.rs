//! FR-037 — one comment tells how a task finished: who finished the work, the
//! merge and what became of the Issue, and what the Project Manager certified.
//! Each step adds its part to the comment of the step before it.
//!
//! gwt keeps what it wrote itself, beside the certification. A comment it has
//! no such record of (an older one, or one that somebody edited) is left as it
//! is, and the next step gets a comment of its own.

use gwt_github::CommentId;

use super::*;

/// What a step says.
#[derive(Debug, Clone)]
pub(crate) enum FinishStep {
    /// The session that did the work says it is done.
    Worked(String),
    /// The merge, and what became of the Issue. `text` starts with the marker
    /// of the delivery.
    Merged {
        delivery: FinishDelivery,
        text: String,
        next: AfterMerge,
    },
    /// Every judgment that stands now, and who signed them.
    Certified {
        text: String,
        signature: Option<String>,
        withdrawn: bool,
    },
    /// The certification closed the Issue after the merge was told.
    Completed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AfterMerge {
    /// The Issue waits for a check or a decision about this delivery.
    Waits,
    /// The next session goes on with the rest.
    GoesOn,
    Closes,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct FinishDelivery {
    pub base: String,
    pub pr_number: u64,
    pub merge_sha: Option<String>,
}

/// Which later steps still belong to the comment.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum Told {
    #[default]
    Open,
    /// The Issue closed. What comes while it stays closed belongs here too.
    Closed,
    /// A later delivery gets its own comment.
    Over,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct FinishComment {
    comment_id: u64,
    #[serde(default)]
    delivery: Option<FinishDelivery>,
    #[serde(default)]
    merged: Option<String>,
    #[serde(default)]
    certified: Option<String>,
    #[serde(default)]
    signature: Option<String>,
    #[serde(default)]
    worked: Option<String>,
    #[serde(default)]
    told: Told,
}

impl FinishComment {
    fn body(&self) -> String {
        let certified = self.certified.as_ref().map(|text| match &self.signature {
            Some(signature) => format!("{}\n\n{}", text.trim_end(), signature.trim()),
            None => text.clone(),
        });
        // The marker of the delivery is the first line of the comment.
        let parts = [&self.merged, &certified, &self.worked];
        let parts = parts.into_iter().flatten().map(|part| part.trim());
        format!("{}\n", parts.collect::<Vec<_>>().join("\n\n"))
    }

    fn prepare_publication(&mut self) -> io::Result<()> {
        for part in [&mut self.merged, &mut self.certified, &mut self.signature, &mut self.worked]
            .into_iter()
            .flatten()
        {
            *part = crate::session_launch::refresh_github_stamp(part)?;
        }
        Ok(())
    }

    fn says_something(&self) -> bool {
        self.merged.is_some() || self.certified.is_some() || self.worked.is_some()
    }

    fn takes(&self, step: &FinishStep, issue: IssueState) -> bool {
        match self.told {
            Told::Open => {}
            Told::Closed if issue == IssueState::Closed => {}
            Told::Closed | Told::Over => return false,
        }
        match step {
            FinishStep::Worked(_) => self.worked.is_none(),
            FinishStep::Merged { delivery, .. } => {
                self.delivery.as_ref().is_none_or(|told| told == delivery)
            }
            FinishStep::Certified { withdrawn, .. } => self.told == Told::Open || !withdrawn,
            FinishStep::Completed => true,
        }
    }

    fn tell(&mut self, step: FinishStep, issue_number: u64) -> io::Result<()> {
        match step {
            FinishStep::Worked(text) => self.worked = Some(text),
            FinishStep::Merged {
                delivery,
                text,
                next,
            } => {
                self.delivery = Some(delivery);
                self.merged = Some(text);
                self.told = match next {
                    AfterMerge::Waits => Told::Open,
                    AfterMerge::GoesOn => Told::Over,
                    AfterMerge::Closes => Told::Closed,
                };
            }
            FinishStep::Certified {
                text, signature, ..
            } => {
                self.certified = Some(text);
                // The check of a merge adds its proof to what somebody signed.
                self.signature = signature.or(self.signature.take());
            }
            FinishStep::Completed => {
                if let Some(delivery) = &self.delivery {
                    self.merged = Some(render_settlement_comment(
                        &delivery.base,
                        issue_number,
                        delivery.pr_number,
                        delivery.merge_sha.as_deref(),
                        &MergedIssueSettlementAction::Close { delegated: false },
                    )?);
                }
                self.told = Told::Closed;
            }
        }
        Ok(())
    }
}

/// GitHub refuses a comment above 65,536 characters.
const LONGEST: usize = 60_000;

/// GitHub may return CRLF.
fn same_text(left: &str, right: &str) -> bool {
    left.replace("\r\n", "\n").trim() == right.replace("\r\n", "\n").trim()
}

fn path(project_root: &Path, issue_number: u64) -> PathBuf {
    certification_path(project_root, issue_number)
        .with_file_name(format!("{issue_number}.comment.json"))
}

/// What gwt last wrote. Without it the next step gets a comment of its own, so
/// a record that cannot be read costs a comment and never a word.
fn load(path: &Path, issue_number: u64) -> Option<FinishComment> {
    let read = match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return None,
        Err(error) => Err(error),
    };
    read.inspect_err(|error| {
        tracing::warn!(issue_number, %error, "the record of the finish comment is unreadable");
    })
    .ok()
}

/// Whether the comment gwt keeps for the Issue still tells of `delivery`.
pub(super) fn tells_of(project_root: &Path, issue_number: u64, delivery: &FinishDelivery) -> bool {
    load(&path(project_root, issue_number), issue_number)
        .is_some_and(|told| told.told == Told::Open && told.delivery.as_ref() == Some(delivery))
}

/// Tell `step` on the Issue as `snapshot` read it: in the comment of the steps
/// before it, or in a new one. Returns the comment when GitHub was written.
pub(crate) fn tell<C: IssueClient + ?Sized>(
    client: &C,
    project_root: &Path,
    snapshot: &IssueSnapshot,
    step: FinishStep,
) -> OwnerMutationResult<Option<CommentId>> {
    let number = snapshot.number;
    let path = path(project_root, number.0);
    let lock = lock(&path);
    if let Err(error) = &lock {
        tracing::warn!(issue_number = number.0, %error, "the record of the finish comment could not be locked");
    }
    let earlier = load(&path, number.0)
        .filter(|_| lock.is_ok())
        .filter(|earlier| earlier.takes(&step, snapshot.state));
    let mut told = FinishComment::default();
    told.tell(step.clone(), number.0).map_err(settlement_stamp_error)?;
    told.prepare_publication().map_err(settlement_stamp_error)?;
    let mut written = None;
    let joined = if let Some((earlier, on_issue)) = earlier.and_then(|earlier| {
        snapshot.comments.iter().find(|comment| comment.id.0 == earlier.comment_id)
            .map(|comment| (earlier, comment))
    }) {
        // Somebody may have edited or removed it.
        let mut joined = earlier.clone();
        joined.tell(step, number.0).map_err(settlement_stamp_error)?;
        joined.prepare_publication().map_err(settlement_stamp_error)?;
        let body = joined.body();
        // An attempt whose save failed already wrote the new text.
        let done = same_text(&on_issue.body, &body);
        let ours = done || same_text(&on_issue.body, &earlier.body());
        (ours && body.len() <= LONGEST).then_some((joined, done))
    } else {
        None
    };
    let mut stays = false;
    if let Some((joined, done)) = joined {
        stays = done
            || match client.patch_comment_mutation(CommentId(joined.comment_id), &joined.body()) {
                Ok(comment) => {
                    written = Some(comment);
                    true
                }
                // Written by an account this one may not write for.
                Err(OwnerMutationError::PreSubmit(
                    ApiError::PermissionDenied { .. }
                    | ApiError::NotFound(_)
                    | ApiError::CommentNotFound(_),
                )) => false,
                Err(error) => return Err(error),
            };
        if stays {
            told = joined;
        }
    }
    if !stays && told.says_something() {
        written = Some(client.create_comment_mutation(number, &told.body())?);
    }
    if let Some(comment) = &written {
        told.comment_id = comment.id.0;
    }
    let saved = serde_json::to_vec_pretty(&told)
        .map_err(io::Error::other)
        .and_then(|bytes| gwt_core::atomic_file::write_atomic(&path, &bytes));
    if let Err(error) = saved {
        tracing::warn!(issue_number = number.0, %error, "the record of the finish comment could not be saved");
    }
    Ok(written.map(|comment| comment.id))
}
