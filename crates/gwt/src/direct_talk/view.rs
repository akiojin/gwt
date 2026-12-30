//! What Project settings > Team shows about direct talk.

use std::{io, path::Path};

use gwt_core::timestamp::UtcTimestamp;
use serde::Serialize;

use super::{
    agreement::{self, number, Computer},
    host::{self, Shown},
    introductions,
    seal::ComputerId,
    store::Other,
};
use crate::request_task_sharing::people;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct DirectView {
    /// Why nobody can be told about this computer now.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hindrance: Option<Hindrance>,
    /// Why the connections rest, in the words of the program that said so.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// This computer, while anybody is wanted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub number: Option<String>,
    pub people: Vec<PersonView>,
    /// This person's other computers that people were told about.
    pub own: Vec<ComputerView>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Hindrance {
    /// gwt writes on GitHub as its App, which stands for no person.
    App,
    /// GitHub did not say yet who this person is, or which repository it is.
    NotAsked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PersonView {
    pub account: String,
    pub wanted: bool,
    /// They were told about this computer.
    pub told: bool,
    pub computers: Vec<ComputerView>,
    /// Offered, and the person did not agree to them.
    pub offered: Vec<ComputerView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ComputerView {
    pub id: ComputerId,
    pub name: String,
    pub number: String,
    pub connected: bool,
    /// Nothing comes from it any more, because it was away for too long.
    pub unused: bool,
    pub clocks_differ: bool,
}

pub fn view(root: &Path) -> io::Result<DirectView> {
    view_with(root, host::shown(root), UtcTimestamp::now())
}

fn view_with(root: &Path, shown: Shown, now: UtcTimestamp) -> io::Result<DirectView> {
    let computers = |account: &str, computers: Vec<Computer>| -> Vec<ComputerView> {
        let show = |computer: Computer| {
            let other = Other {
                account: account.into(),
                computer: computer.id,
            };
            let may_talk = agreement::may_talk(root, &other, now);
            ComputerView {
                number: number(&computer.id),
                connected: shown.connected.contains(&other),
                unused: matches!(may_talk, Err(agreement::No::Unused)),
                clocks_differ: shown.clocks_differ.contains(&other),
                id: computer.id,
                name: computer.name,
            }
        };
        computers.into_iter().map(show).collect()
    };
    let me = people::me(root);
    let people = agreement::everybody(root)?
        .into_iter()
        .filter(|(account, _)| {
            !me.as_ref()
                .is_some_and(|me| me.eq_ignore_ascii_case(account))
        })
        .map(|(account, person)| PersonView {
            wanted: person.wanted,
            told: person.told.is_some() && person.told == shown.key,
            computers: computers(&account, person.computers),
            offered: computers(&account, person.new),
            account,
        })
        .collect();
    let mut own = agreement::own(root)?.0;
    own.retain(|computer| Some(computer.id) != shown.key);
    let writes_as_app = crate::github_apps::identity::writer_for(root, true) != Ok(None);
    let hindrance = if writes_as_app {
        Some(Hindrance::App)
    } else {
        introductions::here(root)
            .is_none()
            .then_some(Hindrance::NotAsked)
    };
    Ok(DirectView {
        hindrance,
        problem: shown.problem.clone(),
        number: shown.key.as_ref().map(number),
        people,
        own: computers("", own),
    })
}
