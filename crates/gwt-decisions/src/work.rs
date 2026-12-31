use serde::{Deserialize, Serialize};

use crate::{Cause, Ending, Moment, Refusal};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// Failed attempts an Issue may have before it needs attention.
    pub attempts: u32,
    /// How often the PM alone may bring an Issue back before a person must.
    pub pm_resumes: u32,
    /// The pause before the first automatic retry. It doubles each time, up to
    /// `longest_pause`.
    pub first_pause: u64,
    pub longest_pause: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            attempts: 3,
            pm_resumes: 2,
            first_pause: 60,
            longest_pause: 30 * 60,
        }
    }
}

impl Settings {
    fn pause(&self, before: u32) -> u64 {
        1u64.checked_shl(before)
            .and_then(|times| self.first_pause.checked_mul(times))
            .map_or(self.longest_pause, |pause| pause.min(self.longest_pause))
    }
}

/// Where a queued Issue stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// May start as soon as there is room and nothing else holds it back.
    Queued,
    Running,
    /// Starts again by itself at `at`, set up exactly as before.
    Retry {
        at: Moment,
    },
    /// A tool refused. It is tried again at `at`. This is not a failure of the
    /// Issue and uses up no attempt (FR-043, FR-046).
    StartWait {
        refusal: Refusal,
        at: Moment,
        /// Refusals in a row that did not say when to come back.
        tries: u32,
    },
    /// The work was not good enough. The PM decides how to go on (FR-014).
    WithPm,
    /// The attempts are used up. Only an explicit resume moves it (FR-068).
    NeedsAttention {
        cause: Cause,
    },
}

/// Who asks for something.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum By {
    Person,
    /// The PM, and any other agent.
    Pm,
}

/// Something the PM is told, once (FR-023).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tell {
    Started,
    Failed { cause: Cause, attempts: u32 },
    WaitingToStart { refusal: Refusal },
    NeedsAttention { cause: Cause, attempts: u32 },
}

/// The request does not fit where the Issue stands. Nothing was changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotNow {
    /// Out of date, or a repeat of something already done.
    OutOfPlace,
    /// Its time has not come.
    TooEarly,
    /// The PM has brought it back often enough. A person must do it.
    OnlyAPerson,
}

/// One queued Issue and what became of its attempts. Whoever works on it, the
/// attempts are those of the Issue (FR-012). Keep it until the Issue is merged:
/// taking an Issue out of the queue and putting it back must not clear it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Work {
    phase: Phase,
    /// Failed attempts since the last resume. Refusals are not among them.
    attempts: u32,
    /// Resumes by the PM since a person last resumed it.
    pm_resumes: u32,
}

impl Default for Work {
    fn default() -> Self {
        Self::new()
    }
}

impl Work {
    pub fn new() -> Self {
        Self {
            phase: Phase::Queued,
            attempts: 0,
            pm_resumes: 0,
        }
    }

    pub fn phase(&self) -> &Phase {
        &self.phase
    }

    pub fn attempts(&self) -> u32 {
        self.attempts
    }

    pub fn pm_resumes(&self) -> u32 {
        self.pm_resumes
    }

    /// Whether the Issue itself allows a start, and if not, from when.
    pub fn may_start(&self, now: Moment) -> Result<(), Option<Moment>> {
        match self.phase {
            Phase::Queued => Ok(()),
            Phase::Retry { at } | Phase::StartWait { at, .. } if at <= now => Ok(()),
            Phase::Retry { at } | Phase::StartWait { at, .. } => Err(Some(at)),
            Phase::Running | Phase::WithPm | Phase::NeedsAttention { .. } => Err(None),
        }
    }

    /// The agent was started and took the work.
    pub fn started(&mut self, now: Moment) -> Result<Vec<Tell>, NotNow> {
        self.check_start(now)?;
        self.phase = Phase::Running;
        Ok(vec![Tell::Started])
    }

    /// The start was tried, and a tool refused.
    pub fn refused(
        &mut self,
        refusal: Refusal,
        now: Moment,
        settings: &Settings,
    ) -> Result<Vec<Tell>, NotNow> {
        self.check_start(now)?;
        Ok(self.wait_to_start(refusal, now, settings))
    }

    /// The agent is gone and the work is not done.
    pub fn failed(
        &mut self,
        ending: Ending,
        now: Moment,
        settings: &Settings,
    ) -> Result<Vec<Tell>, NotNow> {
        if self.phase != Phase::Running {
            return Err(NotNow::OutOfPlace);
        }
        let cause = ending.cause();
        if let Some(refusal) = ending.refusal {
            return Ok(self.wait_to_start(refusal, now, settings));
        }
        let earlier = self.attempts;
        self.attempts += 1;
        let attempts = self.attempts;
        let mut tell = vec![Tell::Failed { cause, attempts }];
        self.phase = if attempts >= settings.attempts {
            tell.push(Tell::NeedsAttention { cause, attempts });
            Phase::NeedsAttention { cause }
        } else if cause == Cause::Work {
            Phase::WithPm
        } else {
            Phase::Retry {
                at: now.saturating_add(settings.pause(earlier)),
            }
        };
        Ok(tell)
    }

    /// The PM or a person decided how to go on after work that was not good
    /// enough. The attempts so far still count.
    pub fn decided(&mut self) -> Result<(), NotNow> {
        if self.phase != Phase::WithPm {
            return Err(NotNow::OutOfPlace);
        }
        self.phase = Phase::Queued;
        Ok(())
    }

    /// Brings back an Issue that needs attention. It gets a full set of attempts
    /// again.
    pub fn resume(&mut self, by: By, settings: &Settings) -> Result<(), NotNow> {
        if !matches!(self.phase, Phase::NeedsAttention { .. }) {
            return Err(NotNow::OutOfPlace);
        }
        self.pm_resumes = match by {
            By::Person => 0,
            By::Pm if self.pm_resumes >= settings.pm_resumes => {
                return Err(NotNow::OnlyAPerson);
            }
            By::Pm => self.pm_resumes + 1,
        };
        self.attempts = 0;
        self.phase = Phase::Queued;
        Ok(())
    }

    fn check_start(&self, now: Moment) -> Result<(), NotNow> {
        self.may_start(now).map_err(|from| match from {
            Some(_) => NotNow::TooEarly,
            None => NotNow::OutOfPlace,
        })
    }

    fn wait_to_start(&mut self, refusal: Refusal, now: Moment, settings: &Settings) -> Vec<Tell> {
        let (known, earlier) = match &self.phase {
            Phase::StartWait {
                refusal: before,
                tries,
                ..
            } => (*before == refusal, *tries),
            _ => (false, 0),
        };
        // A time that has passed says nothing about when to come back.
        let (at, tries) = match refusal.until.filter(|until| *until > now) {
            Some(until) => (until, 0),
            None => (now.saturating_add(settings.pause(earlier)), earlier + 1),
        };
        let tell = if known {
            Vec::new()
        } else {
            vec![Tell::WaitingToStart {
                refusal: refusal.clone(),
            }]
        };
        self.phase = Phase::StartWait { refusal, at, tries };
        tell
    }
}
