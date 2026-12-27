//! gwt-github: GitHub Issue SOT for gwt SPEC management.
//!
//! This crate implements the SPEC-12 design for managing gwt SPECs as GitHub
//! Issues with a hybrid body + comment storage layout and a local cache layer
//! that serves as the source of truth for UI consumers.
//!
//! Modules are introduced incrementally following the SPEC-12 Phase ordering:
//!
//! - [`sections`]: parse/render `<!-- artifact:NAME BEGIN/END -->` markers
//! - [`body`]: assemble/decompose the full [`SpecBody`] from an Issue body and
//!   comment list (to be added)
//! - [`routing`]: decide body vs. comment placement for each section (to be
//!   added)
//!
//! Higher layers (`client`, `cache`, `spec_ops`, `migration`) will be added in
//! subsequent phases.

pub mod body;
pub mod cache;
pub mod client;
pub mod issue_auto_claim;
pub mod migration;
pub mod routing;
pub mod sections;
pub mod spec_ops;
pub mod spec_structured;
pub mod spec_validate;

pub use body::{ParseError as BodyParseError, SectionLocation, SectionsIndex, SpecBody, SpecMeta};
pub use cache::{
    Cache, CacheEntry, CacheError, CacheGeneration, CacheMeta, CloseIntakeRecord, IssueSummary,
    IssueSummaryStamp, IssueValidationReceipt, ValidatedCacheEntry, VersionedCacheEntry,
};
pub use client::{
    fake::FakeIssueClient, ApiError, CommentId, CommentSnapshot, FetchResult, IssueClient,
    IssueCloseReason, IssueNumber, IssueSnapshot, IssueState, SpecListFilter, SpecSummary,
    UpdatedAt,
};
pub use routing::{
    decide_routing, split_section_into_parts, Routing, SplitError, COMMENT_PART_BUDGET_BYTES,
    ROUTING_PROMOTE_THRESHOLD_BYTES,
};
pub use sections::{
    extract_sections, ExtractedSection, SectionName, SectionParseError, SectionPart,
};
pub use spec_ops::{section_sha256, SpecOps, SpecOpsError, WriteReceipt};
