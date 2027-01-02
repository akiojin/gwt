//! High-level SPEC operations that compose [`crate::client::IssueClient`]
//! and [`crate::cache::Cache`] into the three user-facing primitives
//! `read_section` / `write_section` / `create_spec`.
//!
//! Every public entry point routes mutating operations through the cache so
//! the invariant "API response → cache → UI" from SPEC-12 FR-022 is preserved.

use std::collections::BTreeMap;

use sha2::{Digest, Sha256};

use crate::{
    body::{
        legacy_artifact, legacy_spec_id, Comment as BodyComment, SectionLocation, SectionsIndex,
        SpecMeta,
    },
    cache::{Cache, CacheEntry, CacheError},
    client::{
        ApiError, CommentId, CommentSnapshot, FetchResult, IssueClient, IssueNumber, IssueSnapshot,
        UpdatedAt,
    },
    routing::{decide_routing, split_section_into_parts},
    sections::SectionName,
};

/// Errors surfaced by [`SpecOps`] operations.
#[derive(Debug, thiserror::Error)]
pub enum SpecOpsError {
    /// A local operation failure, without implying a network or API cause.
    #[error("{0}")]
    Operation(String),
    /// Preserve the local I/O kind for structured callers.
    #[error("{0}")]
    LocalIo(#[source] std::io::Error),
    #[error(transparent)]
    Api(#[from] ApiError),
    #[error(transparent)]
    Cache(#[from] CacheError),
    #[error(transparent)]
    Parse(#[from] crate::body::ParseError),
    #[error(transparent)]
    Split(#[from] crate::routing::SplitError),
    #[error("section '{0}' not found")]
    SectionNotFound(String),
    #[error("SPEC index integrity error: {0}; run issue.spec.lint to locate missing references and orphan artifacts")]
    IndexIntegrity(String),
    #[error("the issue body or a section comment changed during the write; read the section again before retrying")]
    ConcurrentWrite,
    #[error("{cause}. Staged comment cleanup incomplete. {details}")]
    StagedCleanupIncomplete {
        #[source]
        cause: Box<SpecOpsError>,
        details: String,
    },
    /// A targeted cache read could not validate a stable generation after retries.
    #[error("issue {0} cache conflict: concurrent writers prevented a stable validated read; retry the operation")]
    CacheConflict(IssueNumber),
    /// Pre-write content validation refused the operation (Issue #3873). No
    /// remote mutation happened; the caller must fix the body and retry.
    #[error("validation failed: {0}")]
    Validation(String),
    /// Post-write readback found remote content that differs from what was
    /// written (SPEC-3248 P7C / #3284). The write was rolled back where
    /// possible and must not be treated as committed.
    #[error(
        "post-write readback mismatch for section '{section}' — remote content \
         does not match the written content; do not trust this write"
    )]
    ReadbackMismatch { section: String },
}

/// Receipt for a committed [`SpecOps::write_section`] call (SPEC-3248 P7C /
/// #3284): canonical content size, comment part count (`0` when the section
/// is body-resident), and the SHA-256 of the canonical content. A failure
/// after the commit point is reported in `verification_error`, not as a
/// failed write that a caller might blindly retry (Issue #4838).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteReceipt {
    pub bytes: usize,
    pub parts: usize,
    pub sha256: String,
    /// Final resident location of the section: `"body"` or `"comments"`
    /// (SPEC-3248 P7C T-274 operability facts).
    pub location: String,
    /// Comment ids now holding the section, in part order (empty for
    /// body-resident sections).
    pub comment_ids: Vec<u64>,
    /// Largest single part payload in bytes (== `bytes` when unsplit).
    pub largest_part_bytes: usize,
    /// Cleanup or final readback failed after the write committed. The
    /// content hash describes the intended write, not a final confirmation.
    pub verification_error: Option<String>,
}

/// Names one text of a section, so that an edit can say which one it was made
/// from. Newlines around the text do not count: no read returns them.
pub fn section_sha256(content: &str) -> String {
    let canonical = crate::sections::trim_surrounding_newlines(content);
    format!("{:x}", Sha256::digest(canonical.as_bytes()))
}

/// High-level SPEC operations backed by an [`IssueClient`] and a [`Cache`].
pub struct SpecOps<C: IssueClient> {
    client: C,
    cache: Cache,
}

impl<C: IssueClient> SpecOps<C> {
    pub fn new(client: C, cache: Cache) -> Self {
        SpecOps { client, cache }
    }

    /// Expose the underlying client for tests and diagnostics. Higher layers
    /// should go through [`Self::read_section`] / [`Self::write_section`]
    /// instead of touching the client directly.
    pub fn client(&self) -> &C {
        &self.client
    }

    pub fn cache(&self) -> &Cache {
        &self.cache
    }

    /// Read a single section's content.
    ///
    /// Flow:
    /// 1. Look up the cache entry for the issue. If present, capture the
    ///    current `updated_at` as the conditional fetch key.
    /// 2. Ask the client for a fresh snapshot conditionally on that key. If
    ///    the server returns `NotModified`, the cache is already authoritative.
    /// 3. If the server returns `Updated`, atomically rewrite the cache with
    ///    the new snapshot.
    /// 4. Read the requested section file from the cache. Missing sections
    ///    surface as [`SpecOpsError::SectionNotFound`].
    pub fn read_section(
        &self,
        number: IssueNumber,
        name: &SectionName,
    ) -> Result<String, SpecOpsError> {
        self.refresh_cache(number)?;
        self.check_cached_index(number)?;
        if let Some(content) = self.cache.read_section(number, name)? {
            return Ok(content);
        }
        if self.cache.load_entry(number).is_some_and(|entry| {
            legacy_spec_id(&entry.snapshot.body).is_some()
                && entry.spec_body.sections.contains_key(name)
        }) {
            // A cache written before legacy support has the comments but
            // lacks section files even when the conditional fetch is current.
            self.force_refresh_cache(number)?;
            self.check_cached_index(number)?;
            if let Some(content) = self.cache.read_section(number, name)? {
                return Ok(content);
            }
        }
        Err(SpecOpsError::SectionNotFound(name.0.clone()))
    }

    /// Replace the content of a section.
    ///
    /// The updated content is canonicalized (surrounding newlines trimmed,
    /// matching what a later parse returns) and routed via
    /// [`decide_routing`]. Comment-resident content is split into
    /// comment-sized parts by [`split_section_into_parts`] (SPEC-3248 P7C /
    /// #3284) and written with `part=N/M` markers.
    ///
    /// Write protocol for part-count-changing comment writes is
    /// create-then-swap-then-delete: compare the Issue body and source comments
    /// before writing, stage new part comments, then compare again before
    /// updating the section index. Delete stale comments only after post-write
    /// readback verifies the remote content. A failure before the index swap
    /// leaves readers on the previous content (zero partial overwrite); a
    /// readback mismatch rolls back only a body still equal to our write.
    /// After an aborted swap, clean up only staged comments confirmed as
    /// unchanged and unreferenced. Remote reads and mutations are separate
    /// requests, and the host-local lock cannot serialize other hosts.
    pub fn write_section(
        &self,
        number: IssueNumber,
        name: &SectionName,
        content: &str,
    ) -> Result<WriteReceipt, SpecOpsError> {
        self.rewrite_section(number, name, |_, _| Ok(content.to_string()))
    }

    /// [`Self::write_section`] with content made from what the section holds
    /// at that moment and the Issue title. No other writer of this machine can
    /// change the section between the read and the write.
    pub fn rewrite_section(
        &self,
        number: IssueNumber,
        name: &SectionName,
        rewrite: impl FnOnce(Option<&str>, &str) -> Result<String, SpecOpsError>,
    ) -> Result<WriteReceipt, SpecOpsError> {
        self.rewrite_section_preparing_body(
            number,
            name,
            rewrite,
            |_| Ok(None),
            |_| Ok(()),
            |_| Ok(()),
        )
    }

    /// Prepare the Issue body under the same lock, before any mutation that
    /// republishes it. Compare fresh reads against the retrieved body. If
    /// preparation changed it, rollback restores the prepared copy so the
    /// original rejected material cannot be published again.
    /// Validate the edited body and the exact wrapped comments before writing.
    pub fn rewrite_section_preparing_body(
        &self,
        number: IssueNumber,
        name: &SectionName,
        rewrite: impl FnOnce(Option<&str>, &str) -> Result<String, SpecOpsError>,
        prepare_body: impl FnOnce(&str) -> Result<Option<String>, SpecOpsError>,
        validate_body: impl FnOnce(&str) -> Result<(), SpecOpsError>,
        validate_comment: impl Fn(&str) -> Result<(), SpecOpsError>,
    ) -> Result<WriteReceipt, SpecOpsError> {
        let _writer_lock = self.cache.lock_spec_write(number)?;
        // updatedAt has second granularity: never use a conditional read here.
        // Keep the remote comment revisions, which the on-disk cache doesn't store.
        let original = self.fetch_fresh(number)?;
        self.cache.write_snapshot(&original)?;
        let entry = CacheEntry::from_snapshot(original);
        // Issue #4392: an unparseable SPEC surfaces with an empty section
        // map. Routing from it would rewrite the index and orphan every
        // comment-resident section, so the body must be repaired first.
        if let Some(error) = &entry.spec_parse_error {
            return Err(SpecOpsError::Validation(format!(
                "issue #{} has a gwt-spec header whose SPEC structure cannot be parsed ({error}); \
                 repair the body with issue.edit before editing sections",
                number.0
            )));
        }
        // Issue #7825: a hand-written body has no header and no sections
        // index, so a write could never be indexed and the readback would
        // fail after creating comments. Refuse up front and name the fix.
        if is_unstructured_body(&entry.snapshot.body) {
            return Err(SpecOpsError::Validation(format!(
                "issue #{n} has no gwt-spec header or sections index, so sections cannot be \
                 written; run issue.spec.repair with {{\"number\":{n},\"wrap_body\":true}} to wrap \
                 the existing body unchanged as the spec section, then retry. Leftover section \
                 comments from an earlier failed write can be found with issue.spec.lint and \
                 retired with issue.spec.repair archive_comments:[<comment ids>]",
                n = number.0
            )));
        }
        let content = rewrite(
            entry.spec_body.sections.get(name).map(String::as_str),
            &entry.snapshot.title,
        )?;
        // The operation adds the wrappers. Reject both complete and broken
        // markers before any mutation, including an in-place comment PATCH.
        if !matches!(crate::sections::extract_sections(&content), Ok(sections) if sections.is_empty())
        {
            return Err(SpecOpsError::Validation(
                "artifact markers are added by the operation; do not include them in section content"
                    .into(),
            ));
        }
        let canonical = crate::sections::trim_surrounding_newlines(&content).to_string();
        let mut spec_body = entry.spec_body.clone();
        spec_body.splice(name.clone(), canonical.clone());

        // Recompute routing from the new section map.
        let new_routing = decide_routing(&spec_body.sections);

        // Read the previous location (if any) so we can decide between
        // create_comment / patch_comment / patch_body.
        let original_location = spec_body.sections_index.0.get(name);
        let source_comment_ids = match original_location {
            Some(SectionLocation::Comments(ids)) => ids.as_slice(),
            _ => &[],
        };
        let prev_location = original_location.cloned().filter(|location| {
            // Legacy comments remain intact as history. Existing indexed
            // canonical comments still use the normal update protocol.
            !matches!(location, SectionLocation::Comments(ids) if
                legacy_spec_id(&entry.snapshot.body).is_some()
                && entry.snapshot.comments.iter().any(|comment|
                    ids.contains(&comment.id.0) && legacy_artifact(&comment.body).is_some()))
        });

        let new_location = new_routing
            .0
            .get(name)
            .cloned()
            .unwrap_or(SectionLocation::Body);

        let single_comment_update = matches!(
            (&prev_location, &new_location),
            (Some(SectionLocation::Comments(ids)), SectionLocation::Comments(_)) if ids.len() == 1
                && canonical.len() <= crate::routing::COMMENT_PART_BUDGET_BYTES
        );
        let original = &entry.snapshot;
        let prepared_body = if single_comment_update {
            None
        } else {
            prepare_body(&original.body)?
        };
        let rollback_body_text = prepared_body.as_deref().unwrap_or(&original.body);
        let mut issue_body = rollback_body_text.to_owned();
        let mut new_sections_index = spec_body.sections_index.clone();
        if legacy_spec_id(&issue_body).is_some()
            && matches!(
                crate::body::parse_index_map(&issue_body),
                Err(crate::body::ParseError::MissingIndex)
            )
        {
            issue_body.push_str(&format!(
                "\n\n<!-- {} -->\n<!-- sections:\n-->\n",
                spec_body.meta
            ));
        }

        if !single_comment_update {
            issue_body = match (&prev_location, &new_location) {
                (Some(SectionLocation::Comments(_)), SectionLocation::Body) => {
                    insert_body_section(&issue_body, name, &canonical)
                }
                (_, SectionLocation::Body) => rewrite_body_section(&issue_body, name, &canonical),
                (Some(SectionLocation::Body), SectionLocation::Comments(_)) => {
                    strip_body_section(&issue_body, name)
                }
                (_, SectionLocation::Comments(_)) => issue_body,
            };
            validate_body(&issue_body)?;
        }

        let prev_ids: Vec<u64> = match &prev_location {
            Some(SectionLocation::Comments(ids)) => ids.clone(),
            _ => Vec::new(),
        };

        let mut largest_part_bytes = canonical.len();
        let mut comment_bodies = Vec::new();
        if matches!(&new_location, SectionLocation::Comments(_)) {
            let parts = split_section_into_parts(&canonical)?;
            let total = parts.len();
            largest_part_bytes = parts.iter().map(String::len).max().unwrap_or(0);
            for (i, part) in parts.iter().enumerate() {
                let body = wrap_comment_part_body(name, part, i + 1, total);
                validate_comment(&body).map_err(|error| {
                    SpecOpsError::Validation(format!(
                        "section '{}' comment part {}/{} cannot be published: {error}",
                        name.0, i + 1, total,
                    ))
                })?;
                comment_bodies.push(body);
            }
        }

        self.check_section_source(original, source_comment_ids)?;

        // Comments created by this write (rolled back on readback mismatch)
        // and stale comments to delete after a verified swap.
        let mut staged_comments = Vec::new();
        let mut stale_ids: Vec<u64> = Vec::new();
        // Whether rolling back means restoring the original body text.
        let mut rollback_body = false;

        let result = (|| -> Result<WriteReceipt, SpecOpsError> {
            let parts_written: usize;
            match (&prev_location, &new_location) {
                // Stay in body: rewrite the section between the markers, then patch.
                (Some(SectionLocation::Body) | None, SectionLocation::Body) => {
                    new_sections_index
                        .0
                        .insert(name.clone(), SectionLocation::Body);
                    issue_body = rewrite_index_map(&issue_body, &new_sections_index);
                    self.client.patch_body(number, &issue_body)?;
                    rollback_body = true;
                    parts_written = 0;
                }
                // Comment -> Comment, single part staying single: patch the
                // existing comment in place (stable comment id, single atomic
                // mutation).
                (Some(SectionLocation::Comments(ids)), SectionLocation::Comments(_))
                    if single_comment_update =>
                {
                    self.client
                        .patch_comment(CommentId(ids[0]), &comment_bodies[0])?;
                    parts_written = 1;
                }
                // Every other comment-resident shape (promotion from body, part
                // count changes, or an index entry with no recorded id):
                // create-then-swap-then-delete.
                (_, SectionLocation::Comments(_)) => {
                    for body in &comment_bodies {
                        staged_comments.push(self.client.create_comment(number, body)?);
                    }
                    let ids = staged_comments.iter().map(|comment| comment.id.0).collect();
                    new_sections_index
                        .0
                        .insert(name.clone(), SectionLocation::Comments(ids));
                    issue_body = rewrite_index_map(&issue_body, &new_sections_index);
                    self.check_section_source(original, source_comment_ids)?;
                    self.client.patch_body(number, &issue_body)?;
                    rollback_body = true;
                    stale_ids = prev_ids;
                    parts_written = comment_bodies.len();
                }
                // Comment -> Body: (rare) inline the content back into the body.
                (Some(SectionLocation::Comments(_)), SectionLocation::Body) => {
                    new_sections_index
                        .0
                        .insert(name.clone(), SectionLocation::Body);
                    issue_body = rewrite_index_map(&issue_body, &new_sections_index);
                    self.client.patch_body(number, &issue_body)?;
                    rollback_body = true;
                    stale_ids = prev_ids;
                    parts_written = 0;
                }
            }

            // Post-write readback: refetch the issue unconditionally and verify
            // the section now parses back to exactly the canonical content.
            let readback_ok = self.readback_section(number, name, &canonical)?;
            if !readback_ok {
                return Err(SpecOpsError::ReadbackMismatch {
                    section: name.0.clone(),
                });
            }

            // Commit point: once cleanup starts, the old comments may be gone.
            // A later verification failure must never restore their old index.
            rollback_body = false;
            // Recheck the live index before cleanup; never delete a referenced part.
            let verification_error = (|| -> Result<(), SpecOpsError> {
                self.delete_unreferenced(number, &stale_ids, Some(&original.comments))?;
                if !self.readback_section(number, name, &canonical)? {
                    return Err(SpecOpsError::ReadbackMismatch {
                        section: name.0.clone(),
                    });
                }
                Ok(())
            })()
            .err()
            .map(|error| error.to_string());

            let (location, comment_ids) = match new_sections_index.0.get(name) {
                Some(SectionLocation::Comments(ids)) => ("comments".to_string(), ids.clone()),
                _ => ("body".to_string(), Vec::new()),
            };
            Ok(WriteReceipt {
                bytes: canonical.len(),
                parts: parts_written,
                sha256: section_sha256(&canonical),
                location,
                comment_ids,
                largest_part_bytes,
                verification_error,
            })
        })();
        result.map_err(|cause| {
            // Roll back only our own body. A foreign writer's body must survive.
            // A failed remote PATCH may have committed; check the live index
            // even when rollback fails.
            if rollback_body {
                let _ = self.patch_body_if_unchanged(number, &issue_body, rollback_body_text);
            }
            let cleanup = self.cleanup_staged_comments(number, &staged_comments);
            let _ = self.force_refresh_cache(number);
            match cleanup {
                Ok(()) => cause,
                Err(details) => SpecOpsError::StagedCleanupIncomplete {
                    cause: Box::new(cause),
                    details,
                },
            }
        })
    }

    /// Create a brand-new SPEC.
    ///
    /// The caller provides the section map (keyed by section name) and any
    /// additional labels. No label is implied. The call
    /// sequence is `create_issue` → `create_comment` × N (for sections routed
    /// to comments) → final `patch_body` to write the completed index map.
    pub fn create_spec(
        &self,
        title: &str,
        sections: BTreeMap<SectionName, String>,
        extra_labels: &[String],
    ) -> Result<IssueSnapshot, SpecOpsError> {
        let routing = decide_routing(&sections);

        // Compose the initial body with body-inline sections, but leave
        // comment-resident sections as `pending` placeholders in the index.
        let initial_body = render_body(
            &SpecMeta {
                id: "new".to_string(),
                version: 1,
            },
            &routing,
            &sections,
            &BTreeMap::new(),
        );

        let mut labels: Vec<String> = Vec::new();
        for l in extra_labels {
            if !labels.iter().any(|existing| existing == l) {
                labels.push(l.clone());
            }
        }

        // 1. Create the Issue with the initial body.
        let created = self.client.create_issue(title, &initial_body, &labels)?;
        let number = created.number;

        // 2. For each comment-resident section, create one comment per part
        //    (SPEC-3248 P7C / #3284) and record the ids in part order.
        let mut comment_id_map: BTreeMap<SectionName, Vec<u64>> = BTreeMap::new();
        let mut ordered: Vec<(&SectionName, &SectionLocation)> = routing.0.iter().collect();
        ordered.sort_by(|a, b| a.0.cmp(b.0));
        for (name, location) in ordered {
            if matches!(location, SectionLocation::Comments(_)) {
                let content = sections.get(name).cloned().unwrap_or_default();
                let canonical = crate::sections::trim_surrounding_newlines(&content).to_string();
                let parts = split_section_into_parts(&canonical)?;
                let total = parts.len();
                let mut ids: Vec<u64> = Vec::new();
                for (i, part) in parts.iter().enumerate() {
                    let comment_body = wrap_comment_part_body(name, part, i + 1, total);
                    let snapshot = self.client.create_comment(number, &comment_body)?;
                    ids.push(snapshot.id.0);
                }
                comment_id_map.insert(name.clone(), ids);
            }
        }

        // 3. Final patch: rewrite the body with the resolved comment ids.
        let final_body = render_body(
            &SpecMeta {
                id: number.0.to_string(),
                version: 1,
            },
            &routing,
            &sections,
            &comment_id_map,
        );
        let _patched = self.client.patch_body(number, &final_body)?;

        // 4. Refresh the cache snapshot.
        let fresh = match self.client.fetch(number, None)? {
            FetchResult::Updated(s) => s,
            FetchResult::NotModified => created,
        };
        self.cache.write_snapshot(&fresh)?;

        Ok(fresh)
    }

    // -----------------------------------------------------------------
    // Helpers
    // -----------------------------------------------------------------

    /// Inspect every index reference and discover unindexed artifact comments.
    pub fn diagnose(&self, number: IssueNumber) -> Result<String, SpecOpsError> {
        let snapshot = self.fetch_fresh(number)?;
        let comments = snapshot
            .comments
            .iter()
            .map(|comment| BodyComment {
                id: comment.id.0,
                body: comment.body.clone(),
            })
            .collect::<Vec<_>>();
        Ok(crate::body::diagnose_index(&snapshot.body, &comments)?)
    }

    fn fetch_fresh(&self, number: IssueNumber) -> Result<IssueSnapshot, SpecOpsError> {
        match self.client.fetch(number, None)? {
            FetchResult::Updated(snapshot) => Ok(snapshot),
            FetchResult::NotModified => {
                Err(ApiError::Unexpected("unconditional fetch reported not modified".into()).into())
            }
        }
    }

    fn check_section_source(
        &self,
        original: &IssueSnapshot,
        comment_ids: &[u64],
    ) -> Result<(), SpecOpsError> {
        let fresh = self.fetch_fresh(original.number)?;
        if fresh.body != original.body {
            return Err(SpecOpsError::ConcurrentWrite);
        }
        check_comment_sources(&original.comments, &fresh.comments, comment_ids)
    }

    fn patch_body_if_unchanged(
        &self,
        number: IssueNumber,
        expected: &str,
        body: &str,
    ) -> Result<(), SpecOpsError> {
        if self.fetch_fresh(number)?.body != expected {
            return Err(SpecOpsError::ConcurrentWrite);
        }
        self.client.patch_body(number, body)?;
        Ok(())
    }

    fn delete_unreferenced(
        &self,
        number: IssueNumber,
        ids: &[u64],
        original_comments: Option<&[CommentSnapshot]>,
    ) -> Result<(), SpecOpsError> {
        if ids.is_empty() {
            return Ok(());
        }
        let fresh = self.fetch_fresh(number)?;
        if let Some(original) = original_comments {
            check_comment_sources(original, &fresh.comments, ids)?;
        }
        let index = match crate::body::parse_index_map(&fresh.body) {
            Err(crate::body::ParseError::MissingIndex) if legacy_spec_id(&fresh.body).is_some() => {
                // A failed first write may have left the original legacy
                // body in place. Staged canonical comments are unreferenced.
                SectionsIndex::default()
            }
            result => result?,
        };
        for id in ids {
            if !comment_is_referenced(&index, CommentId(*id)) {
                self.client.delete_comment(CommentId(*id))?;
            }
        }
        Ok(())
    }

    fn cleanup_staged_comments(
        &self,
        number: IssueNumber,
        staged: &[CommentSnapshot],
    ) -> Result<(), String> {
        if staged.is_empty() {
            return Ok(());
        }
        let staged_ids = || {
            staged
                .iter()
                .map(|comment| comment.id.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        };
        let latest = self.client.fetch_for_staged_cleanup(number).map_err(|error| {
            format!(
                "Kept {} because the latest Issue could not be read ({error})",
                staged_ids()
            )
        })?;
        let index = crate::body::parse_index_map_for_cleanup(&latest.body).map_err(|error| {
            format!(
                "Kept {} because the latest index could not be verified ({error})",
                staged_ids()
            )
        })?;

        let mut details = Vec::new();
        for created in staged {
            let id = created.id;
            let current = latest.comments.iter().find(|comment| comment.id == id);
            let reason = match current {
                _ if comment_is_referenced(&index, id) => Some("referenced by the latest index"),
                None => Some("missing from the latest Issue read"),
                Some(current)
                    if created.updated_at.0.trim().is_empty()
                        || current.updated_at.0.trim().is_empty() =>
                {
                    Some("update time could not be verified")
                }
                Some(current)
                    if current.body != created.body || current.updated_at != created.updated_at =>
                {
                    Some("body or update time changed after creation")
                }
                Some(_) => None,
            };
            if let Some(reason) = reason {
                details.push(format!("Kept {id} ({reason})"));
            } else if let Err(error) = self.client.delete_comment(id) {
                details.push(format!("Could not confirm deletion of {id} ({error})"));
            }
        }
        if details.is_empty() {
            Ok(())
        } else {
            Err(details.join(". "))
        }
    }

    fn check_cached_index(&self, number: IssueNumber) -> Result<(), SpecOpsError> {
        if let Some(entry) = self.cache.load_entry(number) {
            if let Some(error) = entry.spec_parse_error {
                return Err(SpecOpsError::IndexIntegrity(error));
            }
        }
        Ok(())
    }

    /// Wrap a hand-written SPEC body (no header, no sections index) as
    /// the `spec` section without changing its content (Issue #7825).
    ///
    /// The header and index are added in one guarded body PATCH; content
    /// too large for the body is first staged as part comments. The readback
    /// must return the original content, otherwise the body is restored and
    /// the staged comments are removed.
    pub fn wrap_unstructured_body(
        &self,
        number: IssueNumber,
    ) -> Result<WriteReceipt, SpecOpsError> {
        let _writer_lock = self.cache.lock_spec_write(number)?;
        let original = self.fetch_fresh(number)?.body;
        if !is_unstructured_body(&original) {
            return Err(SpecOpsError::Validation(format!(
                "issue #{} already has a gwt-spec header or sections index; wrap_body only \
                 structures a body that has neither",
                number.0
            )));
        }
        if !matches!(crate::sections::extract_sections(&original), Ok(sections) if sections.is_empty())
        {
            return Err(SpecOpsError::Validation(format!(
                "issue #{} body contains artifact markers; remove them with issue.edit before \
                 wrapping the body",
                number.0
            )));
        }
        let canonical = crate::sections::trim_surrounding_newlines(&original).to_string();
        if canonical.trim().is_empty() {
            return Err(SpecOpsError::Validation(format!(
                "issue #{} body is empty; there is nothing to wrap",
                number.0
            )));
        }
        let spec = SectionName("spec".to_string());
        let sections = BTreeMap::from([(spec.clone(), canonical.clone())]);
        let routing = decide_routing(&sections);
        let mut created_ids: Vec<u64> = Vec::new();
        let mut written_body: Option<String> = None;
        let mut largest_part_bytes = canonical.len();

        let result = (|| -> Result<WriteReceipt, SpecOpsError> {
            let mut comment_ids: BTreeMap<SectionName, Vec<u64>> = BTreeMap::new();
            let mut parts_written = 0;
            if matches!(routing.0.get(&spec), Some(SectionLocation::Comments(_))) {
                let parts = split_section_into_parts(&canonical)?;
                let total = parts.len();
                largest_part_bytes = parts.iter().map(String::len).max().unwrap_or(0);
                for (i, part) in parts.iter().enumerate() {
                    let comment_body = wrap_comment_part_body(&spec, part, i + 1, total);
                    created_ids.push(self.client.create_comment(number, &comment_body)?.id.0);
                }
                comment_ids.insert(spec.clone(), created_ids.clone());
                parts_written = total;
            }
            let body = render_body(
                &SpecMeta {
                    id: number.0.to_string(),
                    version: 1,
                },
                &routing,
                &sections,
                &comment_ids,
            );
            self.patch_body_if_unchanged(number, &original, &body)?;
            written_body = Some(body);
            if !self.readback_section(number, &spec, &canonical)? {
                return Err(SpecOpsError::ReadbackMismatch {
                    section: spec.0.clone(),
                });
            }
            let (location, ids) = if created_ids.is_empty() {
                ("body".to_string(), Vec::new())
            } else {
                ("comments".to_string(), created_ids.clone())
            };
            Ok(WriteReceipt {
                bytes: canonical.len(),
                parts: parts_written,
                sha256: section_sha256(&canonical),
                location,
                comment_ids: ids,
                largest_part_bytes,
                verification_error: None,
            })
        })();
        if result.is_err() {
            if let Some(body) = &written_body {
                let _ = self.patch_body_if_unchanged(number, body, &original);
            }
            let _ = self.delete_unreferenced(number, &created_ids, None);
            let _ = self.force_refresh_cache(number);
        }
        result
    }

    /// Repair section artifacts whose markers were doubled by a failed write.
    ///
    /// Deliberately bypasses the cached-index integrity guard: the cached parse
    /// error is the very condition this call exists to clear, so gating on it
    /// would make the operation refuse every Issue it is meant to fix. Only the
    /// one shape [`crate::sections::repair_duplicated_markers`] recognises is
    /// rewritten; anything else is reported untouched so a human decides.
    pub fn repair_sections(&self, number: IssueNumber) -> Result<Vec<String>, SpecOpsError> {
        let snapshot = self.fetch_fresh(number)?;
        let mut repaired: Vec<String> = Vec::new();

        if let Some(body) = crate::sections::repair_duplicated_markers(&snapshot.body) {
            self.client.patch_body(number, &body)?;
            repaired.push("body".to_string());
        }
        for comment in &snapshot.comments {
            if let Some(fixed) = crate::sections::repair_duplicated_markers(&comment.body) {
                self.client.patch_comment(comment.id, &fixed)?;
                repaired.push(format!("comment:{}", comment.id.0));
            }
        }

        // Re-read unconditionally so the cache drops the stale parse error.
        self.force_refresh_cache(number)?;
        Ok(repaired)
    }

    /// Retire explicitly selected orphan artifacts without deleting their payload.
    /// Referenced comments and active section content must remain unchanged.
    pub fn archive_orphan_comments(
        &self,
        number: IssueNumber,
        comment_ids: &[u64],
    ) -> Result<Vec<String>, SpecOpsError> {
        if comment_ids.is_empty() {
            return Ok(Vec::new());
        }
        let _writer_lock = self.cache.lock_spec_write(number)?;
        let parse = |snapshot: &IssueSnapshot| {
            let comments = snapshot
                .comments
                .iter()
                .map(|comment| BodyComment {
                    id: comment.id.0,
                    body: comment.body.clone(),
                })
                .collect::<Vec<_>>();
            crate::body::SpecBody::parse(&snapshot.body, &comments)
        };
        let snapshot = self.fetch_fresh(number)?;
        let original = parse(&snapshot)?;
        let mut archives: Vec<(CommentId, String, String)> = Vec::new();
        // Validate the entire selection before the first mutation.
        for id in comment_ids {
            if original.sections_index.0.values().any(
                |location| matches!(location, SectionLocation::Comments(ids) if ids.contains(id)),
            ) {
                return Err(SpecOpsError::Validation(format!(
                    "comment:{id} is referenced by the active SPEC index; cannot archive it"
                )));
            }
            let comment = snapshot
                .comments
                .iter()
                .find(|comment| comment.id.0 == *id)
                .ok_or_else(|| SpecOpsError::Validation(format!("comment:{id} not found")))?;
            // Normalize only the two outer archive markers for validation, so
            // retrying a partially completed selection does not rewrite it.
            let mut body = comment.body.clone();
            if body.trim_start().starts_with("<!-- archived-artifact:") {
                body = body.replacen("<!-- archived-artifact:", "<!-- artifact:", 1);
                let end = body.rfind("<!-- archived-artifact:").ok_or_else(|| {
                    SpecOpsError::Validation(format!(
                        "comment:{id} has incomplete archived artifact markers"
                    ))
                })?;
                body.replace_range(end..end + "<!-- archived-artifact:".len(), "<!-- artifact:");
            }
            let sections = crate::sections::extract_sections(&body).map_err(|error| {
                SpecOpsError::Validation(format!(
                    "comment:{id} has malformed artifact markers: {error}"
                ))
            })?;
            let [section] = sections.as_slice() else {
                return Err(SpecOpsError::Validation(format!(
                    "comment:{id} must contain one orphan artifact"
                )));
            };
            let part = match &section.part {
                Some(part) if part.index > 0 && part.index <= part.total => {
                    format!(" part={}/{}", part.index, part.total)
                }
                Some(_) => {
                    return Err(SpecOpsError::Validation(format!(
                        "comment:{id} has invalid artifact part numbering"
                    )));
                }
                None => String::new(),
            };
            let begin = format!("<!-- artifact:{} BEGIN{part} -->", section.name);
            let end = format!("<!-- artifact:{} END{part} -->", section.name);
            if !original.sections.contains_key(&section.name)
                || !body.trim().starts_with(&begin)
                || !body.trim().ends_with(&end)
            {
                return Err(SpecOpsError::Validation(format!(
                    "comment:{id} must be a canonical artifact for an active section"
                )));
            }
            let archived = body
                .replacen(
                    &begin,
                    &format!("<!-- archived-artifact:{} BEGIN{part} -->", section.name),
                    1,
                )
                .replacen(
                    &end,
                    &format!("<!-- archived-artifact:{} END{part} -->", section.name),
                    1,
                );
            if !archives.iter().any(|(existing, _, _)| existing.0 == *id) {
                archives.push((comment.id, comment.body.clone(), archived));
            }
        }
        for (id, expected, archived) in &archives {
            let fresh = self.fetch_fresh(number)?;
            if fresh.body != snapshot.body
                || fresh
                    .comments
                    .iter()
                    .find(|comment| comment.id == *id)
                    .map(|comment| comment.body.as_str())
                    != Some(expected.as_str())
                || parse(&fresh)? != original
            {
                return Err(SpecOpsError::ConcurrentWrite);
            }
            if expected != archived {
                self.client.patch_comment(*id, archived)?;
            }
        }
        let fresh = self.fetch_fresh(number)?;
        self.cache.write_snapshot(&fresh)?;
        if fresh.body != snapshot.body
            || parse(&fresh)? != original
            || archives.iter().any(|(id, _, archived)| {
                fresh
                    .comments
                    .iter()
                    .find(|comment| comment.id == *id)
                    .map(|comment| &comment.body)
                    != Some(archived)
            })
        {
            return Err(SpecOpsError::Operation(
                "orphan artifact archive readback did not preserve the expected comments and active sections".into(),
            ));
        }
        Ok(archives
            .iter()
            .map(|(id, _, _)| format!("comment:{}", id.0))
            .collect())
    }

    /// Conditionally refetch the Issue so the cache reflects the latest labels
    /// and body before a caller inspects them (a pre-write guard, for one).
    pub fn refresh_cache(&self, number: IssueNumber) -> Result<(), SpecOpsError> {
        let entry = self.cache.load_entry(number);
        let since: Option<UpdatedAt> = entry.as_ref().map(|e| e.snapshot.updated_at.clone());
        let res = self.client.fetch(number, since.as_ref())?;
        match res {
            FetchResult::NotModified => Ok(()),
            FetchResult::Updated(snapshot) => {
                self.cache.write_snapshot(&snapshot)?;
                Ok(())
            }
        }
    }

    /// Unconditional refresh: refetch the issue without a conditional key so
    /// same-timestamp mutations (GitHub `updatedAt` has second granularity)
    /// cannot leave the cache stale during post-write readback.
    fn force_refresh_cache(&self, number: IssueNumber) -> Result<(), SpecOpsError> {
        let snapshot = self.fetch_fresh(number)?;
        self.cache.write_snapshot(&snapshot)?;
        Ok(())
    }

    /// Post-write readback (SPEC-3248 P7C / #3284): refetch the remote issue
    /// and confirm the section parses back to exactly `expected`.
    fn readback_section(
        &self,
        number: IssueNumber,
        name: &SectionName,
        expected: &str,
    ) -> Result<bool, SpecOpsError> {
        self.force_refresh_cache(number)?;
        self.check_cached_index(number)?;
        Ok(self.cache.read_section(number, name)?.as_deref() == Some(expected))
    }
}

// ---------------------------------------------------------------------------
// Body text manipulation helpers
// ---------------------------------------------------------------------------

/// A body with neither a gwt-spec header (current or legacy) nor a sections
/// index: a hand-written SPEC that section operations cannot address yet.
fn is_unstructured_body(body: &str) -> bool {
    legacy_spec_id(body).is_none()
        && matches!(
            crate::body::parse_header(body),
            Err(crate::body::ParseError::MissingHeader)
        )
        && matches!(
            crate::body::parse_index_map(body),
            Err(crate::body::ParseError::MissingIndex)
        )
}

fn rewrite_body_section(body: &str, name: &SectionName, new_content: &str) -> String {
    let begin = format!("<!-- artifact:{} BEGIN -->", name.0);
    let end = format!("<!-- artifact:{} END -->", name.0);
    let Some(begin_idx) = body.find(&begin) else {
        return insert_body_section(body, name, new_content);
    };
    let search_from = begin_idx + begin.len();
    let Some(end_rel) = body[search_from..].find(&end) else {
        return body.to_string();
    };
    let end_idx = search_from + end_rel;
    let mut out = String::with_capacity(body.len() + new_content.len());
    out.push_str(&body[..begin_idx]);
    out.push_str(&begin);
    out.push('\n');
    out.push_str(new_content.trim_end_matches('\n'));
    out.push('\n');
    out.push_str(&end);
    out.push_str(&body[end_idx + end.len()..]);
    out
}

fn insert_body_section(body: &str, name: &SectionName, content: &str) -> String {
    // Append a fresh section block before the trailing newline.
    let mut out = body.trim_end_matches('\n').to_string();
    out.push_str("\n\n");
    out.push_str(&format!("<!-- artifact:{} BEGIN -->\n", name.0));
    out.push_str(content.trim_end_matches('\n'));
    out.push('\n');
    out.push_str(&format!("<!-- artifact:{} END -->\n", name.0));
    out
}

fn comment_is_referenced(index: &SectionsIndex, id: CommentId) -> bool {
    index.0.values().any(
        |location| matches!(location, SectionLocation::Comments(refs) if refs.contains(&id.0)),
    )
}

fn check_comment_sources(
    original: &[CommentSnapshot],
    fresh: &[CommentSnapshot],
    ids: &[u64],
) -> Result<(), SpecOpsError> {
    for id in ids {
        let before = original.iter().find(|comment| comment.id.0 == *id);
        let after = fresh.iter().find(|comment| comment.id.0 == *id);
        let unchanged = before.zip(after).is_some_and(|(before, after)| {
            before.body == after.body && before.updated_at == after.updated_at
        });
        if !unchanged {
            return Err(SpecOpsError::ConcurrentWrite);
        }
    }
    Ok(())
}

fn strip_body_section(body: &str, name: &SectionName) -> String {
    let begin = format!("<!-- artifact:{} BEGIN -->", name.0);
    let end = format!("<!-- artifact:{} END -->", name.0);
    let Some(begin_idx) = body.find(&begin) else {
        return body.to_string();
    };
    let search_from = begin_idx + begin.len();
    let Some(end_rel) = body[search_from..].find(&end) else {
        return body.to_string();
    };
    let end_idx = search_from + end_rel + end.len();
    let mut out = String::with_capacity(body.len());
    out.push_str(&body[..begin_idx]);
    out.push_str(&body[end_idx..]);
    out
}

fn rewrite_index_map(body: &str, index: &SectionsIndex) -> String {
    // Render a new index block and replace the existing one.
    let mut rendered = String::from("<!-- sections:\n");
    for (name, location) in &index.0 {
        match location {
            SectionLocation::Body => {
                rendered.push_str(&format!("{}=body\n", name.0));
            }
            SectionLocation::Comments(ids) => {
                let joined = ids
                    .iter()
                    .map(|i| format!("comment:{i}"))
                    .collect::<Vec<_>>()
                    .join(",");
                rendered.push_str(&format!("{}={joined}\n", name.0));
            }
        }
    }
    rendered.push_str("-->");

    let re = regex::Regex::new(r"(?s)<!--\s*sections:.*?-->").expect("valid regex");
    re.replace(body, rendered.as_str()).to_string()
}

fn wrap_comment_body(name: &SectionName, content: &str) -> String {
    let trimmed = content.trim_end_matches('\n');
    format!(
        "<!-- artifact:{name} BEGIN -->\n{trimmed}\n<!-- artifact:{name} END -->",
        name = name.0
    )
}

/// Wrap one part of a (possibly multipart) comment-resident section. A
/// single-part section keeps the unmarked legacy format so older readers stay
/// compatible; multipart sections carry `part=N/M` markers under the parser's
/// exact-trim contract, so the part content must not be re-trimmed here — a
/// part may legitimately begin or end with blank lines that belong to the
/// section content.
fn wrap_comment_part_body(name: &SectionName, content: &str, index: usize, total: usize) -> String {
    if total <= 1 {
        return wrap_comment_body(name, content);
    }
    format!(
        "<!-- artifact:{name} BEGIN part={index}/{total} -->\n{content}\n<!-- artifact:{name} END part={index}/{total} -->",
        name = name.0
    )
}

fn render_body(
    meta: &SpecMeta,
    routing: &crate::routing::Routing,
    sections: &BTreeMap<SectionName, String>,
    comment_ids: &BTreeMap<SectionName, Vec<u64>>,
) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "<!-- gwt-spec id={} version={} -->\n",
        meta.id, meta.version
    ));
    out.push_str("<!-- sections:\n");
    for (name, location) in &routing.0 {
        match location {
            SectionLocation::Body => {
                out.push_str(&format!("{}=body\n", name.0));
            }
            SectionLocation::Comments(_) => {
                let ids = comment_ids.get(name).cloned().unwrap_or_default();
                if ids.is_empty() {
                    out.push_str(&format!("{}=comment:pending\n", name.0));
                } else {
                    let joined = ids
                        .iter()
                        .map(|i| format!("comment:{i}"))
                        .collect::<Vec<_>>()
                        .join(",");
                    out.push_str(&format!("{}={joined}\n", name.0));
                }
            }
        }
    }
    out.push_str("-->\n\n");

    for (name, location) in &routing.0 {
        if let SectionLocation::Body = location {
            if let Some(content) = sections.get(name) {
                out.push_str(&format!("<!-- artifact:{} BEGIN -->\n", name.0));
                out.push_str(content.trim_end_matches('\n'));
                out.push('\n');
                out.push_str(&format!("<!-- artifact:{} END -->\n\n", name.0));
            }
        }
    }

    out
}
