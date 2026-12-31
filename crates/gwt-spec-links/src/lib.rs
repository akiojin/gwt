//! What ties the code of a repository to its specification files, and what a
//! change leaves untied (`specs/core/spec-management.md`).
//!
//! The specification is where a behavior is decided, and the code is the
//! result. This crate answers three questions with one set of rules, for the
//! `gwtd` operations, the hooks and the pull request check alike:
//!
//! - which specification does this file keep, and which code keeps this
//!   criterion ([`Links`]);
//! - does a change to the product say what it means for the specifications
//!   ([`change::judge`]);
//! - is a new specification near one there is already ([`Corpus`]).

pub mod change;
mod convert;
mod edit;
mod links;
mod merge;
mod reference;
mod similar;
mod source;
mod spec;
mod spec_file;
mod statement;

pub use convert::to_json;
pub use edit::{create, edit, find, headline, outline, read, Change, Edited, HeaderChange, Note};
pub use links::{Dangling, Links, Place, Specs};
pub use merge::{merge, Choice, Left, Merged};
pub use reference::{is_read, named_in_prose, references, Reference, Subject};
pub use similar::{Corpus, Similar, SIMILAR};
pub use source::{role, test_lines, Role};
pub use spec::{parse, Spec};
pub use spec_file::{format, id_of_path, is_json, read_json, spec_name, words, Header};
pub use statement::{is_reason, Statement};
