use serde::{Deserialize, Serialize};

use crate::Moment;

/// Why an attempt failed. The PM hears it with every failure (FR-013).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cause {
    /// A tool refused to work: a limit, a sign-in, a model that is gone.
    Unavailable,
    /// The agent finished, and gwt's own link to it was broken.
    Infrastructure,
    /// The agent finished, and its work was not good enough.
    Work,
    /// Nothing shows that the agent finished, for example a window that is gone.
    Unknown,
}

/// A tool said no, and gwt itself saw it say so. What a screen seemed to show,
/// or a guess, must not become one of these (FR-048).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refusal {
    /// The account of the tool that refused.
    pub account: String,
    /// What it said, in a form that may be shown.
    pub reason: String,
    /// When it will work again, if the tool said that.
    pub until: Option<Moment>,
}

/// What is known about how an attempt ended without success.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ending {
    pub refusal: Option<Refusal>,
    /// There is evidence that the agent came to its end.
    pub finished: bool,
    /// A fault of gwt's link to the agent was recorded.
    pub link_fault: bool,
}

impl Ending {
    /// FR-047: a refusal is looked at first. FR-049: then the rest, in this order.
    pub fn cause(&self) -> Cause {
        match self {
            Self {
                refusal: Some(_), ..
            } => Cause::Unavailable,
            Self {
                finished: false, ..
            } => Cause::Unknown,
            Self {
                link_fault: true, ..
            } => Cause::Infrastructure,
            _ => Cause::Work,
        }
    }
}
