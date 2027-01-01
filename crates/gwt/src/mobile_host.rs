//! Host registration lease bookkeeping (Issue #6476).
//!
//! This foundation opens no transport and grants no device authorization. A
//! trusted caller must authenticate coordinator replies. MobileAuthorization's
//! registered mode owns this value under its Host authorization fence and checks
//! final read/input effects, including the native permit acceptance deadline.
//! Network failure/EOF must invalidate it and disable the Host with a new epoch.
//! Renewal polling keeps a ten-second request-start cadence; the runtime must
//! drive it before the first reply too. Actual timers and transport are separate.
//! The credential module provides strict reads and explicit immutable private
//! imports only; neither operation registers or enables this Host.
//! Configuration selects an explicit imported identity from fixed private
//! storage; loading it likewise grants no registration or device authority.

pub mod admin;
pub mod consent;
pub mod credential;
pub mod github;
pub mod handshake;
pub mod host_key;
pub mod link;
pub mod mailbox;
pub mod panel;
pub mod registration_client;
pub mod signal;
pub mod sockets;
pub mod transport;

mod config;
pub use config::{HostConfigError, MobileHostConfig};

use self::registration_client::RegistrationClientError;
use crate::mobile_connection::{AuthorizationError, DeviceUpdateError, MobileAuthorization};
use crate::mobile_coordinator::storage::StoreError;
use std::{
    sync::{Arc, RwLock},
    time::{Duration, Instant},
};
use uuid::Uuid;

/// PC-only view of a paired device. Keep keys and storage fields out of the response.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceSummary {
    pub device_id: String,
    pub name: String,
    pub project: String,
    /// It may open every project of this computer, and not only `project`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub all_projects: bool,
    /// When it was allowed. Two phones can have one name. An earlier gwt says
    /// nothing of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added_at: Option<u64>,
    pub expires_at: u64,
    pub revoked: bool,
}

fn summaries(authority: &MobileAuthorization) -> Vec<DeviceSummary> {
    authority
        .devices()
        .into_iter()
        .map(|device| DeviceSummary {
            device_id: device.id().to_owned(),
            name: device.name().to_owned(),
            project: device.project().to_owned(),
            all_projects: device.has_all_projects(),
            added_at: Some(device.issued_at()),
            expires_at: device.expires_at(),
            revoked: device.is_revoked(),
        })
        .collect()
}

/// The PC's own window for a phone that may get every project.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Widening {
    pub device_id: String,
    /// It is open.
    pub asking: bool,
    /// Why it gave no answer, or why the answer could not be kept, in words.
    pub problem: Option<String>,
}

/// One PC runtime's shared authority. Starts disabled and deliberately cannot
/// be cloned. Trusted PC/transport adapters must use this same authority;
/// obtaining it neither enables access nor authenticates a registration.
#[derive(Default)]
pub struct MobileHost {
    // The sole receiver lives for one registration. Dropping the Host closes it.
    registration: tokio::sync::watch::Sender<()>,
    authorization: Arc<RwLock<MobileAuthorization>>,
    unsaved_revocation: bool,
    // Keep the private device store exclusive across registration restarts.
    device_store: Option<Arc<crate::mobile_coordinator::storage::LockedDirectory>>,
    /// Connections signalled through the person's GitHub, while enabled.
    link: Option<Arc<link::Link>>,
    /// The link stopped last, while it still holds the private directory.
    closing: std::sync::Weak<link::Link>,
    /// Why gwt itself cut every phone off, until the person turns it on again.
    stopped: Option<Stopped>,
    /// gwt left phone connections on and could not turn them on again yet.
    resuming: Option<Resuming>,
    /// Why gwt could not save whether they are on after a restart.
    unsaved_choice: Option<String>,
    widening: Option<Widening>,
}

/// Phone connections were on when gwt ended, and are not on again yet.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Resuming {
    /// Why not, in words, once it was tried.
    pub problem: Option<String>,
    /// gwt tries again by itself.
    pub again: bool,
    #[serde(skip)]
    tries: u32,
}

/// An earlier gwt that an update replaced may hold the private storage for a
/// while. After two minutes the person is asked instead.
const RESUME_TRIES: u32 = 24;
pub const RESUME_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// A change to the allowed phones that could not be saved. gwt then lets no
/// phone in, because a restart would go back to the list on disk.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Stopped {
    pub unsaved: UnsavedChange,
    /// The error of the operating system.
    pub cause: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UnsavedChange {
    EndedAccess,
    AllowedPhone,
    /// Not every access could be ended, so that no key was removed.
    RemovedKeys,
}

/// PC-only snapshot. This flag does not authorize any operation.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileStatus {
    pub enabled: bool,
}

impl MobileHost {
    pub(crate) fn has_registration(&self) -> bool {
        self.registration.receiver_count() != 0
    }

    pub(crate) fn begin_registration(
        &mut self,
    ) -> Result<tokio::sync::watch::Receiver<()>, RegistrationClientError> {
        if self.has_registration() {
            return Err(RegistrationClientError::AlreadyRunning);
        }
        if self.unsaved_revocation {
            return Err(AuthorizationError::Disabled.into());
        }
        Ok(self.registration.subscribe())
    }

    /// Stop PC access. Only a durable snapshot can safely replace the live
    /// device list on a later restore.
    pub fn disable(&mut self) {
        self.stop_link();
        if !self.unsaved_revocation {
            let closing = std::mem::take(&mut self.closing);
            let unsaved_choice = self.unsaved_choice.take();
            *self = Self::default();
            self.closing = closing;
            self.unsaved_choice = unsaved_choice;
            return;
        }
        // Wake the registration task but keep its receiver counted until exit.
        self.registration.send_replace(());
        self.disable_authority();
    }

    /// Whether a link was running.
    fn stop_link(&mut self) -> bool {
        let Some(link) = self.link.take() else {
            return false;
        };
        link.stop();
        self.closing = Arc::downgrade(&link);
        true
    }

    /// Why gwt itself cut every phone off, if it did.
    pub fn stopped(&self) -> Option<&Stopped> {
        self.stopped.as_ref()
    }

    fn disable_authority(&self) {
        self.authorization
            .write()
            .unwrap_or_else(|error| error.into_inner())
            .disable();
    }

    /// Read the live authority, which can retain revocations not yet saved to disk.
    /// An unavailable store must not look like an empty device list.
    pub fn device_summaries(&self) -> Result<Vec<DeviceSummary>, AuthorizationError> {
        self.device_store
            .as_ref()
            .ok_or(AuthorizationError::Unavailable)?
            .checked_path()
            .map_err(|_| AuthorizationError::Unavailable)?;
        let authority = self
            .authorization
            .read()
            .map_err(|_| AuthorizationError::Unavailable)?;
        Ok(summaries(&authority))
    }

    /// The phones and their mailboxes while phone connections are off. `None`
    /// when they were never on, or their files are not to be had now.
    fn link_while_off(
        &mut self,
        home: &std::path::Path,
        setup: impl FnOnce() -> Option<link::LinkSetup>,
    ) -> Option<Arc<link::Link>> {
        if self.link.is_some() || self.device_store.is_some() || self.has_registration() {
            return None;
        }
        if let Some(link) = self.closing.upgrade() {
            return Some(link);
        }
        let opened = link::was_used(home)
            .then(setup)
            .flatten()
            .and_then(|setup| link::Link::open(home, setup).ok())?;
        self.closing = Arc::downgrade(&opened.link);
        Some(opened.link)
    }

    /// Trusted PC only. Keep the revocation even if the private store fails.
    /// A successful return requires a durable snapshot under the original lock.
    pub fn revoke_device(&mut self, device_id: Uuid) -> Result<(), DeviceUpdateError> {
        let store = self
            .device_store
            .as_ref()
            .ok_or(AuthorizationError::Unavailable)?;
        let mut authority = self
            .authorization
            .write()
            .map_err(|_| AuthorizationError::Unavailable)?;
        authority.revoke(&device_id.to_string())?;
        let result = save_devices(store, &authority);
        self.unsaved_revocation = result.is_err();
        if let Err(error) = result {
            authority.disable();
            drop(authority);
            self.stay_off();
            keep_back_words_of(&device_id.to_string());
            if let Some(link) = &self.link {
                link.release_device(&device_id.to_string());
            }
            if self.stop_link() {
                self.stopped = Some(Stopped {
                    unsaved: UnsavedChange::EndedAccess,
                    cause: error.to_string(),
                });
            }
            return Err(DeviceUpdateError::Storage(error));
        }
        drop(authority);
        keep_back_words_of(&device_id.to_string());
        if let Some(link) = &self.link {
            link.release_device(&device_id.to_string());
        }
        Ok(())
    }

    /// The running GitHub-signalled link, if mobile access is enabled.
    pub fn link(&self) -> Option<&Arc<link::Link>> {
        self.link.as_ref()
    }

    /// Trusted PC only: enable access signalled through GitHub (FR-009). The
    /// first call creates this PC's identity in private storage. `home` is the
    /// user's home directory.
    pub fn enable_link(
        &mut self,
        launcher: &crate::mobile_transport::MobileSessionLauncher,
        home: &std::path::Path,
        setup: link::LinkSetup,
    ) -> Result<(), link::LinkError> {
        self.open_link(launcher, home, setup, true)
    }

    fn open_link(
        &mut self,
        launcher: &crate::mobile_transport::MobileSessionLauncher,
        home: &std::path::Path,
        setup: link::LinkSetup,
        by_person: bool,
    ) -> Result<(), link::LinkError> {
        if self.stopped.is_some() {
            if self.unsaved_revocation {
                self.save_ended_access()?;
            } else if self.device_store.is_some() {
                // Another way of ending the access saved it since.
                self.disable();
            }
        }
        if self.link.is_some() || self.device_store.is_some() || self.has_registration() {
            return Err(link::LinkError::AlreadyEnabled);
        }
        if self.unsaved_revocation {
            return Err(AuthorizationError::Disabled.into());
        }
        if self.closing.strong_count() > 0 {
            return Err(link::LinkError::Closing);
        }
        let opened = link::Link::open(home, setup)?;
        // Another gwt may have been told to turn them off until this one got
        // the storage. Nobody else can change it from here on.
        if !by_person && !link::was_left_on(opened.store.path())? {
            return Err(link::LinkError::NotEnabled);
        }
        self.authorization = opened.authorization.clone();
        self.device_store = Some(opened.store.clone());
        self.link = Some(opened.link.clone());
        self.authorization
            .write()
            .map_err(|_| AuthorizationError::Unavailable)?
            .enable();
        opened.link.look_at_port();
        opened.link.start(launcher);
        self.stopped = None;
        self.resuming = None;
        self.unsaved_choice = None;
        if by_person {
            let kept = opened.link.keep_on();
            self.unsaved_choice = kept.err().map(|error| error.to_string());
        }
        Ok(())
    }

    /// The person turned phone connections off: they stay off after a restart.
    pub fn turn_off(&mut self, home: &std::path::Path) {
        self.resuming = None;
        let forgotten = link::forget_on(&link::host_directory(home));
        self.unsaved_choice = forgotten.err().map(|error| error.to_string());
        self.disable();
    }

    /// gwt cut every phone off itself. No restart may undo that.
    fn stay_off(&mut self) {
        self.resuming = None;
        if let Some(store) = &self.device_store {
            let forgotten = link::forget_on(store.path());
            self.unsaved_choice = forgotten.err().map(|error| error.to_string());
        }
    }

    /// Turn phone connections on again if the person had left them on when gwt
    /// ended. Call it once when gwt starts, and again after [`RESUME_WAIT`] as
    /// long as it returns true. The person's own choice meanwhile ends it.
    pub fn resume(
        &mut self,
        launcher: &crate::mobile_transport::MobileSessionLauncher,
        home: &std::path::Path,
        setup: impl FnOnce() -> Option<link::LinkSetup>,
        is_start: bool,
    ) -> bool {
        if is_start && self.link.is_none() && self.stopped.is_none() {
            self.resuming = match link::was_left_on(&link::host_directory(home)) {
                Ok(false) => None,
                Ok(true) => Some(Resuming {
                    problem: None,
                    again: true,
                    tries: 0,
                }),
                Err(error) => Some(Resuming {
                    problem: Some(unusable(&error)),
                    again: false,
                    tries: 0,
                }),
            };
        }
        let Some(tries) = self
            .resuming
            .as_ref()
            .filter(|one| one.again)
            .map(|one| one.tries + 1)
        else {
            return false;
        };
        let Some(setup) = setup() else {
            self.resuming = None;
            return false;
        };
        let (words, is_busy) = match self.open_link(launcher, home, setup, false) {
            Ok(()) => return false,
            Err(link::LinkError::NotEnabled) => {
                self.resuming = None;
                return false;
            }
            Err(error @ link::LinkError::Closing) => (error.to_string(), true),
            Err(link::LinkError::Store(StoreError::Busy)) => (
                "Another gwt on this computer still uses the phone connection.".to_owned(),
                true,
            ),
            Err(error) => (unusable(&error), false),
        };
        let again = is_busy && tries < RESUME_TRIES;
        tracing::warn!(problem = %words, tries, "phone connections could not be turned on again");
        self.resuming = Some(Resuming {
            problem: Some(words),
            again,
            tries,
        });
        again
    }

    /// What could not be saved about being off is tried again whenever the
    /// person looks, as a restart would go by it.
    pub(crate) fn save_off(&mut self, home: &std::path::Path) {
        if self.unsaved_choice.is_some() && self.link.is_none() && self.resuming.is_none() {
            let forgotten = link::forget_on(&link::host_directory(home));
            self.unsaved_choice = forgotten.err().map(|error| error.to_string());
        }
    }

    pub fn resuming(&self) -> Option<&Resuming> {
        self.resuming.as_ref()
    }

    /// Why gwt could not save whether phone connections are on.
    pub fn unsaved_choice(&self) -> Option<&str> {
        self.unsaved_choice.as_deref()
    }

    /// The ended access is only in memory: it goes to disk before any phone
    /// can come back (B4). Then this Host starts over from the saved list.
    fn save_ended_access(&mut self) -> Result<(), DeviceUpdateError> {
        let store = self
            .device_store
            .as_ref()
            .ok_or(AuthorizationError::Unavailable)?;
        let authority = self
            .authorization
            .read()
            .map_err(|_| AuthorizationError::Unavailable)?;
        if let Err(error) = save_devices(store, &authority) {
            if let Some(stopped) = &mut self.stopped {
                stopped.cause = error.to_string();
            }
            return Err(DeviceUpdateError::Storage(error));
        }
        drop(authority);
        self.unsaved_revocation = false;
        self.disable();
        Ok(())
    }

    /// The person's answer in this PC's own window for one waiting phone.
    /// Without an answer the phone keeps waiting.
    pub fn answer_phone(&mut self, request_id: &str, answer: Result<bool, String>, now: u64) {
        let problem = match answer {
            Ok(true) => match self.approve_phone(request_id, now) {
                Ok(_) => return,
                Err(error) => error.to_string(),
            },
            Ok(false) => {
                if let Some(link) = &self.link {
                    link.desk().refuse(request_id);
                }
                return;
            }
            Err(problem) => problem,
        };
        // Without a link nobody waits any more, and the view says why.
        if let Some(link) = &self.link {
            link.desk().ask_again(request_id, problem.clone());
            link.note_failure(problem);
        }
    }

    /// Trusted PC only: approve the waiting phone. Success means that the
    /// device is saved; only then does the phone learn of it.
    fn approve_phone(&mut self, request_id: &str, now: u64) -> Result<String, link::LinkError> {
        let approved = self.approve_waiting_phone(request_id, now);
        if let Err(link::LinkError::Device(DeviceUpdateError::Storage(error))) = &approved {
            // The phone never learned of it, so nothing has to be kept.
            let cause = error.to_string();
            self.stay_off();
            self.disable();
            self.stopped = Some(Stopped {
                unsaved: UnsavedChange::AllowedPhone,
                cause,
            });
        }
        approved
    }

    fn approve_waiting_phone(&self, request_id: &str, now: u64) -> Result<String, link::LinkError> {
        let link = self.link.as_ref().ok_or(link::LinkError::NotEnabled)?;
        let store = self
            .device_store
            .as_ref()
            .ok_or(link::LinkError::NotEnabled)?;
        link.desk()
            .approve(request_id, || {
                let path = store.checked_path()?.join("devices.json");
                let mut authority = self
                    .authorization
                    .write()
                    .map_err(|_| AuthorizationError::Unavailable)?;
                let device = authority.approve_proven(request_id, now)?;
                if let Err(error) = authority.save(&path) {
                    authority.disable();
                    return Err(DeviceUpdateError::Storage(error).into());
                }
                drop(authority);
                link.adopt_device(device.id())?;
                Ok((device.id().to_owned(), device.expires_at()))
            })
            .ok_or(link::LinkError::NoWaitingPhone)?
    }

    /// Trusted PC only: open this PC's own window for a phone that is allowed
    /// one project, and that may get them all. `None` while one is open.
    fn ask_to_widen(&mut self, device_id: Uuid) -> Result<Option<consent::Widen>, String> {
        if self.link.is_none() {
            return Err(link::LinkError::NotEnabled.to_string());
        }
        if self.widening.as_ref().is_some_and(|one| one.asking) {
            return Ok(None);
        }
        let device_id = device_id.to_string();
        let devices = self.device_summaries().map_err(|error| error.to_string())?;
        let device = devices
            .into_iter()
            .find(|one| one.device_id == device_id && !one.revoked)
            .ok_or("Unknown phone.")?;
        if device.all_projects {
            return Ok(None);
        }
        self.widening = Some(Widening {
            device_id: device_id.clone(),
            asking: true,
            problem: None,
        });
        Ok(Some(consent::Widen {
            device_id,
            name: device.name,
        }))
    }

    /// The person's answer in that window. Without one nothing changes, and
    /// the view says why.
    pub fn answer_widening(&mut self, device_id: &str, answer: Result<bool, String>, now: u64) {
        let Some(asked) = self.widening.take_if(|one| one.device_id == device_id) else {
            return;
        };
        let problem = match answer {
            Ok(true) => match self.allow_all_projects(device_id, now) {
                Ok(()) => return,
                Err(error) => error.to_string(),
            },
            Ok(false) => return,
            Err(problem) => problem,
        };
        self.widening = Some(Widening {
            asking: false,
            problem: Some(problem),
            ..asked
        });
    }

    fn allow_all_projects(&self, device_id: &str, now: u64) -> Result<(), DeviceUpdateError> {
        let store = self
            .device_store
            .as_ref()
            .ok_or(AuthorizationError::Unavailable)?;
        let directory = store
            .checked_path()
            .map_err(|error| DeviceUpdateError::Storage(std::io::Error::other(error)))?;
        self.authorization
            .write()
            .map_err(|_| AuthorizationError::Unavailable)?
            .allow_all_projects_and_save(device_id, now, &directory.join("devices.json"))
    }

    pub fn widening(&self) -> Option<&Widening> {
        self.widening.as_ref()
    }

    pub fn refuse_phone(&self, request_id: &str) -> Result<(), link::LinkError> {
        let link = self.link.as_ref().ok_or(link::LinkError::NotEnabled)?;
        link.desk()
            .refuse(request_id)
            .then_some(())
            .ok_or(link::LinkError::NoWaitingPhone)
    }

    pub fn authorization(&self) -> &Arc<RwLock<MobileAuthorization>> {
        &self.authorization
    }
}

fn unusable(error: &dyn std::fmt::Display) -> String {
    format!("gwt could not open its list of allowed phones. {error}")
}

/// Write the device list while the store's own lock still holds.
/// What the phone left for a PM that could not take it yet stays here.
fn keep_back_words_of(device_id: &str) {
    if let Err(error) = crate::overall_pm::delivery::end_phone(device_id) {
        tracing::warn!(%error, "the waiting words of a phone could not be kept back");
    }
}

fn save_devices(
    store: &crate::mobile_coordinator::storage::LockedDirectory,
    authority: &MobileAuthorization,
) -> std::io::Result<()> {
    let directory = store.checked_path().map_err(std::io::Error::other)?;
    authority.save(&directory.join("devices.json"))?;
    store.checked_path().map_err(std::io::Error::other)?;
    Ok(())
}

impl Drop for MobileHost {
    fn drop(&mut self) {
        // Retained connections and queued native workers may outlive the PC
        // runtime. Invalidate them without taking their session locks or RPCs.
        self.disable_authority();
    }
}

const MAX_LEASE_SECS: u64 = 30;
const RENEWAL_INTERVAL_SECS: u64 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LeaseError {
    #[error("mobile registration generation must be non-nil")]
    InvalidRegistration,
    #[error("mobile registration is disabled; a fresh PC enable/registration is required")]
    Disabled,
    #[error("mobile registration clock moved backwards")]
    ClockRollback,
    #[error("mobile Host credential expired")]
    CredentialExpired,
    #[error("mobile registration lease or pending renewal expired")]
    LeaseExpired,
    #[error("mobile registration has no accepted lease")]
    NotRegistered,
    #[error("mobile renewal generation/nonce is stale or already consumed")]
    StaleRenewal,
    #[error("mobile lease TTL must be between 1 and 30 seconds")]
    InvalidTtl,
}

/// Non-secret correlation values, not proof of an authenticated reply.
#[derive(Debug, PartialEq, Eq)]
pub struct RegistrationRenewal {
    generation: Uuid,
    nonce: Uuid,
}

impl RegistrationRenewal {
    pub fn generation(&self) -> Uuid {
        self.generation
    }

    pub fn nonce(&self) -> Uuid {
        self.nonce
    }
}

struct PendingRenewal {
    request: RegistrationRenewal,
    started_at: Instant,
    maximum_deadline: Instant,
}

/// One registration generation, one outstanding renewal and one active lease.
/// Never clone/persist it or accept clocks/registration identity from a client.
/// Terminal failure requires a new value after explicit PC enable; a response
/// cannot revive this generation. Callers must preserve lock order:
/// session -> Host authorization -> lease, with no network wait under the fence.
pub struct RegistrationLease {
    generation: Uuid,
    credential_expires_at: u64,
    last_instant: Instant,
    last_wall: u64,
    next_renewal_at: Instant,
    pending: Option<PendingRenewal>,
    active_until: Option<Instant>,
    disabled: bool,
}

impl RegistrationLease {
    /// `wall` and credential expiry are Unix seconds from trusted Host state.
    pub fn new(
        generation: Uuid,
        credential_expires_at: u64,
        now: Instant,
        wall: u64,
    ) -> Result<Self, LeaseError> {
        if generation.is_nil() {
            return Err(LeaseError::InvalidRegistration);
        }
        if credential_expires_at <= wall {
            return Err(LeaseError::CredentialExpired);
        }
        Ok(Self {
            generation,
            credential_expires_at,
            last_instant: now,
            last_wall: wall,
            next_renewal_at: now,
            pending: None,
            active_until: None,
            disabled: false,
        })
    }

    /// Replace the sole pending request. Older responses cannot consume it.
    pub fn begin_renewal(
        &mut self,
        now: Instant,
        wall: u64,
    ) -> Result<RegistrationRenewal, LeaseError> {
        self.observe(now, wall)?;
        self.next_renewal_at = now + Duration::from_secs(RENEWAL_INTERVAL_SECS);
        let nonce = Uuid::new_v4();
        let request = RegistrationRenewal {
            generation: self.generation,
            nonce,
        };
        self.pending = Some(PendingRenewal {
            request: RegistrationRenewal {
                generation: self.generation,
                nonce,
            },
            started_at: now,
            maximum_deadline: now
                + Duration::from_secs(MAX_LEASE_SECS.min(self.credential_expires_at - wall)),
        });
        Ok(request)
    }

    /// Poll even before the first reply. Observe expiry on every call, but
    /// never replace an unanswered request or extend its original deadline.
    /// Late polls emit one request; replies do not reset the ten-second cadence.
    pub fn poll_renewal(
        &mut self,
        now: Instant,
        wall: u64,
    ) -> Result<Option<RegistrationRenewal>, LeaseError> {
        self.observe(now, wall)?;
        if self.pending.is_some() || now < self.next_renewal_at {
            return Ok(None);
        }
        self.begin_renewal(now, wall).map(Some)
    }

    /// Accept only an authenticated response for the current generation/nonce.
    /// A matching response is consumed even when its TTL is invalid or elapsed.
    /// The deadline starts at the request, never at response arrival.
    pub fn accept_renewal(
        &mut self,
        generation: Uuid,
        nonce: Uuid,
        ttl_secs: u64,
        now: Instant,
        wall: u64,
    ) -> Result<(), LeaseError> {
        self.observe(now, wall)?;
        let Some(pending) = self.pending.as_ref().filter(|pending| {
            pending.request.generation == generation && pending.request.nonce == nonce
        }) else {
            return Err(LeaseError::StaleRenewal);
        };
        let started_at = pending.started_at;
        let maximum_deadline = pending.maximum_deadline;
        self.pending = None;
        if !(1..=MAX_LEASE_SECS).contains(&ttl_secs) {
            return Err(self.close(LeaseError::InvalidTtl));
        }
        let deadline = maximum_deadline.min(started_at + Duration::from_secs(ttl_secs));
        if now >= deadline {
            return Err(self.close(LeaseError::LeaseExpired));
        }
        self.active_until = Some(deadline);
        Ok(())
    }

    /// Check at the synchronous effect while holding the Host authority fence.
    pub fn check(&mut self, now: Instant, wall: u64) -> Result<(), LeaseError> {
        self.checked_deadline(now, wall).map(|_| ())
    }

    /// The absolute request-start deadline, for the final native permit cap.
    pub(crate) fn checked_deadline(
        &mut self,
        now: Instant,
        wall: u64,
    ) -> Result<Instant, LeaseError> {
        self.observe(now, wall)?;
        self.active_until.ok_or(LeaseError::NotRegistered)
    }

    pub(crate) fn active_deadline(&self) -> Option<Instant> {
        self.active_until
    }

    pub fn invalidate(&mut self) {
        self.disabled = true;
        self.pending = None;
        self.active_until = None;
    }

    fn close(&mut self, error: LeaseError) -> LeaseError {
        self.invalidate();
        error
    }

    fn observe(&mut self, now: Instant, wall: u64) -> Result<(), LeaseError> {
        if self.disabled {
            return Err(LeaseError::Disabled);
        }
        if now < self.last_instant || wall < self.last_wall {
            return Err(self.close(LeaseError::ClockRollback));
        }
        self.last_instant = now;
        self.last_wall = wall;
        if wall >= self.credential_expires_at {
            return Err(self.close(LeaseError::CredentialExpired));
        }
        if self.active_until.is_some_and(|deadline| now >= deadline)
            || self
                .pending
                .as_ref()
                .is_some_and(|pending| now >= pending.maximum_deadline)
        {
            return Err(self.close(LeaseError::LeaseExpired));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};
    use uuid::Uuid;

    fn lease(now: Instant, expires_at: u64) -> RegistrationLease {
        RegistrationLease::new(Uuid::new_v4(), expires_at, now, 100).unwrap()
    }

    fn grant(lease: &mut RegistrationLease, now: Instant, wall: u64) {
        let request = lease.begin_renewal(now, wall).unwrap();
        lease
            .accept_renewal(request.generation(), request.nonce(), 30, now, wall)
            .unwrap();
    }

    #[test]
    fn renewal_poll_keeps_pending_deadline_and_request_start_cadence() {
        let now = Instant::now();
        let mut host = lease(now, 200);
        let first = host.begin_renewal(now, 100).unwrap();
        assert_eq!(
            host.poll_renewal(now + Duration::from_secs(10), 110),
            Ok(None)
        );
        assert_eq!(
            host.poll_renewal(now + Duration::from_secs(20), 120),
            Ok(None)
        );
        host.accept_renewal(
            first.generation(),
            first.nonce(),
            30,
            now + Duration::from_secs(20),
            120,
        )
        .unwrap();
        let next = host
            .poll_renewal(now + Duration::from_secs(20), 120)
            .unwrap()
            .unwrap();
        assert_ne!(next.nonce(), first.nonce());
        assert_eq!(
            host.poll_renewal(now + Duration::from_secs(20), 120),
            Ok(None)
        );
        host.accept_renewal(
            next.generation(),
            next.nonce(),
            30,
            now + Duration::from_secs(20),
            120,
        )
        .unwrap();
        assert_eq!(
            host.poll_renewal(now + Duration::from_secs(29), 129),
            Ok(None)
        );
        assert!(host
            .poll_renewal(now + Duration::from_secs(30), 130)
            .unwrap()
            .is_some());
    }

    #[test]
    fn renewal_poll_observes_idle_expiry_and_clock_failure_before_due() {
        let now = Instant::now();
        let mut host = lease(now, 200);
        host.begin_renewal(now, 100).unwrap();
        assert_eq!(
            host.poll_renewal(now + Duration::from_secs(20), 120),
            Ok(None)
        );
        assert_eq!(
            host.poll_renewal(now + Duration::from_secs(30), 130),
            Err(LeaseError::LeaseExpired)
        );
        assert_eq!(
            host.poll_renewal(now + Duration::from_secs(31), 131),
            Err(LeaseError::Disabled)
        );
        let mut host = lease(now, 105);
        grant(&mut host, now, 100);
        assert_eq!(
            host.poll_renewal(now + Duration::from_secs(5), 105),
            Err(LeaseError::CredentialExpired)
        );
        let mut host = lease(now, 200);
        grant(&mut host, now, 100);
        assert_eq!(host.poll_renewal(now, 99), Err(LeaseError::ClockRollback));
    }

    #[test]
    fn grant_deadline_starts_at_request_and_fresh_registration_recovers() {
        let now = Instant::now();
        let mut host = lease(now, 200);
        assert_eq!(host.check(now, 100), Err(LeaseError::NotRegistered));
        let request = host.begin_renewal(now, 100).unwrap();
        host.accept_renewal(
            request.generation(),
            request.nonce(),
            30,
            now + Duration::from_secs(20),
            120,
        )
        .unwrap();
        assert_eq!(host.check(now + Duration::from_secs(29), 129), Ok(()));
        assert_eq!(
            host.check(now + Duration::from_secs(30), 130),
            Err(LeaseError::LeaseExpired)
        );
        assert_eq!(
            host.begin_renewal(now + Duration::from_secs(31), 131),
            Err(LeaseError::Disabled)
        );
        let mut fresh = lease(now + Duration::from_secs(31), 200);
        grant(&mut fresh, now + Duration::from_secs(31), 131);
        assert_eq!(fresh.check(now + Duration::from_secs(32), 132), Ok(()));
    }

    #[test]
    fn renewal_consumes_only_the_current_generation_and_nonce_once() {
        let now = Instant::now();
        let mut host = lease(now, 200);
        grant(&mut host, now, 100);
        let old = host
            .begin_renewal(now + Duration::from_secs(10), 110)
            .unwrap();
        let current = host
            .begin_renewal(now + Duration::from_secs(11), 111)
            .unwrap();
        assert_ne!(old.nonce(), current.nonce());
        assert_eq!(
            host.accept_renewal(
                old.generation(),
                old.nonce(),
                30,
                now + Duration::from_secs(12),
                112
            ),
            Err(LeaseError::StaleRenewal)
        );
        assert_eq!(
            host.accept_renewal(
                Uuid::new_v4(),
                current.nonce(),
                30,
                now + Duration::from_secs(12),
                112
            ),
            Err(LeaseError::StaleRenewal)
        );
        host.accept_renewal(
            current.generation(),
            current.nonce(),
            30,
            now + Duration::from_secs(13),
            113,
        )
        .unwrap();
        assert_eq!(
            host.accept_renewal(
                current.generation(),
                current.nonce(),
                30,
                now + Duration::from_secs(14),
                114
            ),
            Err(LeaseError::StaleRenewal)
        );
        assert_eq!(host.check(now + Duration::from_secs(40), 140), Ok(()));
        assert_eq!(
            host.check(now + Duration::from_secs(41), 141),
            Err(LeaseError::LeaseExpired)
        );
    }

    #[test]
    fn expired_pending_or_active_registration_cannot_be_renewed() {
        let now = Instant::now();
        let mut pending = lease(now, 200);
        let request = pending.begin_renewal(now, 100).unwrap();
        assert_eq!(
            pending.begin_renewal(now + Duration::from_secs(30), 130),
            Err(LeaseError::LeaseExpired)
        );
        assert_eq!(
            pending.accept_renewal(
                request.generation(),
                request.nonce(),
                30,
                now + Duration::from_secs(31),
                131
            ),
            Err(LeaseError::Disabled)
        );

        let mut active = lease(now, 200);
        grant(&mut active, now, 100);
        let request = active
            .begin_renewal(now + Duration::from_secs(20), 120)
            .unwrap();
        assert_eq!(
            active.accept_renewal(
                Uuid::new_v4(),
                request.nonce(),
                30,
                now + Duration::from_secs(30),
                130
            ),
            Err(LeaseError::LeaseExpired)
        );
        assert_eq!(
            active.accept_renewal(
                request.generation(),
                request.nonce(),
                30,
                now + Duration::from_secs(31),
                131
            ),
            Err(LeaseError::Disabled)
        );
    }

    #[test]
    fn credential_expiry_caps_grants_and_invalid_registration_is_rejected() {
        let now = Instant::now();
        assert!(matches!(
            RegistrationLease::new(Uuid::nil(), 200, now, 100),
            Err(LeaseError::InvalidRegistration)
        ));
        assert!(matches!(
            RegistrationLease::new(Uuid::new_v4(), 100, now, 100),
            Err(LeaseError::CredentialExpired)
        ));
        let mut host = lease(now, 115);
        let request = host.begin_renewal(now, 100).unwrap();
        host.accept_renewal(
            request.generation(),
            request.nonce(),
            30,
            now + Duration::from_secs(10),
            110,
        )
        .unwrap();
        assert_eq!(host.check(now + Duration::from_secs(14), 114), Ok(()));
        // Monotonic expiry also caps the grant when wall time advances slowly.
        assert_eq!(
            host.check(now + Duration::from_secs(15), 114),
            Err(LeaseError::LeaseExpired)
        );
        let mut expired = lease(now, 115);
        assert_eq!(
            expired.begin_renewal(now + Duration::from_secs(10), 115),
            Err(LeaseError::CredentialExpired)
        );
    }

    #[test]
    fn invalid_or_already_elapsed_grant_is_terminal() {
        let now = Instant::now();
        for ttl in [0, 31] {
            let mut host = lease(now, 200);
            grant(&mut host, now, 100);
            let request = host
                .begin_renewal(now + Duration::from_secs(10), 110)
                .unwrap();
            assert_eq!(
                host.accept_renewal(
                    request.generation(),
                    request.nonce(),
                    ttl,
                    now + Duration::from_secs(11),
                    111
                ),
                Err(LeaseError::InvalidTtl)
            );
            assert_eq!(
                host.accept_renewal(
                    request.generation(),
                    request.nonce(),
                    30,
                    now + Duration::from_secs(12),
                    112
                ),
                Err(LeaseError::Disabled)
            );
        }
        let mut host = lease(now, 200);
        let request = host.begin_renewal(now, 100).unwrap();
        assert_eq!(
            host.accept_renewal(
                request.generation(),
                request.nonce(),
                5,
                now + Duration::from_secs(6),
                106
            ),
            Err(LeaseError::LeaseExpired)
        );
        assert_eq!(
            host.begin_renewal(now + Duration::from_secs(7), 107),
            Err(LeaseError::Disabled)
        );
    }

    #[test]
    fn clock_rollback_and_explicit_invalidation_never_resurrect_registration() {
        let now = Instant::now();
        let mut wall = lease(now, 200);
        grant(&mut wall, now, 100);
        wall.check(now + Duration::from_secs(2), 102).unwrap();
        assert_eq!(
            wall.begin_renewal(now + Duration::from_secs(3), 101),
            Err(LeaseError::ClockRollback)
        );
        assert_eq!(
            wall.check(now + Duration::from_secs(4), 104),
            Err(LeaseError::Disabled)
        );
        let mut monotonic = lease(now, 200);
        grant(&mut monotonic, now, 100);
        monotonic.check(now + Duration::from_secs(2), 102).unwrap();
        assert_eq!(
            monotonic.check(now + Duration::from_secs(1), 103),
            Err(LeaseError::ClockRollback)
        );
        let mut disabled = lease(now, 200);
        let request = disabled.begin_renewal(now, 100).unwrap();
        disabled.invalidate();
        assert_eq!(
            disabled.accept_renewal(request.generation(), request.nonce(), 30, now, 100),
            Err(LeaseError::Disabled)
        );
    }
}
