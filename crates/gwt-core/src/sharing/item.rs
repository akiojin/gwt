//! One holder per item, ordered by terms instead of clocks.
//!
//! A record carries the whole current body, so the latest one is enough to
//! catch up. Its version is `(term, seq)`: the term grows when the holder
//! changes, the sequence when the holder writes. [`Copies`] keeps the latest
//! record of every holder it has seen, and everything it answers is computed
//! from that set. Arrival order therefore cannot change the answer.

use std::{cmp::Reverse, collections::BTreeMap, fmt};

use serde::{Deserialize, Serialize};

use crate::timestamp::UtcTimestamp;

/// More hand-offs than one item will ever see; bounds what a peer can send.
const MAX_LINEAGE: usize = 256;

/// Identity of one gwt installation. Safe as a file and a ref name component.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct MachineId(String);

impl MachineId {
    pub fn generate() -> Self {
        Self(uuid::Uuid::new_v4().to_string())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for MachineId {
    type Error = String;

    fn try_from(value: String) -> Result<Self, String> {
        let valid = (1..=64).contains(&value.len())
            && value
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
            && !value.starts_with('-');
        valid
            .then_some(Self(value))
            .ok_or_else(|| "a machine id is 1-64 lowercase letters, digits or hyphens".into())
    }
}

impl From<MachineId> for String {
    fn from(value: MachineId) -> Self {
        value.0
    }
}

impl fmt::Display for MachineId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Person,
    Pm,
    Agent,
}

/// Who did it: the person it was done for, on which machine, in which role.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Actor {
    pub person: String,
    pub machine: MachineId,
    pub role: Role,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Version {
    pub term: u64,
    pub seq: u64,
}

/// How the holder came to hold its term.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Basis {
    Created,
    /// The previous holder released it to this one, which had accepted.
    Accepted,
    /// A person took it over without the previous holder.
    TakenOver {
        approved_by: String,
    },
    /// This machine was granted the work itself by an arbiter outside the
    /// copies that admits one machine at a time, such as an Issue claim.
    Granted {
        claim_id: String,
    },
}

/// What a holder had written when its work was taken into the current body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub holder: MachineId,
    pub version: Version,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Standing {
    Held,
    /// Still held here; `since` names the offer an answer refers to.
    Offered {
        to: MachineId,
        since: u64,
    },
    /// The last record of this holder. `to` writes next, in the next term.
    Released {
        to: MachineId,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub item: String,
    pub holder: MachineId,
    pub version: Version,
    pub basis: Basis,
    pub lineage: Vec<Step>,
    pub standing: Standing,
    pub body: serde_json::Value,
    pub actor: Actor,
    pub at: UtcTimestamp,
}

impl Record {
    pub fn created(item: &str, body: serde_json::Value, actor: Actor, at: UtcTimestamp) -> Self {
        Self {
            item: item.into(),
            holder: actor.machine.clone(),
            version: Version { term: 1, seq: 1 },
            basis: Basis::Created,
            lineage: Vec::new(),
            standing: Standing::Held,
            body,
            actor,
            at,
        }
    }

    fn step(&self) -> Step {
        Step {
            holder: self.holder.clone(),
            version: self.version,
        }
    }

    /// Two holders can claim one term when a takeover meets a hand-off or
    /// another takeover. The agreed hand-off wins, then the smaller id; every
    /// copy decides the same without asking anyone.
    fn precedence(&self) -> (u64, bool, Reverse<&MachineId>) {
        (
            self.version.term,
            self.basis == Basis::Accepted,
            Reverse(&self.holder),
        )
    }

    fn has_taken_in(&self, other: &Self) -> bool {
        self.lineage.iter().any(|step| {
            step.holder == other.holder
                && step.version.term == other.version.term
                && step.version.seq >= other.version.seq
        })
    }

    fn validate(&self) -> Result<(), Refusal> {
        let Version { term, seq } = self.version;
        let broken = self.item.trim().is_empty()
            || term == 0
            || seq == 0
            || self.lineage.len() > MAX_LINEAGE
            || (term == 1) != (self.basis == Basis::Created)
            || self
                .lineage
                .iter()
                .any(|step| step.version.term == 0 || step.version.term > term)
            // Every later term continues a record of the term before it.
            || (term > 1 && !self.lineage.iter().any(|step| step.version.term == term - 1))
            || matches!(&self.standing, Standing::Offered { to, since } if *to == self.holder || *since == 0 || *since > seq)
            || matches!(&self.standing, Standing::Released { to } if *to == self.holder)
            || matches!(&self.basis, Basis::TakenOver { approved_by } if approved_by.trim().is_empty())
            || matches!(&self.basis, Basis::Granted { claim_id } if claim_id.trim().is_empty());
        if broken {
            return Err(Refusal::Malformed);
        }
        Ok(())
    }
}

/// The recipient's answer to one offer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Answer {
    pub item: String,
    pub from: MachineId,
    pub term: u64,
    pub since: u64,
    pub accept: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Merged {
    /// The item now shows this record.
    Current,
    /// Already known, or older than what is known.
    Known,
    /// Work the current holder has not seen. Kept until it is settled.
    Stranded,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("wrong_sender: the record names a holder other than the machine that sent it")]
    WrongSender,
    #[error("malformed: the record breaks the item rules")]
    Malformed,
    #[error("two_writers: one holder wrote two different records with one version")]
    TwoWriters,
    #[error("unknown_item: read the shared items first")]
    UnknownItem,
    #[error("exists: the item is already shared")]
    Exists,
    #[error("not_holder: ask {holder} to change it")]
    NotHolder { holder: MachineId },
    #[error("not_offered: the offer is closed or another one replaced it")]
    NotOffered,
    #[error("person_required: only a person can take over an item")]
    PersonRequired,
    #[error("already_holder: this machine already holds the item")]
    AlreadyHolder,
}

/// The latest record of every holder of every item this machine has seen.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Copies {
    items: BTreeMap<String, Vec<Record>>,
}

impl Copies {
    pub fn items(&self) -> impl Iterator<Item = &str> {
        self.items.keys().map(String::as_str)
    }

    /// The records of `holder` that say something the current ones do not:
    /// what it holds, and its work that nobody has taken in.
    pub fn still_said_by<'a>(&'a self, holder: &'a MachineId) -> impl Iterator<Item = &'a Record> {
        self.items.iter().flat_map(move |(item, records)| {
            records.iter().filter(move |record| {
                record.holder == *holder
                    && self
                        .current(item)
                        .is_some_and(|current| current == *record || !current.has_taken_in(record))
            })
        })
    }

    pub fn current(&self, item: &str) -> Option<&Record> {
        self.items
            .get(item)?
            .iter()
            .max_by_key(|record| record.precedence())
    }

    /// The machine that may write next.
    pub fn holder(&self, item: &str) -> Option<&MachineId> {
        self.current(item).map(|record| match &record.standing {
            Standing::Released { to } => to,
            _ => &record.holder,
        })
    }

    /// Work that did not make it into the current body.
    pub fn stranded(&self, item: &str) -> Vec<&Record> {
        let Some(current) = self.current(item) else {
            return Vec::new();
        };
        self.items[item]
            .iter()
            .filter(|record| record.step() != current.step() && !current.has_taken_in(record))
            .collect()
    }

    /// Take in a record received from `sender`, whose identity the link vouches for.
    pub fn merge(&mut self, sender: &MachineId, record: Record) -> Result<Merged, Refusal> {
        if *sender != record.holder {
            return Err(Refusal::WrongSender);
        }
        record.validate()?;
        let (item, step) = (record.item.clone(), record.step());
        let known = self.items.entry(item.clone()).or_default();
        match known
            .iter_mut()
            .find(|known| known.holder == step.holder && known.version.term == step.version.term)
        {
            Some(known) if known.version.seq > step.version.seq => return Ok(Merged::Known),
            Some(known) if known.version.seq == step.version.seq => {
                return if *known == record {
                    Ok(Merged::Known)
                } else {
                    Err(Refusal::TwoWriters)
                };
            }
            Some(known) => *known = record,
            None => known.push(record),
        }
        // Stable storage order, so equal copies also compare equal.
        known.sort_by(|a, b| (a.version.term, &a.holder).cmp(&(b.version.term, &b.holder)));
        Ok(
            if self
                .current(&item)
                .is_some_and(|current| current.step() == step)
            {
                Merged::Current
            } else if self
                .stranded(&item)
                .iter()
                .any(|other| other.step() == step)
            {
                Merged::Stranded
            } else {
                Merged::Known
            },
        )
    }

    pub fn create(
        &mut self,
        item: &str,
        body: serde_json::Value,
        actor: Actor,
        at: UtcTimestamp,
    ) -> Result<Record, Refusal> {
        if self.items.contains_key(item) {
            return Err(Refusal::Exists);
        }
        self.publish(Record::created(item, body, actor, at))
    }

    /// Write as the holder. An open offer stays open.
    pub fn write(
        &mut self,
        item: &str,
        body: serde_json::Value,
        actor: Actor,
        at: UtcTimestamp,
    ) -> Result<Record, Refusal> {
        self.next(item, actor, at, |record| {
            record.body = body;
            Ok(())
        })
    }

    pub fn offer(
        &mut self,
        item: &str,
        to: MachineId,
        actor: Actor,
        at: UtcTimestamp,
    ) -> Result<Record, Refusal> {
        self.next(item, actor, at, |record| {
            if to == record.holder {
                return Err(Refusal::AlreadyHolder);
            }
            record.standing = Standing::Offered {
                to,
                since: record.version.seq,
            };
            Ok(())
        })
    }

    pub fn withdraw(
        &mut self,
        item: &str,
        actor: Actor,
        at: UtcTimestamp,
    ) -> Result<Record, Refusal> {
        self.next(item, actor, at, |record| {
            if !matches!(record.standing, Standing::Offered { .. }) {
                return Err(Refusal::NotOffered);
            }
            record.standing = Standing::Held;
            Ok(())
        })
    }

    /// The answer this machine can give to the offer it was made.
    pub fn answer(&self, item: &str, me: &MachineId, accept: bool) -> Result<Answer, Refusal> {
        let current = self.current(item).ok_or(Refusal::UnknownItem)?;
        match &current.standing {
            Standing::Offered { to, since } if to == me => Ok(Answer {
                item: item.into(),
                from: me.clone(),
                term: current.version.term,
                since: *since,
                accept,
            }),
            _ => Err(Refusal::NotOffered),
        }
    }

    /// Act on the recipient's answer: release the item to it, or close the offer.
    pub fn answered(
        &mut self,
        answer: &Answer,
        actor: Actor,
        at: UtcTimestamp,
    ) -> Result<Record, Refusal> {
        self.next(&answer.item, actor, at, |record| match &record.standing {
            Standing::Offered { to, since }
                if *to == answer.from
                    && *since == answer.since
                    && record.version.term == answer.term =>
            {
                record.standing = if answer.accept {
                    Standing::Released { to: to.clone() }
                } else {
                    Standing::Held
                };
                Ok(())
            }
            _ => Err(Refusal::NotOffered),
        })
    }

    /// Start writing an item released to this machine, from its final state.
    pub fn begin(&mut self, item: &str, actor: Actor, at: UtcTimestamp) -> Result<Record, Refusal> {
        let current = self.current(item).ok_or(Refusal::UnknownItem)?;
        match &current.standing {
            Standing::Released { to } if *to == actor.machine => {
                let record = Self::successor(current, Basis::Accepted, actor, at);
                self.publish(record)
            }
            _ => Err(Refusal::NotOffered),
        }
    }

    /// Continue an item whose holder does not answer. What the old holder did
    /// after this copy comes back later as stranded work, never lost.
    pub fn take_over(
        &mut self,
        item: &str,
        actor: Actor,
        at: UtcTimestamp,
    ) -> Result<Record, Refusal> {
        if actor.role != Role::Person {
            return Err(Refusal::PersonRequired);
        }
        let current = self.current(item).ok_or(Refusal::UnknownItem)?;
        if self.holder(item) == Some(&actor.machine) {
            return Err(Refusal::AlreadyHolder);
        }
        let approved_by = actor.person.clone();
        let record = Self::successor(current, Basis::TakenOver { approved_by }, actor, at);
        self.publish(record)
    }

    /// Write an item whose work was granted to this machine elsewhere, whoever
    /// held it. What the last holder did after this copy becomes stranded work.
    pub fn granted(
        &mut self,
        item: &str,
        claim_id: &str,
        body: serde_json::Value,
        actor: Actor,
        at: UtcTimestamp,
    ) -> Result<Record, Refusal> {
        let current = self.current(item).ok_or(Refusal::UnknownItem)?;
        let basis = match &current.standing {
            Standing::Released { to } if *to == actor.machine => Basis::Accepted,
            Standing::Released { .. } => Basis::Granted {
                claim_id: claim_id.into(),
            },
            _ if current.holder == actor.machine => return Err(Refusal::AlreadyHolder),
            _ => Basis::Granted {
                claim_id: claim_id.into(),
            },
        };
        let mut record = Self::successor(current, basis, actor, at);
        record.body = body;
        self.publish(record)
    }

    /// Record that the current body now covers all stranded work.
    pub fn settle(
        &mut self,
        item: &str,
        body: serde_json::Value,
        actor: Actor,
        at: UtcTimestamp,
    ) -> Result<Record, Refusal> {
        let steps: Vec<Step> = self.stranded(item).into_iter().map(Record::step).collect();
        self.next(item, actor, at, |record| {
            record.body = body;
            for step in steps {
                // A later version of the same branch replaces the earlier step.
                record.lineage.retain(|known| {
                    known.holder != step.holder || known.version.term != step.version.term
                });
                record.lineage.push(step);
            }
            Ok(())
        })
    }

    fn successor(current: &Record, basis: Basis, actor: Actor, at: UtcTimestamp) -> Record {
        let mut lineage = current.lineage.clone();
        lineage.push(current.step());
        Record {
            item: current.item.clone(),
            holder: actor.machine.clone(),
            version: Version {
                term: current.version.term + 1,
                seq: 1,
            },
            basis,
            lineage,
            standing: Standing::Held,
            body: current.body.clone(),
            actor,
            at,
        }
    }

    fn next(
        &mut self,
        item: &str,
        actor: Actor,
        at: UtcTimestamp,
        change: impl FnOnce(&mut Record) -> Result<(), Refusal>,
    ) -> Result<Record, Refusal> {
        let current = self.current(item).ok_or(Refusal::UnknownItem)?;
        let released = matches!(current.standing, Standing::Released { .. });
        if current.holder != actor.machine || released {
            return Err(Refusal::NotHolder {
                holder: self.holder(item).ok_or(Refusal::UnknownItem)?.clone(),
            });
        }
        let mut record = current.clone();
        record.version.seq += 1;
        record.actor = actor;
        record.at = at;
        change(&mut record)?;
        self.publish(record)
    }

    fn publish(&mut self, record: Record) -> Result<Record, Refusal> {
        self.merge(&record.holder.clone(), record.clone())?;
        Ok(record)
    }
}

#[cfg(test)]
#[path = "item_tests.rs"]
mod tests;
