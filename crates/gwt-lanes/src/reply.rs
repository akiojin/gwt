use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex};

/// How an order ended, as seen by whoever sent it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome<A> {
    Answered(A),
    /// The lane never looked at the order. Sending it again is safe.
    NotTaken,
    /// The lane started on the order and gave no answer. It may or may not
    /// have taken effect, so check before sending it again.
    Unknown,
}

type Receiver<A> = Box<dyn FnOnce(Outcome<A>) + Send>;

/// The sender's receiver, shared by the [`Reply`] and the lane. Whoever comes
/// first uses it up, so a sender hears exactly once even if the thread that
/// holds the reply never moves again.
pub(crate) struct Slip<A> {
    receiver: Mutex<Option<Receiver<A>>>,
}

impl<A> Slip<A> {
    fn finish(&self, outcome: Outcome<A>) {
        let receiver = self.lock().take();
        if let Some(receiver) = receiver {
            // The receiver is the sender's code. Its panic is not the lane's,
            // and this also runs while a panicking lane unwinds.
            let _ = catch_unwind(AssertUnwindSafe(move || receiver(outcome)));
        }
    }

    pub(crate) fn give_up(&self) {
        self.finish(Outcome::Unknown);
    }

    pub(crate) fn is_open(&self) -> bool {
        self.lock().is_some()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Receiver<A>>> {
        self.receiver
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// The way back to whoever sent an order. It may be kept and answered on a
/// later event, for example once a save finished. Dropping it answers too.
pub struct Reply<A> {
    slip: Arc<Slip<A>>,
    taken: bool,
}

impl<A> Reply<A> {
    pub(crate) fn new(receiver: impl FnOnce(Outcome<A>) + Send + 'static) -> Self {
        Self {
            slip: Arc::new(Slip {
                receiver: Mutex::new(Some(Box::new(receiver))),
            }),
            taken: false,
        }
    }

    pub(crate) fn take(&mut self) -> Arc<Slip<A>> {
        self.taken = true;
        Arc::clone(&self.slip)
    }

    pub fn answer(self, answer: A) {
        self.slip.finish(Outcome::Answered(answer));
    }
}

impl<A> Drop for Reply<A> {
    fn drop(&mut self) {
        self.slip.finish(if self.taken {
            Outcome::Unknown
        } else {
            Outcome::NotTaken
        });
    }
}
