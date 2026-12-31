//! State shared between machines: who may write it, in which order, and how
//! copies meet again after a break.
//!
//! Every shared item has one holder, the only machine that writes it. Other
//! machines keep copies and ask the holder for changes. Nothing here knows how
//! documents travel: a [`document::Link`] carries them, and an item converges
//! to the same state whatever is lost, repeated or reordered on the way.
//!
//! Nothing in this module starts by itself. It runs only where a caller has a
//! configured link.

pub mod document;
pub mod git_mailbox;
pub mod item;

pub use document::{ChangeRequest, ChangeResult, Document, Link, LinkError, Purpose, Received};
pub use item::{Actor, Copies, MachineId, Record, Role, Version};
