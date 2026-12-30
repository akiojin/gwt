//! What one machine tells the others about one project, and the seam behind
//! which it travels.
//!
//! A machine publishes one document and replaces it as a whole; it never
//! writes another machine's. Offers are answered, changes requested and
//! results returned by the same means, so a lost or repeated delivery needs no
//! special case: the next document says it again.

use serde::{Deserialize, Serialize};

use super::item::{Actor, Answer, MachineId, Record, Version};
use crate::timestamp::UtcTimestamp;

pub const SCHEMA_VERSION: u32 = 2;

/// Documents of one purpose are never read for another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Purpose {
    /// Machines of one person.
    OwnMachines,
    /// Machines of the members of one team.
    Team,
}

/// Ask the holder to change an item. `seen` is what the asker was looking at:
/// a holder refuses the change if the item has moved on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChangeRequest {
    pub id: String,
    pub to: MachineId,
    pub item: String,
    pub seen: Version,
    pub change: serde_json::Value,
    pub actor: Actor,
    pub at: UtcTimestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case", deny_unknown_fields)]
pub enum ChangeOutcome {
    Applied { version: Version },
    Refused { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChangeResult {
    pub request_id: String,
    pub to: MachineId,
    pub outcome: ChangeOutcome,
    pub at: UtcTimestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Document {
    pub schema_version: u32,
    pub purpose: Purpose,
    pub project: String,
    pub machine: MachineId,
    /// Shown to people. Never an identity.
    pub machine_name: String,
    /// When the contents last changed.
    pub at: UtcTimestamp,
    #[serde(default)]
    pub records: Vec<Record>,
    #[serde(default)]
    pub answers: Vec<Answer>,
    #[serde(default)]
    pub requests: Vec<ChangeRequest>,
    #[serde(default)]
    pub results: Vec<ChangeResult>,
}

impl Document {
    pub fn new(
        purpose: Purpose,
        project: &str,
        machine: MachineId,
        machine_name: &str,
        at: UtcTimestamp,
    ) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            purpose,
            project: project.into(),
            machine,
            machine_name: machine_name.into(),
            at,
            records: Vec::new(),
            answers: Vec::new(),
            requests: Vec::new(),
            results: Vec::new(),
        }
    }

    /// Whether everything but the time is the same.
    pub fn says_the_same_as(&self, other: &Self) -> bool {
        Self {
            at: other.at,
            ..self.clone()
        } == *other
    }
}

/// A document and the machine the link established it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Received {
    pub from: MachineId,
    pub document: Document,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Unusable {
    #[error("wrong_sender: the document names another machine")]
    WrongSender,
    #[error("wrong_purpose: the document belongs to another kind of sharing")]
    WrongPurpose,
    #[error("wrong_project: the document belongs to another project")]
    WrongProject,
    #[error("unknown_version: update gwt on both machines to the same version")]
    UnknownVersion,
}

impl Received {
    pub fn check(&self, purpose: Purpose, project: &str) -> Result<(), Unusable> {
        let document = &self.document;
        if document.schema_version != SCHEMA_VERSION {
            Err(Unusable::UnknownVersion)
        } else if document.purpose != purpose {
            Err(Unusable::WrongPurpose)
        } else if document.project != project {
            Err(Unusable::WrongProject)
        } else if document.machine != self.from
            || document
                .answers
                .iter()
                .any(|answer| answer.from != self.from)
        {
            Err(Unusable::WrongSender)
        } else {
            Ok(())
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LinkError {
    /// Try again later; nothing is known to be wrong.
    #[error("unreachable: {0}")]
    Unreachable(String),
    /// Another machine publishes under this machine's identity.
    #[error("another machine publishes with this machine's identity; give one of them a new one")]
    SameIdentity,
    #[error("unusable: {0}")]
    Unusable(String),
}

/// The replaceable part. A link publishes this machine's documents and returns
/// the others' with an established sender; it interprets nothing.
pub trait Link {
    fn publish(&self, document: &Document) -> Result<(), LinkError>;
    /// The latest document of every other machine for `project`. One that
    /// cannot be read is left out and reported by machine, so that it does not
    /// hide the rest.
    fn collect(&self, project: &str) -> Result<Collected, LinkError>;
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Collected {
    pub documents: Vec<Received>,
    pub unreadable: Vec<(MachineId, String)>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_document_is_used_only_for_its_purpose_project_version_and_sender() {
        let machine = MachineId::generate();
        let mut document = Document::new(
            Purpose::OwnMachines,
            "project",
            machine.clone(),
            "desk",
            UtcTimestamp::UNIX_EPOCH,
        );
        let received = |document: &Document, from: &MachineId| Received {
            from: from.clone(),
            document: document.clone(),
        };
        let check = |document: &Document, from: &MachineId| {
            received(document, from).check(Purpose::OwnMachines, "project")
        };
        assert_eq!(check(&document, &machine), Ok(()));
        assert_eq!(
            check(&document, &MachineId::generate()),
            Err(Unusable::WrongSender)
        );
        assert_eq!(
            received(&document, &machine).check(Purpose::Team, "project"),
            Err(Unusable::WrongPurpose)
        );
        assert_eq!(
            received(&document, &machine).check(Purpose::OwnMachines, "other"),
            Err(Unusable::WrongProject)
        );
        document.answers.push(Answer {
            item: "x".into(),
            from: MachineId::generate(),
            term: 1,
            since: 1,
            accept: true,
        });
        assert_eq!(check(&document, &machine), Err(Unusable::WrongSender));
        document.answers.clear();
        document.schema_version += 1;
        assert_eq!(check(&document, &machine), Err(Unusable::UnknownVersion));
    }
}
