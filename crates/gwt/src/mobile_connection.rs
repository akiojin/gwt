//! Transport-independent mobile device authorization (Issue #6476).
//!
//! This module does not open a listener or enable remote access. Its owner must
//! keep approval/revocation on the trusted PC control plane, persist device
//! snapshots securely, and use an authenticated encrypted transport. Browser
//! keys use WebCrypto ECDSA P-256/SHA-256 with raw SEC1 public keys and r||s
//! signatures; the Host never receives a device's private key.

use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{self, Read},
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Condvar, Mutex, MutexGuard, RwLock, Weak,
    },
    time::Instant,
};

use crate::mobile_host::{
    credential::LoadedHostCredential, LeaseError, RegistrationLease, RegistrationRenewal,
};
use crate::mobile_input_permit::NativeInputPermit;
use gwt_core::repo_hash::ProjectKey;
use ring::signature::{UnparsedPublicKey, ECDSA_P256_SHA256_FIXED};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zeroize::Zeroizing;

const PAIRING_TTL_SECS: u64 = 300;
const CHALLENGE_TTL_SECS: u64 = 60;
const SESSION_TTL_SECS: u64 = 300;
const DEVICE_TTL_SECS: u64 = 90 * 24 * 60 * 60;
const MAX_PENDING_PAIRINGS: usize = 8;
const MAX_CHALLENGES: usize = 64;
const MAX_CHALLENGES_PER_DEVICE: usize = 4;
const MAX_DEVICES: usize = 64;
/// A phone that changes networks may still have its last connections open.
const MAX_CONNECTIONS_PER_DEVICE: usize = 4;
const MAX_SNAPSHOT_BYTES: u64 = 128 * 1024;

/// Non-secret identity of the Host and its trusted HTTPS coordinator origin.
/// Credential rotation preserves this binding; changing either part requires
/// new pairing rather than transplanting existing approvals.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "StoredHostBinding")]
pub struct HostBinding {
    host_id: String,
    coordinator_origin: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredHostBinding {
    host_id: String,
    coordinator_origin: String,
}

impl HostBinding {
    pub(crate) fn host_id(&self) -> &str {
        &self.host_id
    }

    /// Normalized `https://host[:port]` origin of the coordinator.
    pub(crate) fn coordinator_origin(&self) -> &str {
        &self.coordinator_origin
    }

    pub fn new(host_id: &str, coordinator_origin: &str) -> io::Result<Self> {
        let host_id = Uuid::parse_str(host_id)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid mobile Host ID"))?;
        let coordinator_origin = normalize_coordinator_origin(coordinator_origin)?;
        Ok(Self {
            host_id: host_id.to_string(),
            coordinator_origin,
        })
    }
}

pub(crate) fn normalize_coordinator_origin(coordinator_origin: &str) -> io::Result<String> {
    let origin = reqwest::Url::parse(coordinator_origin)
        .ok()
        .filter(|url| {
            url.scheme() == "https"
                    && url.host_str().is_some()
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.path() == "/"
                    && url.query().is_none()
                    && url.fragment().is_none()
                    // URL parsing removes empty userinfo and dot segments.
                    // An origin must contain only its original authority.
                    && coordinator_origin.split_once("://").is_some_and(|(_, rest)| {
                        !rest.strip_suffix('/').unwrap_or(rest).contains(['@', '/', '\\'])
                    })
                    && coordinator_origin.trim() == coordinator_origin
                    && !coordinator_origin.chars().any(char::is_control)
        })
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid mobile coordinator origin",
            )
        })?;
    Ok(origin.origin().ascii_serialization())
}

impl TryFrom<StoredHostBinding> for HostBinding {
    type Error = io::Error;

    fn try_from(stored: StoredHostBinding) -> Result<Self, Self::Error> {
        Self::new(&stored.host_id, &stored.coordinator_origin)
    }
}

fn deserialize_host_binding<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<HostBinding>, D::Error> {
    // Missing is legacy schema1; an explicitly present null is never a binding.
    HostBinding::deserialize(deserializer).map(Some)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredDevices {
    schema_version: u32,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_host_binding"
    )]
    host_binding: Option<HostBinding>,
    devices: Vec<DeviceRecord>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AuthorizationError {
    #[error("mobile access is disabled")]
    Disabled,
    #[error("mobile registration rejected: {0}; explicitly register from the PC again after repairing the cause")]
    Registration(LeaseError),
    #[error("unknown pairing request or authentication challenge")]
    UnknownRequest,
    #[error("unknown paired device")]
    UnknownDevice,
    #[error("invalid device record")]
    InvalidDevice,
    #[error("public key is already paired")]
    DuplicateKey,
    #[error("mobile authorization capacity reached")]
    Capacity,
    #[error("credential expired or clock moved before issuance")]
    Expired,
    #[error("device revoked")]
    Revoked,
    #[error("device is not authorized for this project")]
    WrongProject,
    #[error("mobile input belongs to a different Host; reconnect through the current Host")]
    WrongHost,
    #[error("mobile peer binding mismatch; reconnect using a fresh peer-bound challenge")]
    WrongPeer,
    #[error("invalid device signature")]
    InvalidSignature,
    #[error("session belongs to a previous Host epoch")]
    StaleSession,
    #[error("command sequence is repeated or out of order")]
    Replay,
    #[error("mobile authorization synchronization is unavailable")]
    Unavailable,
    #[error("mobile input was abandoned with an unknown physical outcome; do not retry")]
    AbandonedUnknown,
    #[error("native owner does not support revocable mobile input; reconnect after the project owner restarts with the current gwt")]
    UnsupportedNativeOwner,
}

/// Authorization rejection does not write; a storage error disables access.
#[derive(Debug, thiserror::Error)]
pub enum DeviceUpdateError {
    #[error(transparent)]
    Authorization(#[from] AuthorizationError),
    #[error("could not persist mobile device authorization: {0}")]
    Storage(#[source] io::Error),
}

/// Durable public metadata only. Revocation tombstones survive snapshot restore.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceRecord {
    id: String,
    name: String,
    public_key: Vec<u8>,
    project: String,
    issued_at: u64,
    expires_at: u64,
    revoked: bool,
    /// Every project of this computer, and not only `project`. Phones that the
    /// person allowed for one project stay there until the person says so.
    /// Kept in a file of its own ([`ALL_PROJECTS_FILE`]): an earlier gwt would
    /// not read a list with a field it does not know, and let no phone in.
    #[serde(skip)]
    all_projects: bool,
}

impl DeviceRecord {
    pub(crate) fn public_key(&self) -> &[u8] {
        &self.public_key
    }
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn project(&self) -> &str {
        &self.project
    }
    /// When the person allowed it.
    pub fn issued_at(&self) -> u64 {
        self.issued_at
    }
    pub fn expires_at(&self) -> u64 {
        self.expires_at
    }
    pub fn is_revoked(&self) -> bool {
        self.revoked
    }
    pub fn has_all_projects(&self) -> bool {
        self.all_projects
    }

    fn check(&self, project: &ProjectKey, now: u64) -> Result<(), AuthorizationError> {
        if self.revoked {
            return Err(AuthorizationError::Revoked);
        }
        check_time(self.issued_at, self.expires_at, now)?;
        if !self.all_projects && self.project != project.as_str() {
            return Err(AuthorizationError::WrongProject);
        }
        Ok(())
    }
}

/// A request identifier is not a device credential or permission to connect.
#[derive(Debug, Clone)]
pub struct PendingPairing {
    pub id: String,
    pub name: String,
    pub project: ProjectKey,
    pub expires_at: u64,
}

struct Pairing {
    request: PendingPairing,
    public_key: Vec<u8>,
    issued_at: u64,
    peer: Option<PairingProof>,
}

/// A pairing invite for the PC to show. The Host keeps only its digest
/// ([`Self::invite_id`], by which the coordinator names a claim) and expiry.
pub struct IssuedInvite {
    pub secret: Zeroizing<[u8; 32]>,
    pub invite_id: [u8; 32],
    pub expires_at: u64,
}

struct Invite {
    expires_at: u64,
    claimed_by: Option<Uuid>,
    used: bool,
}

/// A peer-bound pairing request: approvable only after the device signed these
/// exact bytes on this same peer, and only from this same peer.
struct PairingProof {
    binding: PeerBinding,
    signing_payload: Vec<u8>,
    proven: bool,
}

/// Connection-specific public identity supplied by the trusted Host adapter.
/// The adapter must first validate the actual DTLS certificates against these
/// SHA-256 fingerprints. Constructing this value is not peer verification or
/// proof that a connection/registration lease is still live. Never deserialize
/// it from a mobile request or persist it as part of a device approval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerBinding {
    host: HostBinding,
    connection_id: Uuid,
    host_fingerprint: [u8; 32],
    mobile_fingerprint: [u8; 32],
}

impl PeerBinding {
    pub fn new(
        host: HostBinding,
        connection_id: Uuid,
        host_fingerprint: [u8; 32],
        mobile_fingerprint: [u8; 32],
    ) -> Result<Self, AuthorizationError> {
        if connection_id.is_nil() || host_fingerprint == [0; 32] || mobile_fingerprint == [0; 32] {
            return Err(AuthorizationError::WrongPeer);
        }
        Ok(Self {
            host,
            connection_id,
            host_fingerprint,
            mobile_fingerprint,
        })
    }
}

/// Sign these exact bytes, without reserializing them on the client.
#[derive(Debug)]
pub struct AuthenticationChallenge {
    pub id: String,
    pub signing_payload: Vec<u8>,
}

struct Challenge {
    public: AuthenticationChallenge,
    peer_binding: Option<PeerBinding>,
    device_id: String,
    project: ProjectKey,
    issued_at: u64,
    expires_at: u64,
}

/// Host-only, non-cloneable session. Never deserialize client-supplied sessions.
#[derive(Debug)]
pub struct AuthenticatedSession {
    peer_binding: Option<PeerBinding>,
    host_epoch: Uuid,
    device_id: String,
    project: ProjectKey,
    issued_at: u64,
    expires_at: u64,
    next_sequence: u64,
}

/// Host-only connection shared as `Arc<MobileConnection>` across queued work.
/// Every reference uses the same session sequence and Host revocation state.
/// This does not register a client, open a transport, or enable mobile access.
pub struct MobileConnection {
    authorization: Arc<RwLock<MobileAuthorization>>,
    session: Mutex<AuthenticatedSession>,
    next_ticket: AtomicU64,
    current_turn: Mutex<u64>,
    turns_changed: Condvar,
    order_failed: AtomicBool,
    native_revocation: Arc<NativeRevocation>,
}

#[derive(Default)]
struct NativeRevocation {
    revoked: AtomicBool,
    permits: Mutex<Vec<Weak<NativeInputPermit>>>,
}

impl NativeRevocation {
    fn register(&self, permit: &Arc<NativeInputPermit>) -> Result<(), AuthorizationError> {
        let mut permits = self
            .permits
            .lock()
            .map_err(|_| AuthorizationError::Unavailable)?;
        if self.revoked.load(Ordering::Acquire) {
            permit.revoke();
            return Err(AuthorizationError::Revoked);
        }
        permits.retain(|permit| permit.strong_count() != 0);
        permits.push(Arc::downgrade(permit));
        Ok(())
    }

    fn revoke(&self) {
        self.revoked.store(true, Ordering::Release);
        // Only short registration code takes this mutex, never a native worker
        // or an RPC. Poisoning must also revoke every retained permit.
        let mut permits = self
            .permits
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        for permit in permits.drain(..).filter_map(|permit| permit.upgrade()) {
            permit.revoke();
        }
    }
}

impl MobileConnection {
    /// The trusted Host adapter supplies its single shared authority and a
    /// session authenticated on this connection. Never accept client sessions.
    /// PC control-plane mutations take this same authority's write lock.
    pub fn new(
        authorization: Arc<RwLock<MobileAuthorization>>,
        session: AuthenticatedSession,
    ) -> Self {
        let native_revocation = Arc::new(NativeRevocation::default());
        if let Ok(authority) = authorization.read() {
            let runtime = authority.runtime.lock();
            if !runtime
                .as_ref()
                .is_ok_and(|runtime| runtime.enabled && runtime.host_epoch == session.host_epoch)
                || authority
                    .devices
                    .get(&session.device_id)
                    .is_none_or(|device| device.revoked)
            {
                native_revocation.revoke();
            }
            let mut connections = authority
                .native_connections
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            connections.retain(|(_, connection)| connection.strong_count() != 0);
            connections.push((
                session.device_id.clone(),
                Arc::downgrade(&native_revocation),
            ));
            // The newest stay.
            let earlier = connections
                .iter()
                .rev()
                .filter(|(device, _)| *device == session.device_id)
                .skip(MAX_CONNECTIONS_PER_DEVICE);
            for connection in earlier.filter_map(|(_, connection)| connection.upgrade()) {
                connection.revoke();
            }
        } else {
            native_revocation.revoke();
        }
        Self {
            authorization,
            session: Mutex::new(session),
            next_ticket: AtomicU64::new(0),
            current_turn: Mutex::new(0),
            turns_changed: Condvar::new(),
            order_failed: AtomicBool::new(false),
            native_revocation,
        }
    }

    /// Whether half of the session's life is over, so that the phone should
    /// prove its key again to keep the connection.
    pub(crate) fn renewal_due(&self, now: u64) -> bool {
        self.session.lock().is_ok_and(|session| {
            now >= session.issued_at + (session.expires_at - session.issued_at) / 2
        })
    }

    /// A fresh challenge for the same device on the same verified peer.
    pub(crate) fn challenge_renewal(
        &self,
        peer: &PeerBinding,
        now: u64,
    ) -> Result<AuthenticationChallenge, AuthorizationError> {
        self.challenge_again(None, peer, now)
    }

    /// The same for another project, which the phone wants to go on with.
    pub(crate) fn challenge_for(
        &self,
        project: &ProjectKey,
        peer: &PeerBinding,
        now: u64,
    ) -> Result<AuthenticationChallenge, AuthorizationError> {
        self.challenge_again(Some(project), peer, now)
    }

    fn challenge_again(
        &self,
        project: Option<&ProjectKey>,
        peer: &PeerBinding,
        now: u64,
    ) -> Result<AuthenticationChallenge, AuthorizationError> {
        let (session, mut authority) = self.lock_for_renewal(peer)?;
        let claimed = authority.reconnects.contains_key(&peer.connection_id);
        if !claimed {
            authority.claim_reconnect(&session.device_id, peer.connection_id, now)?;
        }
        let project = project.unwrap_or(&session.project);
        let challenge = authority.challenge_peer_bound(&session.device_id, project, peer, now);
        if !claimed {
            authority.reconnects.remove(&peer.connection_id);
        }
        challenge
    }

    /// The challenge never left this PC: another may take its place.
    pub(crate) fn drop_challenge(&self, challenge_id: &str) {
        if let Ok(mut authority) = self.authorization.write() {
            authority.challenges.remove(challenge_id);
        }
    }

    /// Extend the session by one more proof of the device key. Its device,
    /// Project, peer and input sequence stay; a revoked or expired device, or
    /// a session that already ended, cannot be renewed.
    pub(crate) fn renew(
        &self,
        challenge_id: &str,
        peer: &PeerBinding,
        signature: &[u8],
        now: u64,
    ) -> Result<(), AuthorizationError> {
        let (mut session, mut authority) = self.lock_for_renewal(peer)?;
        drop(authority.check_session(&session, &session.project, || now)?);
        let renewed = authority.authenticate_peer_bound(challenge_id, peer, signature, now)?;
        if renewed.device_id != session.device_id || renewed.project != session.project {
            return Err(AuthorizationError::WrongPeer);
        }
        session.issued_at = renewed.issued_at;
        session.expires_at = renewed.expires_at;
        Ok(())
    }

    /// The connection of the same phone for `project`, by its proof of a
    /// [`Self::challenge_for`]. This one stays what it is for work on its way.
    pub(crate) fn go_on_with(
        &self,
        project: &ProjectKey,
        challenge_id: &str,
        peer: &PeerBinding,
        signature: &[u8],
        now: u64,
    ) -> Result<Self, AuthorizationError> {
        let (session, mut authority) = self.lock_for_renewal(peer)?;
        drop(authority.check_session(&session, &session.project, || now)?);
        let next = authority.authenticate_peer_bound(challenge_id, peer, signature, now)?;
        if next.device_id != session.device_id || next.project != *project {
            return Err(AuthorizationError::WrongPeer);
        }
        drop((session, authority));
        Ok(Self::new(self.authorization.clone(), next))
    }

    /// Whether the person allowed this phone every project of this computer.
    pub(crate) fn has_all_projects(&self) -> bool {
        let device_id = self.device_id();
        self.authorization.read().is_ok_and(|authority| {
            (authority.devices.get(&device_id)).is_some_and(DeviceRecord::has_all_projects)
        })
    }

    fn lock_for_renewal(
        &self,
        peer: &PeerBinding,
    ) -> Result<
        (
            std::sync::MutexGuard<'_, AuthenticatedSession>,
            std::sync::RwLockWriteGuard<'_, MobileAuthorization>,
        ),
        AuthorizationError,
    > {
        let session = self
            .session
            .lock()
            .map_err(|_| AuthorizationError::Unavailable)?;
        let authority = self
            .authorization
            .write()
            .map_err(|_| AuthorizationError::Unavailable)?;
        if self.native_revocation.revoked.load(Ordering::Acquire) {
            return Err(AuthorizationError::Revoked);
        }
        if session.peer_binding.as_ref() != Some(peer) {
            return Err(AuthorizationError::WrongPeer);
        }
        Ok((session, authority))
    }

    /// The paired device behind this connection; naming it grants nothing.
    pub(crate) fn device_id(&self) -> String {
        self.session
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .device_id
            .clone()
    }

    /// Runtime provenance only; it grants nothing.
    pub(crate) fn belongs_to(&self, authority: &Arc<RwLock<MobileAuthorization>>) -> bool {
        Arc::ptr_eq(&self.authorization, authority)
    }

    /// Authorize a peer-bound read without consuming an input sequence.
    /// Session and authority locks cover the synchronous effect, just as for
    /// input. Registered mode checks its lease under the same fence. The adapter
    /// must check the live client and Project/pane payload allowlist inside
    /// `effect`, then synchronously accept
    /// the DataChannel write. Peer equality alone proves none of those checks.
    /// Do not await, enqueue a later unauthenticated effect, or reenter these locks.
    pub fn with_authorized_read<T>(
        &self,
        project: &ProjectKey,
        peer: &PeerBinding,
        now: impl FnOnce() -> u64,
        effect: impl FnOnce() -> Result<T, AuthorizationError>,
    ) -> Result<T, AuthorizationError> {
        let session = self
            .session
            .lock()
            .map_err(|_| AuthorizationError::Unavailable)?;
        let authorization = self
            .authorization
            .read()
            .map_err(|_| AuthorizationError::Unavailable)?;
        if self.native_revocation.revoked.load(Ordering::Acquire) {
            return Err(AuthorizationError::Revoked);
        }
        if session.peer_binding.as_ref() != Some(peer) {
            return Err(AuthorizationError::WrongPeer);
        }
        let (_runtime, _) = authorization.check_session(&session, project, now)?;
        effect()
    }

    /// Call at the synchronous effect, never just to enqueue it. Read trusted
    /// Host time after both locks, including time spent waiting for them.
    /// Neither callback may reenter this connection or mutate its authority;
    /// never call dispatch while holding that authority's write lock.
    /// The adapter must also recheck the live client and current Project binding.
    /// Native owner RPC must instead use `MobileInputRequest::authorize_native_with`
    /// and the shared permit, never retain this synchronous fence while waiting.
    pub fn dispatch<T>(
        &self,
        project: &ProjectKey,
        sequence: u64,
        now: impl FnOnce() -> u64,
        effect: impl FnOnce() -> T,
    ) -> Result<T, AuthorizationError> {
        // Waiters on this session must not retain a Host read lock and delay
        // revocation. Poisoned state is never recovered as valid authority.
        let mut session = self
            .session
            .lock()
            .map_err(|_| AuthorizationError::Unavailable)?;
        let authorization = self
            .authorization
            .read()
            .map_err(|_| AuthorizationError::Unavailable)?;
        authorization.dispatch_with_clock(&mut session, project, sequence, now, effect)
    }
}

/// Internal scheduling order only, never accepted sequence or authorization.
#[doc(hidden)]
pub struct MobileInputTurn {
    connection: Arc<MobileConnection>,
    ticket: u64,
    finished: bool,
}

impl MobileInputTurn {
    pub fn wait(&self) -> Result<(), AuthorizationError> {
        self.wait_with_observer(|| {})
    }

    #[doc(hidden)]
    pub fn wait_with_observer(&self, on_wait: impl FnOnce()) -> Result<(), AuthorizationError> {
        let mut turn = self
            .connection
            .current_turn
            .lock()
            .map_err(|_| AuthorizationError::Unavailable)?;
        let mut on_wait = Some(on_wait);
        loop {
            if self.connection.order_failed.load(Ordering::Acquire) {
                return Err(AuthorizationError::Unavailable);
            }
            if *turn == self.ticket {
                return Ok(());
            }
            if let Some(on_wait) = on_wait.take() {
                on_wait();
            }
            turn = self
                .connection
                .turns_changed
                .wait(turn)
                .map_err(|_| AuthorizationError::Unavailable)?;
        }
    }

    pub fn finish(mut self) -> Result<(), AuthorizationError> {
        let mut turn = self
            .connection
            .current_turn
            .lock()
            .map_err(|_| AuthorizationError::Unavailable)?;
        if *turn != self.ticket {
            return Err(AuthorizationError::Unavailable);
        }
        *turn = turn.checked_add(1).ok_or(AuthorizationError::Unavailable)?;
        self.finished = true;
        self.connection.turns_changed.notify_all();
        Ok(())
    }
}

impl Drop for MobileInputTurn {
    fn drop(&mut self) {
        if !self.finished {
            // A dropped/failed worker must not strand a ticket gap or allow an
            // out-of-order operation. A fresh authenticated connection is needed.
            self.connection.order_failed.store(true, Ordering::Release);
            self.connection.turns_changed.notify_all();
        }
    }
}

/// Host-only terminal input; never deserialize a connection from wire data.
/// Share this immutable request with `Arc` so queueing cannot replace its
/// payload or fork the session sequence. It deliberately cannot carry generic
/// Frontend events or the asynchronously submitted PaneSendInput command.
pub struct MobileInputRequest {
    connection: Arc<MobileConnection>,
    client_id: String,
    project: ProjectKey,
    sequence: u64,
    window_id: String,
    data: String,
    /// Held until the request is done with, whatever its outcome.
    place: Option<tokio::sync::OwnedSemaphorePermit>,
}

impl std::fmt::Debug for MobileInputRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MobileInputRequest").finish_non_exhaustive()
    }
}

impl MobileInputRequest {
    /// The trusted encrypted transport supplies its authenticated connection
    /// and unique live client registration, with the command's wire sequence.
    pub fn new(
        connection: Arc<MobileConnection>,
        client_id: String,
        project: ProjectKey,
        sequence: u64,
        window_id: String,
        data: String,
    ) -> Self {
        Self {
            connection,
            client_id,
            project,
            sequence,
            window_id,
            data,
            place: None,
        }
    }

    /// Occupy one of the session's places for as long as this request lives.
    pub(crate) fn with_place(mut self, place: tokio::sync::OwnedSemaphorePermit) -> Self {
        self.place = Some(place);
        self
    }

    pub fn client_id(&self) -> &str {
        &self.client_id
    }
    pub fn project(&self) -> &ProjectKey {
        &self.project
    }

    /// Check runtime provenance only; final effects still require the existing
    /// session, registration, Project, sequence and revocation checks.
    pub fn belongs_to_host(&self, authority: &Arc<RwLock<MobileAuthorization>>) -> bool {
        self.connection.belongs_to(authority)
    }

    #[doc(hidden)]
    pub fn book_turn(&self) -> Result<MobileInputTurn, AuthorizationError> {
        if self.connection.order_failed.load(Ordering::Acquire) {
            return Err(AuthorizationError::Unavailable);
        }
        let ticket = loop {
            let current = self.connection.next_ticket.load(Ordering::Acquire);
            let next = current
                .checked_add(1)
                .ok_or(AuthorizationError::Unavailable)?;
            if self
                .connection
                .next_ticket
                .compare_exchange_weak(current, next, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                break current;
            }
        };
        Ok(MobileInputTurn {
            connection: self.connection.clone(),
            ticket,
            finished: false,
        })
    }

    #[doc(hidden)]
    pub fn window_id(&self) -> &str {
        &self.window_id
    }

    #[doc(hidden)]
    pub fn data(&self) -> &str {
        &self.data
    }

    /// Create an unarmed native permit. Registration grants no input authority,
    /// but lets revoke interrupt even a preparation whose owner never replies.
    #[doc(hidden)]
    pub fn native_permit(&self) -> Result<Arc<NativeInputPermit>, AuthorizationError> {
        let permit = NativeInputPermit::new().map_err(|_| AuthorizationError::Unavailable)?;
        self.connection.native_revocation.register(&permit)?;
        Ok(permit)
    }

    /// An unknown result ends this connection's input stream. Recovery needs a
    /// fresh authenticated connection, never a replay of the abandoned request.
    #[doc(hidden)]
    pub fn abandon_native(&self) {
        self.connection.order_failed.store(true, Ordering::Release);
        self.connection.native_revocation.revoke();
        self.connection.turns_changed.notify_all();
    }

    /// Consume the sequence and arm one immutable native input under the short
    /// Host/session fence. The physical owner accepts it using its shared CAS;
    /// no network wait or physical write belongs in this authorization callback.
    #[doc(hidden)]
    pub fn authorize_native(
        &self,
        permit: &NativeInputPermit,
        current_project: impl FnOnce() -> Option<ProjectKey>,
        now: impl FnOnce() -> u64,
    ) -> Result<(), AuthorizationError> {
        self.authorize_native_with(current_project, now, |issued, expires, time, deadline| {
            permit
                .arm_until(issued, expires, time, deadline)
                .map_err(|_| AuthorizationError::Unavailable)
        })
    }

    /// A trusted adapter can add its short client-binding fence around arming.
    /// Lock order is session, Host authority, authorization runtime, client
    /// binding, atomic arm. Forward the absolute registration deadline into
    /// `NativeInputPermit::arm_until`; never restart its remaining duration.
    #[doc(hidden)]
    pub fn authorize_native_with<T>(
        &self,
        current_project: impl FnOnce() -> Option<ProjectKey>,
        now: impl FnOnce() -> u64,
        arm: impl FnOnce(u64, u64, u64, Option<Instant>) -> Result<T, AuthorizationError>,
    ) -> Result<T, AuthorizationError> {
        let mut session = self
            .connection
            .session
            .lock()
            .map_err(|_| AuthorizationError::Unavailable)?;
        let authority = self
            .connection
            .authorization
            .read()
            .map_err(|_| AuthorizationError::Unavailable)?;
        let (runtime, time) = authority.check_session(&session, &self.project, now)?;
        let registration_deadline = match &runtime.registration {
            RegistrationMode::Legacy => None,
            RegistrationMode::Required { lease, .. } => Some(
                lease
                    .as_ref()
                    .and_then(|lease| lease.active_deadline())
                    .ok_or(AuthorizationError::Disabled)?,
            ),
        };
        let issued_at = session.issued_at;
        let expires_at = session.expires_at.min(
            authority
                .devices
                .get(&session.device_id)
                .map_or(0, |device| device.expires_at),
        );
        consume_sequence(&mut session, self.sequence)?;
        if current_project().as_ref() != Some(&self.project) {
            return Err(AuthorizationError::WrongProject);
        }
        arm(issued_at, expires_at, time, registration_deadline)
    }

    /// Accept an operation at final synchronous dispatch, using current time
    /// after the authorization locks. Retain those locks until the effect ends.
    /// Recheck the live client here, and the current window owner in `effect`.
    /// Neither callback may reenter this connection or its Host writer.
    /// A rejected live binding also consumes this attempted command sequence.
    pub fn dispatch<T>(
        &self,
        current_project: impl FnOnce() -> Option<ProjectKey>,
        now: impl FnOnce() -> u64,
        effect: impl FnOnce(&str, &str) -> Result<T, AuthorizationError>,
    ) -> Result<T, AuthorizationError> {
        self.connection
            .dispatch(&self.project, self.sequence, now, || {
                if current_project().as_ref() != Some(&self.project) {
                    return Err(AuthorizationError::WrongProject);
                }
                effect(&self.window_id, &self.data)
            })?
    }
}

fn consume_sequence(
    session: &mut AuthenticatedSession,
    sequence: u64,
) -> Result<(), AuthorizationError> {
    if sequence != session.next_sequence {
        return Err(AuthorizationError::Replay);
    }
    session.next_sequence = sequence.checked_add(1).ok_or(AuthorizationError::Replay)?;
    Ok(())
}

enum RegistrationMode {
    Legacy,
    Required {
        project: ProjectKey,
        lease: Option<RegistrationLease>,
    },
}

struct AuthorizationRuntime {
    enabled: bool,
    host_epoch: Uuid,
    registration: RegistrationMode,
}

impl AuthorizationRuntime {
    fn disable(&mut self) {
        self.enabled = false;
        self.host_epoch = Uuid::new_v4();
        if let RegistrationMode::Required {
            lease: Some(lease), ..
        } = &mut self.registration
        {
            lease.invalidate();
        }
    }

    fn lease_mut(&mut self) -> Result<&mut RegistrationLease, LeaseError> {
        match &mut self.registration {
            RegistrationMode::Required {
                lease: Some(lease), ..
            } => Ok(lease),
            _ => Err(LeaseError::NotRegistered),
        }
    }

    fn check_project(&self, project: &ProjectKey) -> Result<(), AuthorizationError> {
        match &self.registration {
            RegistrationMode::Required {
                project: registered,
                ..
            } if registered != project => Err(AuthorizationError::WrongProject),
            _ => Ok(()),
        }
    }
}

/// A single authority per Host, shared behind its owner's synchronization fence.
/// Cloning it would fork replay/revocation state, so it deliberately has no Clone.
pub struct MobileAuthorization {
    runtime: Mutex<AuthorizationRuntime>,
    host_binding: Option<HostBinding>,
    devices: HashMap<String, DeviceRecord>,
    pending: HashMap<String, Pairing>,
    invites: HashMap<[u8; 32], Invite>,
    /// Connections the coordinator announced as an approved device's
    /// reconnect, by connection ID: the only device each may authenticate.
    reconnects: HashMap<Uuid, String>,
    challenges: HashMap<String, Challenge>,
    native_connections: Mutex<Vec<(String, Weak<NativeRevocation>)>>,
}

impl Default for MobileAuthorization {
    fn default() -> Self {
        Self {
            runtime: Mutex::new(AuthorizationRuntime {
                enabled: false,
                host_epoch: Uuid::new_v4(),
                registration: RegistrationMode::Legacy,
            }),
            host_binding: None,
            devices: HashMap::new(),
            pending: HashMap::new(),
            invites: HashMap::new(),
            reconnects: HashMap::new(),
            challenges: HashMap::new(),
            native_connections: Mutex::default(),
        }
    }
}

impl MobileAuthorization {
    /// Only the trusted PC control plane may enable access or approve devices.
    pub fn enable(&mut self) {
        if let Ok(runtime) = self.runtime.get_mut() {
            if matches!(runtime.registration, RegistrationMode::Legacy) {
                runtime.enabled = true;
            }
        }
    }

    pub fn disable(&mut self) {
        self.revoke_native_connections(None);
        self.runtime
            .get_mut()
            .unwrap_or_else(|error| error.into_inner())
            .disable();
        self.pending.clear();
        self.invites.clear();
        self.reconnects.clear();
        self.challenges.clear();
    }

    /// Whether the Host currently accepts mobile access. Registered mode turns
    /// this on only after an accepted renewal; final effects still check the
    /// lease, so this is a status read, not an authorization.
    pub fn is_enabled(&self) -> bool {
        self.runtime.lock().is_ok_and(|runtime| runtime.enabled)
    }

    /// Explicit PC enable intent for one imported Host/Project. Disables the
    /// Host, selects registered mode (no legacy `enable()` fallback) and
    /// returns the fresh Host epoch the coordinator registration must carry.
    /// Parsing the credential is not registration authentication.
    pub fn prepare_registration(
        &mut self,
        credential: &LoadedHostCredential,
    ) -> Result<Uuid, AuthorizationError> {
        self.disable();
        let runtime = self
            .runtime
            .get_mut()
            .map_err(|_| AuthorizationError::Unavailable)?;
        runtime.registration = RegistrationMode::Required {
            project: credential.project().clone(),
            lease: None,
        };
        if self.host_binding.as_ref() != Some(credential.binding()) {
            return Err(AuthorizationError::WrongPeer);
        }
        Ok(runtime.host_epoch)
    }

    /// Start the lease for the coordinator's registration generation. The
    /// trusted transport must have authenticated the coordinator. Only the
    /// still-prepared registration of `host_epoch` qualifies: any disable or
    /// earlier lease since `prepare_registration` disables and refuses, because
    /// the coordinator recorded that epoch.
    pub fn enable_registered(
        &mut self,
        credential: &LoadedHostCredential,
        host_epoch: Uuid,
        generation: Uuid,
        now: Instant,
        wall: u64,
    ) -> Result<RegistrationRenewal, AuthorizationError> {
        let binding_matches = self.host_binding.as_ref() == Some(credential.binding());
        let runtime = self
            .runtime
            .get_mut()
            .map_err(|_| AuthorizationError::Unavailable)?;
        let prepared = matches!(
            &runtime.registration,
            RegistrationMode::Required { project, lease: None } if project == credential.project()
        );
        if !(prepared && binding_matches && !runtime.enabled && runtime.host_epoch == host_epoch) {
            self.disable();
            return Err(AuthorizationError::StaleSession);
        }
        let mut lease = RegistrationLease::new(generation, credential.expires_at(), now, wall)
            .map_err(AuthorizationError::Registration)?;
        let request = lease
            .begin_renewal(now, wall)
            .map_err(AuthorizationError::Registration)?;
        runtime.registration = RegistrationMode::Required {
            project: credential.project().clone(),
            lease: Some(lease),
        };
        Ok(request)
    }

    /// Start one renewal under the PC authority writer; send outside the lock.
    pub fn begin_registration_renewal(
        &mut self,
        now: Instant,
        wall: u64,
    ) -> Result<RegistrationRenewal, AuthorizationError> {
        let runtime = self
            .runtime
            .get_mut()
            .map_err(|_| AuthorizationError::Unavailable)?;
        let result = runtime
            .lease_mut()
            .and_then(|lease| lease.begin_renewal(now, wall));
        match result {
            Ok(request) => Ok(request),
            Err(error) => {
                runtime.disable();
                self.revoke_native_connections(None);
                Err(AuthorizationError::Registration(error))
            }
        }
    }

    /// Poll from the trusted Host actor, including while awaiting its first
    /// authenticated reply. Send any returned request outside this writer.
    /// This does not create a timer or authenticate a reply. Terminal lease
    /// errors invalidate the epoch and native permits under the same fence.
    /// An invalidated lease keeps its closed epoch; legacy authority is unchanged.
    pub fn poll_registration(
        &mut self,
        now: Instant,
        wall: u64,
    ) -> Result<Option<RegistrationRenewal>, AuthorizationError> {
        let runtime = self
            .runtime
            .get_mut()
            .map_err(|_| AuthorizationError::Unavailable)?;
        if matches!(runtime.registration, RegistrationMode::Legacy) {
            return Err(AuthorizationError::Registration(LeaseError::NotRegistered));
        }
        match runtime
            .lease_mut()
            .and_then(|lease| lease.poll_renewal(now, wall))
        {
            Ok(request) => Ok(request),
            Err(error) => {
                if error != LeaseError::Disabled {
                    runtime.disable();
                    self.revoke_native_connections(None);
                }
                Err(AuthorizationError::Registration(error))
            }
        }
    }

    /// Consume only an authenticated response for the current one-shot request.
    /// A stale reply cannot disable a valid newer request or revive a closed one.
    pub fn accept_registration(
        &mut self,
        generation: Uuid,
        nonce: Uuid,
        ttl_secs: u64,
        now: Instant,
        wall: u64,
    ) -> Result<(), AuthorizationError> {
        let runtime = self
            .runtime
            .get_mut()
            .map_err(|_| AuthorizationError::Unavailable)?;
        let result = runtime
            .lease_mut()
            .and_then(|lease| lease.accept_renewal(generation, nonce, ttl_secs, now, wall));
        match result {
            Ok(()) => {
                runtime.enabled = true;
                Ok(())
            }
            Err(LeaseError::StaleRenewal) => {
                Err(AuthorizationError::Registration(LeaseError::StaleRenewal))
            }
            Err(error) => {
                runtime.disable();
                self.revoke_native_connections(None);
                Err(AuthorizationError::Registration(error))
            }
        }
    }

    fn check_runtime(
        &self,
        runtime: &mut AuthorizationRuntime,
        now: Instant,
        wall: u64,
    ) -> Result<(), AuthorizationError> {
        if !runtime.enabled {
            return Err(AuthorizationError::Disabled);
        }
        let result = match &mut runtime.registration {
            RegistrationMode::Legacy => Ok(()),
            RegistrationMode::Required { lease, .. } => lease
                .as_mut()
                .ok_or(LeaseError::NotRegistered)
                .and_then(|lease| lease.check(now, wall)),
        };
        if let Err(error) = result {
            runtime.disable();
            self.revoke_native_connections(None);
            return Err(AuthorizationError::Registration(error));
        }
        Ok(())
    }

    fn check_enabled_at(&self, wall: u64) -> Result<(), AuthorizationError> {
        let mut runtime = self
            .runtime
            .lock()
            .map_err(|_| AuthorizationError::Unavailable)?;
        self.check_runtime(&mut runtime, Instant::now(), wall)
    }

    fn check_registered_project(&self, project: &ProjectKey) -> Result<(), AuthorizationError> {
        let runtime = self
            .runtime
            .lock()
            .map_err(|_| AuthorizationError::Unavailable)?;
        runtime.check_project(project)
    }

    pub fn devices(&self) -> Vec<&DeviceRecord> {
        let mut devices: Vec<_> = self.devices.values().collect();
        devices.sort_by(|a, b| a.id.cmp(&b.id));
        devices
    }

    pub fn request_pairing(
        &mut self,
        name: &str,
        public_key: &[u8],
        project: ProjectKey,
        now: u64,
    ) -> Result<PendingPairing, AuthorizationError> {
        self.insert_pairing(name, public_key, project, None, now)
            .map(|(request, _)| request)
    }

    /// A new pairing invite from the PC control plane. Its secret is never
    /// kept here; the invite is forgotten on expiry or with the Host epoch.
    pub fn issue_invite(&mut self, now: u64) -> Result<IssuedInvite, AuthorizationError> {
        use ring::rand::SecureRandom;
        self.check_enabled_at(now)?;
        self.invites.retain(|_, invite| now < invite.expires_at);
        if self.invites.len() >= MAX_PENDING_PAIRINGS {
            return Err(AuthorizationError::Capacity);
        }
        let mut secret = Zeroizing::new([0; 32]);
        ring::rand::SystemRandom::new()
            .fill(secret.as_mut_slice())
            .map_err(|_| AuthorizationError::Unavailable)?;
        let invite_id: [u8; 32] = ring::digest::digest(&ring::digest::SHA256, secret.as_slice())
            .as_ref()
            .try_into()
            .expect("SHA-256 digest is 32 bytes");
        let expires_at = deadline(now, PAIRING_TTL_SECS)?;
        self.invites.insert(
            invite_id,
            Invite {
                expires_at,
                claimed_by: None,
                used: false,
            },
        );
        Ok(IssuedInvite {
            secret,
            invite_id,
            expires_at,
        })
    }

    /// Bind an invite the coordinator reports claimed to that one connection.
    /// A claimed invite stays until expiry so it can never be claimed again.
    pub fn claim_invite(
        &mut self,
        invite_id: [u8; 32],
        connection_id: Uuid,
        now: u64,
    ) -> Result<(), AuthorizationError> {
        self.check_enabled_at(now)?;
        let invite = self
            .invites
            .get_mut(&invite_id)
            .ok_or(AuthorizationError::UnknownRequest)?;
        if now >= invite.expires_at {
            return Err(AuthorizationError::Expired);
        }
        if connection_id.is_nil() || invite.claimed_by.is_some() {
            return Err(AuthorizationError::WrongPeer);
        }
        invite.claimed_by = Some(connection_id);
        Ok(())
    }

    /// Pairing request on the exact verified transport peer. The device must
    /// prove possession of `public_key` by signing the returned exact bytes on
    /// this same peer ([`Self::prove_pairing`]) before the PC can approve it
    /// from this same peer ([`Self::approve_peer_bound`]). One pending request
    /// per connection, and only once per invite this connection claimed
    /// ([`Self::claim_invite`]); retries start from a new PC invite.
    pub fn request_pairing_peer_bound(
        &mut self,
        name: &str,
        public_key: &[u8],
        project: ProjectKey,
        peer: &PeerBinding,
        now: u64,
    ) -> Result<(PendingPairing, AuthenticationChallenge), AuthorizationError> {
        self.insert_pairing(name, public_key, project, Some(peer), now)
            .map(|(request, signing_payload)| {
                let challenge = AuthenticationChallenge {
                    id: request.id.clone(),
                    signing_payload: signing_payload.expect("peer-bound pairing signs"),
                };
                (request, challenge)
            })
    }

    fn insert_pairing(
        &mut self,
        name: &str,
        public_key: &[u8],
        project: ProjectKey,
        peer: Option<&PeerBinding>,
        now: u64,
    ) -> Result<(PendingPairing, Option<Vec<u8>>), AuthorizationError> {
        self.check_enabled_at(now)?;
        self.check_registered_project(&project)?;
        validate_identity(name, public_key)?;
        if peer.is_some_and(|peer| self.host_binding.as_ref() != Some(&peer.host)) {
            return Err(AuthorizationError::WrongPeer);
        }
        if self.devices.values().any(|d| d.public_key == public_key) {
            return Err(AuthorizationError::DuplicateKey);
        }
        self.pending.retain(|_, p| now < p.request.expires_at);
        if self.pending.len() >= MAX_PENDING_PAIRINGS
            || peer.is_some_and(|peer| {
                self.pending.values().any(|p| {
                    p.peer
                        .as_ref()
                        .is_some_and(|bound| bound.binding.connection_id == peer.connection_id)
                })
            })
        {
            return Err(AuthorizationError::Capacity);
        }
        let invite = match peer {
            Some(peer) => Some(
                self.invites
                    .iter()
                    .find(|(_, invite)| {
                        invite.claimed_by == Some(peer.connection_id)
                            && !invite.used
                            && now < invite.expires_at
                    })
                    .map(|(id, _)| *id)
                    .ok_or(AuthorizationError::UnknownRequest)?,
            ),
            None => None,
        };
        let request = PendingPairing {
            id: Uuid::new_v4().to_string(),
            name: name.to_string(),
            project,
            expires_at: deadline(now, PAIRING_TTL_SECS)?,
        };
        let proof = match peer {
            Some(peer) => {
                use ring::rand::SecureRandom;
                let host_epoch = self
                    .runtime
                    .lock()
                    .map_err(|_| AuthorizationError::Unavailable)?
                    .host_epoch;
                let mut nonce = [0; 32];
                ring::rand::SystemRandom::new()
                    .fill(&mut nonce)
                    .map_err(|_| AuthorizationError::Unavailable)?;
                // Fixed tuple order is the wire signing contract, domain
                // separated from gwt-mobile-auth-v*. The browser validates
                // every field against its own bootstrap/peer descriptions.
                let signing_payload = serde_json::to_vec(&(
                    "gwt-mobile-pair-v1",
                    "pc-host",
                    "mobile-client",
                    &peer.host,
                    host_epoch.to_string(),
                    hex::encode(ring::digest::digest(&ring::digest::SHA256, public_key)),
                    name,
                    request.project.as_str(),
                    peer.connection_id.to_string(),
                    hex::encode(peer.host_fingerprint),
                    hex::encode(peer.mobile_fingerprint),
                    hex::encode(nonce),
                    &request.id,
                    now,
                    request.expires_at,
                ))
                .expect("string/integer tuple is serializable");
                Some(PairingProof {
                    binding: peer.clone(),
                    signing_payload,
                    proven: false,
                })
            }
            None => None,
        };
        if let Some(invite) = invite {
            self.invites
                .get_mut(&invite)
                .expect("claimed invite was found above")
                .used = true;
        }
        let signing_payload = proof.as_ref().map(|proof| proof.signing_payload.clone());
        self.pending.insert(
            request.id.clone(),
            Pairing {
                request: request.clone(),
                public_key: public_key.to_vec(),
                issued_at: now,
                peer: proof,
            },
        );
        Ok((request, signing_payload))
    }

    /// Verify the device's possession proof for a peer-bound pairing request.
    /// Any failure consumes the request; only a proven request reaches the PC.
    pub fn prove_pairing(
        &mut self,
        request_id: &str,
        peer: &PeerBinding,
        signature: &[u8],
        now: u64,
    ) -> Result<PendingPairing, AuthorizationError> {
        self.check_enabled_at(now)?;
        let mut pending = self
            .pending
            .remove(request_id)
            .ok_or(AuthorizationError::UnknownRequest)?;
        let proof = pending
            .peer
            .as_mut()
            .filter(|proof| !proof.proven && &proof.binding == peer)
            .ok_or(AuthorizationError::WrongPeer)?;
        check_time(pending.issued_at, pending.request.expires_at, now)?;
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, &pending.public_key)
            .verify(&proof.signing_payload, signature)
            .map_err(|_| AuthorizationError::InvalidSignature)?;
        proof.proven = true;
        let request = pending.request.clone();
        self.pending.insert(request.id.clone(), pending);
        Ok(request)
    }

    /// Call only after the PC user explicitly approves this exact request/key.
    /// Peer-bound requests are rejected here; use [`Self::approve_peer_bound`].
    pub fn approve(
        &mut self,
        request_id: &str,
        now: u64,
    ) -> Result<DeviceRecord, AuthorizationError> {
        self.approve_pairing(request_id, None, now)
    }

    /// PC approval of a proven peer-bound request, from that same peer only.
    /// The saved device keeps the key/Project, never the connection binding.
    pub fn approve_peer_bound(
        &mut self,
        request_id: &str,
        peer: &PeerBinding,
        now: u64,
    ) -> Result<DeviceRecord, AuthorizationError> {
        self.approve_pairing(request_id, Some(peer), now)
    }

    /// Approve a proven peer-bound request for the PC control plane, which
    /// holds no peer. The pairing's own task withdraws the request when the
    /// phone ends the connection or the code's time is over
    /// ([`Self::close_pairing_connection`]). The window it is allowed in names
    /// every project of this computer.
    pub(crate) fn approve_proven(
        &mut self,
        request_id: &str,
        now: u64,
    ) -> Result<DeviceRecord, AuthorizationError> {
        let peer = self
            .pending
            .get(request_id)
            .ok_or(AuthorizationError::UnknownRequest)?
            .peer
            .as_ref()
            .map(|proof| proof.binding.clone())
            .ok_or(AuthorizationError::WrongPeer)?;
        let mut device = self.approve_peer_bound(request_id, &peer, now)?;
        self.allow_all_projects(device.id(), now)?;
        device.all_projects = true;
        Ok(device)
    }

    fn approve_pairing(
        &mut self,
        request_id: &str,
        peer: Option<&PeerBinding>,
        now: u64,
    ) -> Result<DeviceRecord, AuthorizationError> {
        self.check_enabled_at(now)?;
        let bound = self
            .pending
            .get(request_id)
            .ok_or(AuthorizationError::UnknownRequest)?
            .peer
            .as_ref();
        let matches = match (bound, peer) {
            (None, None) => true,
            (Some(bound), Some(peer)) => bound.proven && &bound.binding == peer,
            _ => false,
        };
        if !matches {
            return Err(AuthorizationError::WrongPeer);
        }
        let pending = self
            .pending
            .remove(request_id)
            .ok_or(AuthorizationError::UnknownRequest)?;
        check_time(pending.issued_at, pending.request.expires_at, now)?;
        if self
            .devices
            .values()
            .any(|d| d.public_key == pending.public_key)
        {
            return Err(AuthorizationError::DuplicateKey);
        }
        if self.devices.len() >= MAX_DEVICES {
            // A revoked device can never connect again. Its record makes room;
            // one that only expired stays, since the PC user still has to
            // revoke its access at GitHub.
            let oldest_revoked = self
                .devices
                .values()
                .filter(|device| device.revoked)
                .min_by_key(|device| (device.issued_at, &device.id))
                .map(|device| device.id.clone())
                .ok_or(AuthorizationError::Capacity)?;
            self.devices.remove(&oldest_revoked);
        }
        let device = DeviceRecord {
            // The phone knows this random ID from the challenge it signed. If
            // its connection broke before the approval, it still finds its way
            // back, by the same proof of its key as any later connection.
            id: pending.request.id,
            name: pending.request.name,
            public_key: pending.public_key,
            project: pending.request.project.to_string(),
            issued_at: now,
            expires_at: deadline(now, DEVICE_TTL_SECS)?,
            revoked: false,
            all_projects: false,
        };
        self.devices.insert(device.id.clone(), device.clone());
        Ok(device)
    }

    /// The trusted owner must durably save the snapshot before acknowledging revocation.
    pub fn revoke(&mut self, device_id: &str) -> Result<(), AuthorizationError> {
        self.devices
            .get_mut(device_id)
            .ok_or(AuthorizationError::UnknownDevice)?
            .revoked = true;
        self.revoke_native_connections(Some(device_id));
        self.challenges
            .retain(|_, challenge| challenge.device_id != device_id);
        Ok(())
    }

    /// Call only after the person allowed this phone every project, in this
    /// PC's own window. The owner saves it before the phone may use it.
    pub(crate) fn allow_all_projects(
        &mut self,
        device_id: &str,
        now: u64,
    ) -> Result<(), AuthorizationError> {
        let device = self
            .devices
            .get_mut(device_id)
            .ok_or(AuthorizationError::UnknownDevice)?;
        if device.revoked {
            return Err(AuthorizationError::Revoked);
        }
        check_time(device.issued_at, device.expires_at, now)?;
        device.all_projects = true;
        Ok(())
    }

    /// The same, kept on disk. Nothing changes for the phone unless it is.
    pub(crate) fn allow_all_projects_and_save(
        &mut self,
        device_id: &str,
        now: u64,
        path: &Path,
    ) -> Result<(), DeviceUpdateError> {
        self.allow_all_projects(device_id, now)?;
        self.save(path).map_err(|error| {
            if let Some(device) = self.devices.get_mut(device_id) {
                device.all_projects = false;
            }
            DeviceUpdateError::Storage(error)
        })
    }

    fn revoke_native_connections(&self, device_id: Option<&str>) {
        let mut connections = self
            .native_connections
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        connections.retain(|(device, connection)| {
            let Some(connection) = connection.upgrade() else {
                return false;
            };
            if device_id.is_none_or(|id| id == device) {
                connection.revoke();
            }
            true
        });
    }

    /// Approve on the trusted PC control plane, returning success only after save.
    /// The owner holds its single-writer fence through this entire call.
    /// See [`Self::revoke_and_save`] for storage failure and recovery semantics.
    pub fn approve_and_save(
        &mut self,
        request_id: &str,
        now: u64,
        path: &Path,
    ) -> Result<DeviceRecord, DeviceUpdateError> {
        let device = self.approve(request_id, now)?;
        self.save_or_disable(path)?;
        Ok(device)
    }

    /// [`Self::approve_peer_bound`] with the same save-before-ACK semantics as
    /// [`Self::approve_and_save`].
    pub fn approve_peer_bound_and_save(
        &mut self,
        request_id: &str,
        peer: &PeerBinding,
        now: u64,
        path: &Path,
    ) -> Result<DeviceRecord, DeviceUpdateError> {
        let device = self.approve_peer_bound(request_id, peer, now)?;
        self.save_or_disable(path)?;
        Ok(device)
    }

    /// Bind a connection the coordinator announces as an approved device's
    /// reconnect to that one device, so that only this device may be
    /// challenged on it ([`Self::challenge_peer_bound`]). The browser named the
    /// device: this is not proof of its key, only the gate to proving it.
    pub fn claim_reconnect(
        &mut self,
        device_id: &str,
        connection_id: Uuid,
        now: u64,
    ) -> Result<(), AuthorizationError> {
        self.check_enabled_at(now)?;
        let device = self
            .devices
            .get(device_id)
            .ok_or(AuthorizationError::UnknownDevice)?;
        if device.revoked {
            return Err(AuthorizationError::Revoked);
        }
        check_time(device.issued_at, device.expires_at, now)?;
        if connection_id.is_nil() || self.reconnects.contains_key(&connection_id) {
            return Err(AuthorizationError::WrongPeer);
        }
        if self.reconnects.len() >= MAX_CHALLENGES {
            return Err(AuthorizationError::Capacity);
        }
        self.reconnects.insert(connection_id, device_id.to_string());
        Ok(())
    }

    /// Drop unapproved pairing and the reconnect binding of a closed
    /// connection (terminal close).
    pub fn close_pairing_connection(&mut self, connection_id: Uuid) {
        self.reconnects.remove(&connection_id);
        self.pending.retain(|_, pending| {
            pending
                .peer
                .as_ref()
                .is_none_or(|proof| proof.binding.connection_id != connection_id)
        });
    }

    /// Revoke on the trusted PC control plane, returning success only after save.
    ///
    /// Keep the owner's single-writer fence through this call. A storage error
    /// disables access and invalidates all sessions/pending requests/challenges,
    /// retaining the latest in-memory records, including revocation tombstones.
    /// Replacement may already have happened: never roll back to an old snapshot.
    /// Repair storage and save this same authority successfully before the trusted
    /// owner explicitly enables it again; successful save alone does not enable it.
    /// The private/trusted path requirements of [`Self::save`] still apply.
    pub fn revoke_and_save(
        &mut self,
        device_id: &str,
        path: &Path,
    ) -> Result<(), DeviceUpdateError> {
        self.revoke(device_id)?;
        self.save_or_disable(path)
    }

    fn save_or_disable(&mut self, path: &Path) -> Result<(), DeviceUpdateError> {
        if let Err(error) = self.save(path) {
            self.disable();
            return Err(DeviceUpdateError::Storage(error));
        }
        Ok(())
    }

    /// Legacy unbound challenge for existing callers, never a mobile transport fallback.
    pub fn challenge(
        &mut self,
        device_id: &str,
        project: &ProjectKey,
        now: u64,
    ) -> Result<AuthenticationChallenge, AuthorizationError> {
        self.issue_challenge(device_id, project, None, now)
    }

    /// Reauthenticate an approved device on the exact verified transport peer.
    /// The authority must have been loaded/bound explicitly to this Host/origin.
    /// A new certificate/connection uses a fresh challenge and the same device key.
    pub fn challenge_peer_bound(
        &mut self,
        device_id: &str,
        project: &ProjectKey,
        peer: &PeerBinding,
        now: u64,
    ) -> Result<AuthenticationChallenge, AuthorizationError> {
        self.issue_challenge(device_id, project, Some(peer), now)
    }

    fn issue_challenge(
        &mut self,
        device_id: &str,
        project: &ProjectKey,
        peer: Option<&PeerBinding>,
        now: u64,
    ) -> Result<AuthenticationChallenge, AuthorizationError> {
        self.check_enabled_at(now)?;
        self.check_registered_project(project)?;
        let host_epoch = self
            .runtime
            .lock()
            .map_err(|_| AuthorizationError::Unavailable)?
            .host_epoch;
        if peer.is_some_and(|peer| {
            self.host_binding.as_ref() != Some(&peer.host)
                || self.reconnects.get(&peer.connection_id).map(String::as_str) != Some(device_id)
        }) {
            return Err(AuthorizationError::WrongPeer);
        }
        let device = self
            .devices
            .get(device_id)
            .ok_or(AuthorizationError::UnknownDevice)?;
        device.check(project, now)?;
        let expires_at = deadline(now, CHALLENGE_TTL_SECS)?.min(device.expires_at);
        self.challenges.retain(|_, c| now < c.expires_at);
        if self.challenges.len() >= MAX_CHALLENGES
            || self
                .challenges
                .values()
                .filter(|challenge| challenge.device_id == device_id)
                .count()
                >= MAX_CHALLENGES_PER_DEVICE
        {
            return Err(AuthorizationError::Capacity);
        }
        let id = Uuid::new_v4().to_string();
        // Fixed tuple order is the wire signing contract. The browser must
        // validate every field against its own trusted bootstrap/local+remote
        // peer descriptions before signing; never blindly sign arbitrary bytes.
        let signing_payload = if let Some(peer) = peer {
            use ring::rand::SecureRandom;
            let mut nonce = [0; 32];
            ring::rand::SystemRandom::new()
                .fill(&mut nonce)
                .map_err(|_| AuthorizationError::Unavailable)?;
            serde_json::to_vec(&(
                "gwt-mobile-auth-v2",
                "pc-host",
                "mobile-client",
                &peer.host,
                host_epoch.to_string(),
                device_id,
                hex::encode(ring::digest::digest(
                    &ring::digest::SHA256,
                    &device.public_key,
                )),
                project.as_str(),
                peer.connection_id.to_string(),
                hex::encode(peer.host_fingerprint),
                hex::encode(peer.mobile_fingerprint),
                hex::encode(nonce),
                &id,
                now,
                expires_at,
            ))
        } else {
            serde_json::to_vec(&(
                "gwt-mobile-auth-v1",
                host_epoch.to_string(),
                device_id,
                project.as_str(),
                &id,
                now,
                expires_at,
            ))
        }
        .expect("string/integer tuple is serializable");
        self.challenges.insert(
            id.clone(),
            Challenge {
                peer_binding: peer.cloned(),
                public: AuthenticationChallenge {
                    id: id.clone(),
                    signing_payload: signing_payload.clone(),
                },
                device_id: device_id.to_string(),
                project: project.clone(),
                issued_at: now,
                expires_at,
            },
        );
        Ok(AuthenticationChallenge {
            id,
            signing_payload,
        })
    }

    /// A challenge is consumed even on failure. Transport adapters must keep its
    /// issue/response bound to the same authenticated encrypted connection.
    pub fn authenticate(
        &mut self,
        challenge_id: &str,
        signature: &[u8],
        now: u64,
    ) -> Result<AuthenticatedSession, AuthorizationError> {
        self.authenticate_challenge(challenge_id, None, signature, now)
    }

    /// Consume one challenge on this exact peer; failure also consumes it.
    /// Legacy challenges are rejected rather than upgraded to peer-bound sessions.
    pub fn authenticate_peer_bound(
        &mut self,
        challenge_id: &str,
        peer: &PeerBinding,
        signature: &[u8],
        now: u64,
    ) -> Result<AuthenticatedSession, AuthorizationError> {
        self.authenticate_challenge(challenge_id, Some(peer), signature, now)
    }

    fn authenticate_challenge(
        &mut self,
        challenge_id: &str,
        peer: Option<&PeerBinding>,
        signature: &[u8],
        now: u64,
    ) -> Result<AuthenticatedSession, AuthorizationError> {
        self.check_enabled_at(now)?;
        let challenge = self
            .challenges
            .remove(challenge_id)
            .ok_or(AuthorizationError::UnknownRequest)?;
        if challenge.peer_binding.as_ref() != peer {
            return Err(AuthorizationError::WrongPeer);
        }
        check_time(challenge.issued_at, challenge.expires_at, now)?;
        let device = self
            .devices
            .get(&challenge.device_id)
            .ok_or(AuthorizationError::UnknownDevice)?;
        device.check(&challenge.project, now)?;
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, &device.public_key)
            .verify(&challenge.public.signing_payload, signature)
            .map_err(|_| AuthorizationError::InvalidSignature)?;
        Ok(AuthenticatedSession {
            peer_binding: challenge.peer_binding,
            host_epoch: self
                .runtime
                .lock()
                .map_err(|_| AuthorizationError::Unavailable)?
                .host_epoch,
            device_id: device.id.clone(),
            project: challenge.project,
            issued_at: now,
            expires_at: deadline(now, SESSION_TTL_SECS)?.min(device.expires_at),
            next_sequence: 0,
        })
    }

    /// Recheck at the actual effect, including commands previously queued.
    ///
    /// Hold the owner's read lock throughout this call; revocation takes its
    /// write lock. Complete the effect synchronously inside `effect`: returning
    /// a future or enqueueing more work does not authorize that later effect.
    /// The transport must not clone/fan out sessions or reuse one across sockets.
    pub fn dispatch<T>(
        &self,
        session: &mut AuthenticatedSession,
        project: &ProjectKey,
        sequence: u64,
        now: u64,
        effect: impl FnOnce() -> T,
    ) -> Result<T, AuthorizationError> {
        self.dispatch_with_clock(session, project, sequence, || now, effect)
    }

    fn dispatch_with_clock<T>(
        &self,
        session: &mut AuthenticatedSession,
        project: &ProjectKey,
        sequence: u64,
        now: impl FnOnce() -> u64,
        effect: impl FnOnce() -> T,
    ) -> Result<T, AuthorizationError> {
        let (_runtime, _) = self.check_session(session, project, now)?;
        consume_sequence(session, sequence)?;
        Ok(effect())
    }

    fn check_session(
        &self,
        session: &AuthenticatedSession,
        project: &ProjectKey,
        now: impl FnOnce() -> u64,
    ) -> Result<(MutexGuard<'_, AuthorizationRuntime>, u64), AuthorizationError> {
        let mut runtime = self
            .runtime
            .lock()
            .map_err(|_| AuthorizationError::Unavailable)?;
        let wall = now();
        self.check_runtime(&mut runtime, Instant::now(), wall)?;
        runtime.check_project(project)?;
        if session.host_epoch != runtime.host_epoch {
            return Err(AuthorizationError::StaleSession);
        }
        let device = self
            .devices
            .get(&session.device_id)
            .ok_or(AuthorizationError::UnknownDevice)?;
        device.check(project, wall)?;
        if &session.project != project {
            return Err(AuthorizationError::WrongProject);
        }
        check_time(session.issued_at, session.expires_at, wall)?;
        Ok((runtime, wall))
    }

    pub fn snapshot(&self) -> Vec<DeviceRecord> {
        self.devices().into_iter().cloned().collect()
    }

    /// Load legacy schema1 records, disabled and with a fresh Host epoch.
    /// Only a missing file starts empty; corrupt or unreadable state fails closed.
    /// Bound snapshots require [`Self::load_bound`], never a binding-free fallback.
    /// The owner supplies a path in its private, trusted directory and holds its
    /// single-writer fence for all snapshot operations.
    pub fn load(path: &Path) -> io::Result<Self> {
        Self::load_snapshot(path, None)
    }

    /// Restore only schema2 with the expected Host/origin. A missing snapshot
    /// starts empty and bound, without writing or implicitly enabling access.
    /// Legacy records require an explicit trusted-PC migration first.
    pub fn load_bound(path: &Path, expected: &HostBinding) -> io::Result<Self> {
        Self::load_snapshot(path, Some(expected))
    }

    /// Explicit trusted-PC binding of an existing schema1 snapshot in place.
    /// Never rebind schema2, create a missing snapshot, or enable access. The
    /// caller must hold the same private-path/single-writer fence as `save`.
    pub fn bind_legacy_snapshot(path: &Path, binding: &HostBinding) -> io::Result<Self> {
        let stored = Self::read_snapshot(path)?.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "legacy mobile snapshot does not exist",
            )
        })?;
        let mut authority = Self::restore_stored(stored, None)?;
        authority.host_binding = Some(binding.clone());
        authority.save(path)?;
        Ok(authority)
    }

    fn load_snapshot(path: &Path, expected: Option<&HostBinding>) -> io::Result<Self> {
        match Self::read_snapshot(path)? {
            Some(stored) => {
                let mut authority = Self::restore_stored(stored, expected)?;
                authority.read_all_projects(&beside(path));
                Ok(authority)
            }
            None => Ok(Self {
                host_binding: expected.cloned(),
                ..Self::default()
            }),
        }
    }

    fn read_snapshot(path: &Path) -> io::Result<Option<StoredDevices>> {
        gwt_config::home::assert_test_path(path);
        let file = match File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        Self::decode_snapshot(file).map(Some)
    }

    /// Restore an existing snapshot from the private file opened under the Host lock.
    pub(crate) fn restore_bound_file(file: File, expected: &HostBinding) -> io::Result<Self> {
        Self::restore_stored(Self::decode_snapshot(file)?, Some(expected))
    }

    fn decode_snapshot(file: File) -> io::Result<StoredDevices> {
        let mut bytes = Vec::new();
        file.take(MAX_SNAPSHOT_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_SNAPSHOT_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "mobile device snapshot exceeds size limit",
            ));
        }
        serde_json::from_slice(&bytes)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }

    fn restore_stored(stored: StoredDevices, expected: Option<&HostBinding>) -> io::Result<Self> {
        let problem = match (
            stored.schema_version,
            stored.host_binding.as_ref(),
            expected,
        ) {
            (1, None, None) => None,
            (1, None, Some(_)) => Some("legacy mobile snapshot requires explicit PC binding"),
            (2, Some(binding), Some(expected)) if binding == expected => None,
            (2, Some(_), Some(_)) => Some("mobile snapshot Host/origin binding mismatch"),
            (2, Some(_), None) => Some("mobile snapshot requires an expected Host/origin binding"),
            _ => Some("invalid or unsupported mobile device snapshot schema"),
        };
        if let Some(problem) = problem {
            return Err(io::Error::new(io::ErrorKind::InvalidData, problem));
        }
        let mut authority = Self::restore(stored.devices)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        authority.host_binding = stored.host_binding;
        Ok(authority)
    }

    /// Without a list that can be read each phone stays at its one project.
    fn read_all_projects(&mut self, path: &Path) {
        let read = File::open(path).and_then(|file| {
            serde_json::from_reader::<_, Vec<String>>(file.take(MAX_SNAPSHOT_BYTES))
                .map_err(io::Error::from)
        });
        match read {
            Ok(ids) => {
                for id in ids {
                    if let Some(device) = self.devices.get_mut(&id) {
                        device.all_projects = true;
                    }
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                tracing::warn!(%error, "the phones with all projects could not be read");
            }
        }
    }

    /// Before the list of phones: an ID that is not on that one means nothing.
    fn save_all_projects(&self, path: &Path) -> io::Result<()> {
        let ids: Vec<_> = (self.devices().into_iter())
            .filter(|device| device.all_projects && !device.revoked)
            .map(DeviceRecord::id)
            .collect();
        if ids.is_empty() && !path.exists() {
            return Ok(());
        }
        replace_private(path, &serde_json::to_vec(&ids).map_err(io::Error::other)?)
    }

    /// Atomically replace the public device snapshot, including revoked records.
    ///
    /// The owner must hold its single-writer fence through mutation and save,
    /// and must not acknowledge approval/revocation until this succeeds. On
    /// error, keep access disabled rather than restoring older credentials.
    /// This method does not change the in-memory authority or create directories.
    /// The parent must be private and trusted; on Windows the file takes its
    /// access list.
    /// The file is synced before replacement; Unix also syncs the directory.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        gwt_config::home::assert_test_path(path);
        self.save_all_projects(&beside(path))?;
        let bytes = serde_json::to_vec(&StoredDevices {
            schema_version: if self.host_binding.is_some() { 2 } else { 1 },
            host_binding: self.host_binding.clone(),
            devices: self.snapshot(),
        })
        .map_err(io::Error::other)?;
        if bytes.len() as u64 > MAX_SNAPSHOT_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "mobile device snapshot exceeds size limit",
            ));
        }
        replace_private(path, &bytes)
    }

    /// Restores public credentials, never pending approvals or active sessions.
    /// Access remains disabled until the trusted PC owner explicitly enables it.
    pub fn restore(devices: Vec<DeviceRecord>) -> Result<Self, AuthorizationError> {
        if devices.len() > MAX_DEVICES {
            return Err(AuthorizationError::Capacity);
        }
        let mut authority = Self::default();
        let mut keys = HashSet::new();
        for device in devices {
            validate_identity(&device.name, &device.public_key)?;
            ProjectKey::parse(&device.project).map_err(|_| AuthorizationError::InvalidDevice)?;
            if Uuid::parse_str(&device.id)
                .map(|id| id.to_string() != device.id)
                .unwrap_or(true)
                || device.expires_at != deadline(device.issued_at, DEVICE_TTL_SECS)?
                || authority.devices.contains_key(&device.id)
            {
                return Err(AuthorizationError::InvalidDevice);
            }
            if !keys.insert(device.public_key.clone()) {
                return Err(AuthorizationError::DuplicateKey);
            }
            authority.devices.insert(device.id.clone(), device);
        }
        Ok(authority)
    }

    #[cfg(test)]
    fn check_enabled(&self) -> Result<(), AuthorizationError> {
        if self
            .runtime
            .lock()
            .map_err(|_| AuthorizationError::Unavailable)?
            .enabled
        {
            Ok(())
        } else {
            Err(AuthorizationError::Disabled)
        }
    }
}

/// The IDs of the phones that are allowed every project, beside the list of
/// phones.
const ALL_PROJECTS_FILE: &str = "all-projects.json";

fn beside(devices: &Path) -> std::path::PathBuf {
    devices.with_file_name(ALL_PROJECTS_FILE)
}

fn replace_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    // NamedTempFile creates with mode 0600 on Unix, before writing any data.
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    io::Write::write_all(&mut temp, bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|error| error.error)?;
    #[cfg(unix)]
    File::open(parent)?.sync_all()?;
    Ok(())
}

fn validate_identity(name: &str, public_key: &[u8]) -> Result<(), AuthorizationError> {
    // ring verifies curve membership together with the signature. Malformed or
    // off-curve points can never authenticate, even if a PC approved their shape.
    if name.trim().is_empty()
        || name.chars().count() > 64
        || name.chars().any(|c| c.is_control() || reorders_text(c))
        || public_key.len() != 65
        || public_key[0] != 4
    {
        return Err(AuthorizationError::InvalidDevice);
    }
    Ok(())
}

/// Marks that make the text around them read in another order. They are part
/// of no phone's name.
fn reorders_text(c: char) -> bool {
    matches!(
        c,
        '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
    )
}

fn deadline(now: u64, ttl: u64) -> Result<u64, AuthorizationError> {
    now.checked_add(ttl).ok_or(AuthorizationError::Expired)
}

fn check_time(issued_at: u64, expires_at: u64, now: u64) -> Result<(), AuthorizationError> {
    if now < issued_at || now >= expires_at {
        return Err(AuthorizationError::Expired);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::{
        rand::SystemRandom,
        signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_FIXED_SIGNING},
    };
    use sha2::{Digest as _, Sha256};

    const NOW: u64 = 1_000_000;

    fn project() -> ProjectKey {
        ProjectKey::parse("0123456789abcdef").unwrap()
    }
    fn other_project() -> ProjectKey {
        ProjectKey::parse("fedcba9876543210").unwrap()
    }
    fn key() -> EcdsaKeyPair {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
        EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng).unwrap()
    }
    // mobile-remote-access FR-072, AC-083.
    #[test]
    fn every_project_is_allowed_only_once_it_is_kept_and_a_list_from_before_stays_narrow() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("devices.json");
        let mut auth = MobileAuthorization::default();
        auth.enable();
        let id = paired(&mut auth, &key()).id().to_owned();
        auth.save(&path).unwrap();
        assert!(!beside(&path).exists(), "nothing to keep");
        let allowed = |auth: &MobileAuthorization, project: &ProjectKey| {
            auth.devices[&id].check(project, NOW).is_ok()
        };
        assert!(allowed(&auth, &project()) && !allowed(&auth, &other_project()));

        // Kept nowhere, it does not count.
        let nowhere = folder.path().join("missing/devices.json");
        assert!(auth
            .allow_all_projects_and_save(&id, NOW, &nowhere)
            .is_err());
        assert!(!allowed(&auth, &other_project()));
        auth.allow_all_projects_and_save(&id, NOW, &path).unwrap();
        assert!(allowed(&auth, &other_project()));
        // An earlier gwt reads this list, as it has no field that it lacks.
        assert!(!std::fs::read_to_string(&path)
            .unwrap()
            .contains("all_projects"));
        assert!(allowed(
            &MobileAuthorization::load(&path).unwrap(),
            &other_project()
        ));

        // Without the other list, or with a broken one, a phone has its own.
        std::fs::write(beside(&path), "{").unwrap();
        assert!(!allowed(
            &MobileAuthorization::load(&path).unwrap(),
            &other_project()
        ));
        std::fs::remove_file(beside(&path)).unwrap();
        let mut narrow = MobileAuthorization::load(&path).unwrap();
        assert!(allowed(&narrow, &project()) && !allowed(&narrow, &other_project()));
        // An ended access does not come back by it.
        narrow.revoke(&id).unwrap();
        assert!(narrow.allow_all_projects_and_save(&id, NOW, &path).is_err());
    }

    fn paired(auth: &mut MobileAuthorization, key: &EcdsaKeyPair) -> DeviceRecord {
        let pending = auth
            .request_pairing("Phone", key.public_key().as_ref(), project(), NOW)
            .unwrap();
        auth.approve(&pending.id, NOW).unwrap()
    }
    fn session(
        auth: &mut MobileAuthorization,
        device: &DeviceRecord,
        key: &EcdsaKeyPair,
    ) -> AuthenticatedSession {
        let challenge = auth.challenge(&device.id, &project(), NOW).unwrap();
        let signature = key
            .sign(&SystemRandom::new(), &challenge.signing_payload)
            .unwrap();
        auth.authenticate(&challenge.id, signature.as_ref(), NOW)
            .unwrap()
    }

    fn bound_authority() -> (MobileAuthorization, PeerBinding) {
        let binding =
            HostBinding::new(&Uuid::new_v4().to_string(), "https://mobile.example").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut auth =
            MobileAuthorization::load_bound(&dir.path().join("devices.json"), &binding).unwrap();
        auth.enable();
        let peer = PeerBinding::new(binding, Uuid::new_v4(), [1; 32], [2; 32]).unwrap();
        (auth, peer)
    }

    fn peer_session(
        auth: &mut MobileAuthorization,
        peer: &PeerBinding,
        device: &DeviceRecord,
        key: &EcdsaKeyPair,
    ) -> AuthenticatedSession {
        if !auth.reconnects.contains_key(&peer.connection_id) {
            auth.claim_reconnect(&device.id, peer.connection_id, NOW)
                .unwrap();
        }
        let challenge = auth
            .challenge_peer_bound(&device.id, &project(), peer, NOW)
            .unwrap();
        let signature = key
            .sign(&SystemRandom::new(), &challenge.signing_payload)
            .unwrap();
        auth.authenticate_peer_bound(&challenge.id, peer, signature.as_ref(), NOW)
            .unwrap()
    }

    #[test]
    fn a_phone_keeps_its_newest_connections() {
        let (mut auth, peer) = bound_authority();
        let (first_key, other_key) = (key(), key());
        let device = paired(&mut auth, &first_key);
        let other = paired(&mut auth, &other_key);
        let auth = Arc::new(RwLock::new(auth));
        let connect = |device: &DeviceRecord, key: &EcdsaKeyPair| {
            let peer =
                PeerBinding::new(peer.host.clone(), Uuid::new_v4(), [1; 32], [2; 32]).unwrap();
            let session = peer_session(&mut auth.write().unwrap(), &peer, device, key);
            (MobileConnection::new(auth.clone(), session), peer)
        };
        let reads = |(connection, peer): &(MobileConnection, PeerBinding)| {
            connection.with_authorized_read(&project(), peer, || NOW, || Ok(()))
        };
        let elsewhere = connect(&other, &other_key);
        let open: Vec<_> = (0..=MAX_CONNECTIONS_PER_DEVICE)
            .map(|_| connect(&device, &first_key))
            .collect();
        assert_eq!(reads(&open[0]), Err(AuthorizationError::Revoked));
        for connection in open[1..].iter().chain([&elsewhere]) {
            assert_eq!(reads(connection), Ok(()));
        }
    }

    #[test]
    fn a_phones_name_is_plain_text() {
        let (mut auth, _) = bound_authority();
        for (name, taken) in [("Ákos の iPhone 👩‍💻", true), ("a\u{202e}b", false)] {
            let asked = auth.request_pairing(name, key().public_key().as_ref(), project(), NOW);
            assert_eq!(asked.is_ok(), taken, "{name:?}");
        }
    }

    #[test]
    fn a_challenge_that_was_not_sent_leaves_room_for_the_next() {
        let (mut auth, peer) = bound_authority();
        let key = key();
        let device = paired(&mut auth, &key);
        let session = peer_session(&mut auth, &peer, &device, &key);
        let connection = MobileConnection::new(Arc::new(RwLock::new(auth)), session);
        for _ in 0..=MAX_CHALLENGES_PER_DEVICE {
            let challenge = connection.challenge_renewal(&peer, NOW).unwrap();
            connection.drop_challenge(&challenge.id);
        }
        // Those that were sent still count until they expire.
        for _ in 0..MAX_CHALLENGES_PER_DEVICE {
            connection.challenge_renewal(&peer, NOW).unwrap();
        }
        assert_eq!(
            connection.challenge_renewal(&peer, NOW).unwrap_err(),
            AuthorizationError::Capacity
        );
    }

    #[test]
    fn peer_challenge_signs_exact_context_and_reconnects_with_same_device() {
        let (mut auth, peer) = bound_authority();
        let key = key();
        let device = paired(&mut auth, &key);
        auth.claim_reconnect(&device.id, peer.connection_id, NOW)
            .unwrap();
        let challenge = auth
            .challenge_peer_bound(&device.id, &project(), &peer, NOW)
            .unwrap();
        let payload: serde_json::Value =
            serde_json::from_slice(&challenge.signing_payload).unwrap();
        let nonce = payload[11].as_str().unwrap();
        assert_eq!(hex::decode(nonce).unwrap().len(), 32);
        assert_eq!(
            payload,
            serde_json::json!([
                "gwt-mobile-auth-v2",
                "pc-host",
                "mobile-client",
                peer.host,
                auth.runtime.lock().unwrap().host_epoch.to_string(),
                device.id,
                hex::encode(ring::digest::digest(
                    &ring::digest::SHA256,
                    key.public_key().as_ref()
                )),
                project().as_str(),
                peer.connection_id.to_string(),
                hex::encode([1; 32]),
                hex::encode([2; 32]),
                nonce,
                challenge.id,
                NOW,
                NOW + CHALLENGE_TTL_SECS
            ])
        );
        let signature = key
            .sign(&SystemRandom::new(), &challenge.signing_payload)
            .unwrap();
        let mut session = auth
            .authenticate_peer_bound(&challenge.id, &peer, signature.as_ref(), NOW)
            .unwrap();
        assert_eq!(session.peer_binding.as_ref(), Some(&peer));
        assert_eq!(auth.dispatch(&mut session, &project(), 0, NOW, || 7), Ok(7));
        let mut next_peer = peer.clone();
        next_peer.connection_id = Uuid::new_v4();
        next_peer.host_fingerprint = [3; 32];
        next_peer.mobile_fingerprint = [4; 32];
        auth.claim_reconnect(&device.id, next_peer.connection_id, NOW)
            .unwrap();
        let next = auth
            .challenge_peer_bound(&device.id, &project(), &next_peer, NOW)
            .unwrap();
        let next_payload: serde_json::Value =
            serde_json::from_slice(&next.signing_payload).unwrap();
        assert_ne!(next_payload[11], payload[11]);
        let signature = key
            .sign(&SystemRandom::new(), &next.signing_payload)
            .unwrap();
        assert!(auth
            .authenticate_peer_bound(&next.id, &next_peer, signature.as_ref(), NOW)
            .is_ok());
        assert_eq!(auth.devices().len(), 1);
    }

    #[test]
    fn peer_authentication_rejects_substitution_versions_and_consumes_failures() {
        let (mut auth, peer) = bound_authority();
        let key = key();
        let device = paired(&mut auth, &key);
        auth.claim_reconnect(&device.id, peer.connection_id, NOW)
            .unwrap();
        let mut foreign = peer.clone();
        foreign.host =
            HostBinding::new(&Uuid::new_v4().to_string(), "https://mobile.example").unwrap();
        let mut origin = peer.clone();
        origin.host = HostBinding::new(&peer.host.host_id, "https://other.example").unwrap();
        let mut connection = peer.clone();
        connection.connection_id = Uuid::new_v4();
        let mut host_fp = peer.clone();
        host_fp.host_fingerprint = [5; 32];
        let mut mobile_fp = peer.clone();
        mobile_fp.mobile_fingerprint = [6; 32];
        for wrong_peer in [foreign, origin, connection, host_fp, mobile_fp] {
            let c = auth
                .challenge_peer_bound(&device.id, &project(), &peer, NOW)
                .unwrap();
            let signature = key.sign(&SystemRandom::new(), &c.signing_payload).unwrap();
            assert_eq!(
                auth.authenticate_peer_bound(&c.id, &wrong_peer, signature.as_ref(), NOW)
                    .unwrap_err(),
                AuthorizationError::WrongPeer
            );
            assert_eq!(
                auth.authenticate_peer_bound(&c.id, &peer, signature.as_ref(), NOW)
                    .unwrap_err(),
                AuthorizationError::UnknownRequest
            );
        }
        let c = auth
            .challenge_peer_bound(&device.id, &project(), &peer, NOW)
            .unwrap();
        let signature = key.sign(&SystemRandom::new(), &c.signing_payload).unwrap();
        assert_eq!(
            auth.authenticate(&c.id, signature.as_ref(), NOW)
                .unwrap_err(),
            AuthorizationError::WrongPeer
        );
        let c = auth.challenge(&device.id, &project(), NOW).unwrap();
        let signature = key.sign(&SystemRandom::new(), &c.signing_payload).unwrap();
        assert_eq!(
            auth.authenticate_peer_bound(&c.id, &peer, signature.as_ref(), NOW)
                .unwrap_err(),
            AuthorizationError::WrongPeer
        );
        let c = auth
            .challenge_peer_bound(&device.id, &project(), &peer, NOW)
            .unwrap();
        assert_eq!(
            auth.authenticate_peer_bound(&c.id, &peer, &[0; 64], NOW)
                .unwrap_err(),
            AuthorizationError::InvalidSignature
        );
        assert_eq!(
            auth.authenticate_peer_bound(&c.id, &peer, &[0; 64], NOW)
                .unwrap_err(),
            AuthorizationError::UnknownRequest
        );
        let c = auth
            .challenge_peer_bound(&device.id, &project(), &peer, NOW)
            .unwrap();
        assert_eq!(
            auth.authenticate_peer_bound(&c.id, &peer, &[0; 64], NOW + CHALLENGE_TTL_SECS)
                .unwrap_err(),
            AuthorizationError::Expired
        );
        assert_eq!(
            auth.challenge_peer_bound(&device.id, &other_project(), &peer, NOW)
                .unwrap_err(),
            AuthorizationError::WrongProject
        );
        assert_eq!(
            MobileAuthorization::default()
                .challenge_peer_bound(&device.id, &project(), &peer, NOW)
                .unwrap_err(),
            AuthorizationError::Disabled
        );
        let mut legacy = MobileAuthorization::default();
        legacy.enable();
        let legacy_device = paired(&mut legacy, &key);
        assert_eq!(
            legacy
                .challenge_peer_bound(&legacy_device.id, &project(), &peer, NOW)
                .unwrap_err(),
            AuthorizationError::WrongPeer
        );
    }

    #[test]
    fn peer_challenges_share_legacy_capacity_and_revocation() {
        let (mut auth, peer) = bound_authority();
        let key = key();
        let device = paired(&mut auth, &key);
        auth.claim_reconnect(&device.id, peer.connection_id, NOW)
            .unwrap();
        let old = auth.challenge(&device.id, &project(), NOW).unwrap();
        for _ in 0..3 {
            auth.challenge_peer_bound(&device.id, &project(), &peer, NOW)
                .unwrap();
        }
        assert_eq!(
            auth.challenge_peer_bound(&device.id, &project(), &peer, NOW)
                .unwrap_err(),
            AuthorizationError::Capacity
        );
        assert_eq!(
            auth.challenge(&device.id, &project(), NOW).unwrap_err(),
            AuthorizationError::Capacity
        );
        let signature = key
            .sign(&SystemRandom::new(), &old.signing_payload)
            .unwrap();
        auth.authenticate(&old.id, signature.as_ref(), NOW).unwrap();
        let c = auth
            .challenge_peer_bound(&device.id, &project(), &peer, NOW)
            .unwrap();
        auth.revoke(&device.id).unwrap();
        assert_eq!(
            auth.authenticate_peer_bound(&c.id, &peer, &[0; 64], NOW)
                .unwrap_err(),
            AuthorizationError::UnknownRequest
        );
        assert_eq!(
            auth.challenge_peer_bound(&device.id, &project(), &peer, NOW)
                .unwrap_err(),
            AuthorizationError::Revoked
        );
        assert!(PeerBinding::new(peer.host.clone(), Uuid::nil(), [1; 32], [2; 32]).is_err());
        assert!(PeerBinding::new(peer.host, Uuid::new_v4(), [0; 32], [2; 32]).is_err());
    }

    #[test]
    fn reconnect_binds_one_connection_to_one_approved_device_before_its_challenge() {
        let (mut auth, peer) = bound_authority();
        let other = paired(&mut auth, &key());
        let key = key();
        let device = paired(&mut auth, &key);
        let connection = peer.connection_id;
        // A connection the coordinator did not announce as this device's
        // reconnect gets no challenge.
        assert_eq!(
            auth.challenge_peer_bound(&device.id, &project(), &peer, NOW)
                .unwrap_err(),
            AuthorizationError::WrongPeer
        );
        assert_eq!(
            auth.claim_reconnect(&Uuid::new_v4().to_string(), connection, NOW),
            Err(AuthorizationError::UnknownDevice)
        );
        assert_eq!(
            auth.claim_reconnect(&device.id, Uuid::nil(), NOW),
            Err(AuthorizationError::WrongPeer)
        );
        assert_eq!(auth.claim_reconnect(&device.id, connection, NOW), Ok(()));
        assert_eq!(
            auth.claim_reconnect(&other.id, connection, NOW),
            Err(AuthorizationError::WrongPeer)
        );
        // The connection authenticates only the device it reconnected.
        assert_eq!(
            auth.challenge_peer_bound(&other.id, &project(), &peer, NOW)
                .unwrap_err(),
            AuthorizationError::WrongPeer
        );
        let mut session = peer_session(&mut auth, &peer, &device, &key);
        assert_eq!(auth.dispatch(&mut session, &project(), 0, NOW, || 7), Ok(7));
        // Its close forgets the binding.
        auth.close_pairing_connection(connection);
        assert_eq!(
            auth.challenge_peer_bound(&device.id, &project(), &peer, NOW)
                .unwrap_err(),
            AuthorizationError::WrongPeer
        );
        // Expired and revoked devices cannot reconnect.
        assert_eq!(
            auth.claim_reconnect(&device.id, connection, NOW + DEVICE_TTL_SECS),
            Err(AuthorizationError::Expired)
        );
        auth.revoke(&other.id).unwrap();
        assert_eq!(
            auth.claim_reconnect(&other.id, connection, NOW),
            Err(AuthorizationError::Revoked)
        );
        // Bindings are bounded, and a disable forgets them all.
        for _ in 0..MAX_CHALLENGES {
            auth.claim_reconnect(&device.id, Uuid::new_v4(), NOW)
                .unwrap();
        }
        assert_eq!(
            auth.claim_reconnect(&device.id, connection, NOW),
            Err(AuthorizationError::Capacity)
        );
        auth.disable();
        assert_eq!(
            auth.claim_reconnect(&device.id, connection, NOW),
            Err(AuthorizationError::Disabled)
        );
        auth.enable();
        assert_eq!(auth.claim_reconnect(&device.id, connection, NOW), Ok(()));
    }

    #[test]
    fn peer_read_fence_preserves_sequence_and_rechecks_authority() {
        let (mut auth, peer) = bound_authority();
        let key = key();
        let device = paired(&mut auth, &key);
        let session = peer_session(&mut auth, &peer, &device, &key);
        let auth = Arc::new(RwLock::new(auth));
        let connection = MobileConnection::new(auth.clone(), session);
        let effects = std::cell::Cell::new(0);
        let read = |scope: &ProjectKey, peer: &PeerBinding, now| {
            connection.with_authorized_read(
                scope,
                peer,
                || now,
                || {
                    assert!(connection.session.try_lock().is_err());
                    assert!(auth.try_write().is_err());
                    effects.set(effects.get() + 1);
                    Ok(7)
                },
            )
        };
        assert_eq!(read(&project(), &peer, NOW), Ok(7));
        assert_eq!(read(&project(), &peer, NOW), Ok(7));
        assert_eq!(connection.dispatch(&project(), 0, || NOW, || 9), Ok(9));
        assert_eq!(
            read(&other_project(), &peer, NOW),
            Err(AuthorizationError::WrongProject)
        );
        assert_eq!(
            read(&project(), &peer, NOW + SESSION_TTL_SECS),
            Err(AuthorizationError::Expired)
        );
        let mut wrong = peer.clone();
        wrong.connection_id = Uuid::new_v4();
        assert_eq!(
            read(&project(), &wrong, NOW),
            Err(AuthorizationError::WrongPeer)
        );
        auth.write().unwrap().revoke(&device.id).unwrap();
        assert_eq!(
            read(&project(), &peer, NOW),
            Err(AuthorizationError::Revoked)
        );
        assert_eq!(effects.get(), 2);
    }

    #[test]
    fn peer_read_rejects_logical_abandon_legacy_and_previous_epoch_sessions() {
        let (mut auth, peer) = bound_authority();
        let key = key();
        let device = paired(&mut auth, &key);
        let legacy_session = session(&mut auth, &device, &key);
        let abandoned_session = peer_session(&mut auth, &peer, &device, &key);
        let stale_session = peer_session(&mut auth, &peer, &device, &key);
        let auth = Arc::new(RwLock::new(auth));
        let legacy = MobileConnection::new(auth.clone(), legacy_session);
        let abandoned = MobileConnection::new(auth.clone(), abandoned_session);
        let stale = MobileConnection::new(auth.clone(), stale_session);
        let read = |connection: &MobileConnection| {
            connection.with_authorized_read(
                &project(),
                &peer,
                || NOW,
                || panic!("unauthorized read"),
            )
        };
        assert_eq!(read(&legacy), Err::<(), _>(AuthorizationError::WrongPeer));
        abandoned.native_revocation.revoke();
        assert_eq!(read(&abandoned), Err(AuthorizationError::Revoked));
        auth.write().unwrap().runtime.get_mut().unwrap().host_epoch = Uuid::new_v4();
        assert_eq!(read(&stale), Err(AuthorizationError::StaleSession));
        auth.write().unwrap().disable();
        auth.write().unwrap().enable();
        assert!(read(&stale).is_err());
    }

    #[test]
    fn mobile_input_transport_preserves_payload_and_authorizes_only_at_dispatch() {
        use crate::project_transport::{ClientHub, TransportEvent, TransportState};
        let mut auth = MobileAuthorization::default();
        auth.enable();
        let key = key();
        let device = paired(&mut auth, &key);
        let session = session(&mut auth, &device, &key);
        let auth = Arc::new(RwLock::new(auth));
        let connection = Arc::new(MobileConnection::new(auth.clone(), session));
        let request = Arc::new(MobileInputRequest::new(
            connection.clone(),
            "phone".into(),
            project(),
            0,
            "pane".into(),
            "secret input".into(),
        ));
        assert!(!format!("{request:?}").contains("secret input"));
        let (tx, rx) = std::sync::mpsc::channel();
        let transport = TransportState::new(
            ClientHub::default(),
            Default::default(),
            "host".into(),
            Arc::new(move |event| tx.send(event).unwrap()),
        );
        transport.send_mobile_input(request.clone());
        let TransportEvent::MobileInput(queued) = rx.recv().unwrap() else {
            panic!("mobile event")
        };
        assert!(Arc::ptr_eq(&queued, &request));
        assert_eq!(queued.client_id(), "phone");
        assert_eq!(queued.project(), &project());
        queued
            .dispatch(
                || Some(project()),
                || NOW,
                |id, data| {
                    assert!(
                        auth.try_write().is_err(),
                        "retain revocation fence through the actual effect"
                    );
                    assert_eq!((id, data), ("pane", "secret input"));
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(
            request.dispatch(|| Some(project()), || NOW, |_, _| panic!("replay")),
            Err::<(), _>(AuthorizationError::Replay)
        );
        let next = MobileInputRequest::new(
            connection,
            "phone".into(),
            project(),
            1,
            "pane".into(),
            "submit".into(),
        );
        auth.write().unwrap().revoke(&device.id).unwrap();
        assert_eq!(
            next.dispatch(|| Some(project()), || NOW, |_, _| panic!("revoked")),
            Err::<(), _>(AuthorizationError::Revoked)
        );
    }

    #[test]
    fn mobile_input_rechecks_live_scope_and_time_after_queueing() {
        let mut auth = MobileAuthorization::default();
        auth.enable();
        let key = key();
        let device = paired(&mut auth, &key);
        let session = session(&mut auth, &device, &key);
        let auth = Arc::new(RwLock::new(auth));
        let connection = Arc::new(MobileConnection::new(auth, session));
        for (sequence, scope) in [None, Some(other_project())].into_iter().enumerate() {
            let request = MobileInputRequest::new(
                connection.clone(),
                "phone".into(),
                project(),
                sequence as u64,
                "pane".into(),
                "input".into(),
            );
            assert_eq!(
                request.dispatch(|| scope, || NOW, |_, _| panic!("unbound client")),
                Err::<(), _>(AuthorizationError::WrongProject)
            );
        }
        let request = MobileInputRequest::new(
            connection,
            "phone".into(),
            project(),
            2,
            "pane".into(),
            "input".into(),
        );
        assert_eq!(
            request.dispatch(
                || Some(project()),
                || NOW + SESSION_TTL_SECS,
                |_, _| panic!("expired")
            ),
            Err::<(), _>(AuthorizationError::Expired)
        );
    }

    #[test]
    fn connection_shares_sequence_and_holds_locks_through_clock_and_effect() {
        use std::sync::{Arc, RwLock};
        let mut auth = MobileAuthorization::default();
        auth.enable();
        let key = key();
        let device = paired(&mut auth, &key);
        let session = session(&mut auth, &device, &key);
        let auth = Arc::new(RwLock::new(auth));
        let connection = Arc::new(MobileConnection::new(auth.clone(), session));
        let queued = connection.clone();
        let check_locks = || {
            assert!(auth.try_write().is_err());
            assert!(connection.session.try_lock().is_err());
        };
        assert_eq!(
            queued.dispatch(
                &project(),
                0,
                || {
                    check_locks();
                    NOW
                },
                || {
                    check_locks();
                    "written"
                }
            ),
            Ok("written")
        );
        assert_eq!(
            connection.dispatch(&project(), 0, || NOW, || panic!("replayed effect")),
            Err(AuthorizationError::Replay)
        );
        assert!(auth.try_write().is_ok());
    }

    #[test]
    fn connection_rechecks_authority_when_queued_effect_runs() {
        use std::{
            cell::Cell,
            sync::{Arc, RwLock},
        };
        let mut auth = MobileAuthorization::default();
        auth.enable();
        let key = key();
        let device = paired(&mut auth, &key);
        let session = session(&mut auth, &device, &key);
        let auth = Arc::new(RwLock::new(auth));
        let connection = MobileConnection::new(auth.clone(), session);
        let now = Cell::new(NOW);
        let queued =
            || connection.dispatch(&project(), 0, || now.get(), || panic!("expired effect"));
        now.set(NOW + SESSION_TTL_SECS);
        assert_eq!(queued(), Err(AuthorizationError::Expired));
        assert_eq!(
            connection.dispatch(&other_project(), 0, || NOW, || panic!("wrong project")),
            Err(AuthorizationError::WrongProject)
        );
        let queued = || connection.dispatch(&project(), 0, || NOW, || panic!("revoked effect"));
        auth.write().unwrap().revoke(device.id()).unwrap();
        assert_eq!(queued(), Err(AuthorizationError::Revoked));
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn host_drop_revokes_retained_connections_and_native_permits() {
        for poison in [false, true] {
            let host = crate::mobile_host::MobileHost::default();
            let authority = host.authorization().clone();
            assert!(!authority.read().unwrap().runtime.lock().unwrap().enabled);
            authority.write().unwrap().enable();
            let key = key();
            let device = paired(&mut authority.write().unwrap(), &key);
            let session = session(&mut authority.write().unwrap(), &device, &key);
            let connection = Arc::new(MobileConnection::new(authority.clone(), session));
            let request = MobileInputRequest::new(
                connection.clone(),
                "phone".into(),
                project(),
                0,
                "pane".into(),
                "input".into(),
            );
            let permit = request.native_permit().unwrap();
            request
                .authorize_native(&permit, || Some(project()), || NOW)
                .unwrap();
            let epoch = authority.read().unwrap().runtime.lock().unwrap().host_epoch;
            let successor = crate::mobile_host::MobileHost::default();
            assert!(request.belongs_to_host(host.authorization()));
            assert!(!request.belongs_to_host(successor.authorization()));
            successor.authorization().write().unwrap().enable();
            if poison {
                assert!(std::panic::catch_unwind(|| {
                    let _guard = authority.write().unwrap();
                    panic!("poison Host authority");
                })
                .is_err());
            }
            // Shutdown must never acquire the session held by a native worker.
            let held_session = connection.session.lock().unwrap();
            drop(host);
            assert!(permit.is_revoked());
            assert!(permit.arm(NOW, NOW + SESSION_TTL_SECS, NOW).is_err());
            drop(held_session);
            assert!(connection
                .dispatch(&project(), 1, || NOW, || panic!("closed Host effect"))
                .is_err());
            let auth = authority.read().unwrap_or_else(|error| error.into_inner());
            let runtime = auth.runtime.lock().unwrap();
            assert!(!runtime.enabled);
            assert_ne!(runtime.host_epoch, epoch);
            assert!(
                successor
                    .authorization()
                    .read()
                    .unwrap()
                    .runtime
                    .lock()
                    .unwrap()
                    .enabled
            );
        }
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn native_permits_are_revoked_without_waiting_for_the_session_or_owner() {
        let mut authority = MobileAuthorization::default();
        authority.enable();
        let key = key();
        let device = paired(&mut authority, &key);
        let session = session(&mut authority, &device, &key);
        let authority = Arc::new(RwLock::new(authority));
        let connection = Arc::new(MobileConnection::new(authority.clone(), session));
        let request = MobileInputRequest::new(
            connection.clone(),
            "phone".into(),
            project(),
            0,
            "pane".into(),
            "input".into(),
        );
        let permit = request.native_permit().unwrap();
        request
            .authorize_native(&permit, || Some(project()), || NOW)
            .unwrap();
        // A native RPC may hold the connection's session on its own worker;
        // PC revocation must depend only on the short Host writer operation.
        let _session = connection.session.lock().unwrap();
        authority
            .try_write()
            .expect("native authorization releases the Host fence")
            .revoke(device.id())
            .unwrap();
        assert!(permit.is_revoked());
        assert!(permit.arm(NOW, NOW + SESSION_TTL_SECS, NOW).is_err());
    }

    #[test]
    fn connection_rejects_poisoned_session_or_host_without_running_effect() {
        use std::sync::{Arc, RwLock};
        let mut auth = MobileAuthorization::default();
        auth.enable();
        let key = key();
        let device = paired(&mut auth, &key);
        let first = session(&mut auth, &device, &key);
        let second = session(&mut auth, &device, &key);
        let auth = Arc::new(RwLock::new(auth));
        let connection = MobileConnection::new(auth.clone(), first);
        assert!(std::panic::catch_unwind(|| {
            let _guard = connection.session.lock().unwrap();
            panic!("poison session");
        })
        .is_err());
        assert_eq!(
            connection.dispatch(&project(), 0, || panic!("clock"), || ()),
            Err(AuthorizationError::Unavailable)
        );
        let connection = MobileConnection::new(auth.clone(), second);
        assert!(std::panic::catch_unwind(|| {
            let _guard = auth.write().unwrap();
            panic!("poison host");
        })
        .is_err());
        assert_eq!(
            connection.dispatch(&project(), 0, || panic!("clock"), || ()),
            Err(AuthorizationError::Unavailable)
        );
    }

    #[test]
    fn pairing_requires_enable_and_explicit_single_use_pc_approval() {
        let mut auth = MobileAuthorization::default();
        let key = key();
        assert_eq!(
            auth.request_pairing("Phone", key.public_key().as_ref(), project(), NOW)
                .unwrap_err(),
            AuthorizationError::Disabled
        );
        auth.enable();
        let pending = auth
            .request_pairing("Phone", key.public_key().as_ref(), project(), NOW)
            .unwrap();
        assert!(auth.devices().is_empty());
        assert_eq!(
            auth.challenge(&pending.id, &project(), NOW).unwrap_err(),
            AuthorizationError::UnknownDevice
        );
        let device = auth.approve(&pending.id, NOW).unwrap();
        assert_eq!(device.project, project().as_str());
        assert_eq!(
            auth.approve(&pending.id, NOW).unwrap_err(),
            AuthorizationError::UnknownRequest
        );
        let second = paired(&mut auth, &self::key());
        assert_ne!(device.id, second.id);
        assert_eq!(device.name, second.name);
        assert_eq!(
            auth.request_pairing("Phone", key.public_key().as_ref(), project(), NOW)
                .unwrap_err(),
            AuthorizationError::DuplicateKey
        );
    }

    #[test]
    fn a_revoked_device_gives_its_place_to_a_new_one_only_when_the_list_is_full() {
        let mut auth = MobileAuthorization::default();
        auth.enable();
        let devices: Vec<_> = (0..MAX_DEVICES)
            .map(|_| paired(&mut auth, &key()))
            .collect();
        let refused = auth
            .request_pairing("Phone", key().public_key().as_ref(), project(), NOW)
            .unwrap();
        assert_eq!(
            auth.approve(&refused.id, NOW).unwrap_err(),
            AuthorizationError::Capacity,
            "phones in use are never dropped"
        );

        auth.revoke(devices[3].id()).unwrap();
        auth.revoke(devices[5].id()).unwrap();
        assert_eq!(auth.devices().len(), MAX_DEVICES);
        let added = paired(&mut auth, &key());

        let kept = auth.devices();
        assert_eq!(kept.len(), MAX_DEVICES);
        assert!(kept.iter().any(|device| device.id() == added.id()));
        assert_eq!(kept.iter().filter(|device| device.is_revoked()).count(), 1);
        MobileAuthorization::restore(auth.snapshot()).unwrap();
    }

    #[test]
    fn pending_requests_expire_and_are_bounded_without_wall_clock_waits() {
        let mut auth = MobileAuthorization::default();
        auth.enable();
        let key = key();
        for _ in 0..MAX_PENDING_PAIRINGS {
            auth.request_pairing("Phone", key.public_key().as_ref(), project(), NOW)
                .unwrap();
        }
        assert_eq!(
            auth.request_pairing("Phone", key.public_key().as_ref(), project(), NOW)
                .unwrap_err(),
            AuthorizationError::Capacity
        );
        let pending = auth
            .request_pairing(
                "Phone",
                key.public_key().as_ref(),
                project(),
                NOW + PAIRING_TTL_SECS,
            )
            .unwrap();
        assert_eq!(
            auth.approve(&pending.id, NOW + 2 * PAIRING_TTL_SECS)
                .unwrap_err(),
            AuthorizationError::Expired
        );
    }

    /// The PC issues an invite and the coordinator reports `peer` claimed it.
    fn claim(auth: &mut MobileAuthorization, peer: &PeerBinding) {
        let invite = auth.issue_invite(NOW).unwrap();
        auth.claim_invite(invite.invite_id, peer.connection_id, NOW)
            .unwrap();
    }

    fn fresh_connection(peer: &PeerBinding) -> PeerBinding {
        let mut fresh = peer.clone();
        fresh.connection_id = Uuid::new_v4();
        fresh
    }

    fn peer_pairing(
        auth: &mut MobileAuthorization,
        peer: &PeerBinding,
        key: &EcdsaKeyPair,
    ) -> (PendingPairing, Vec<u8>) {
        claim(auth, peer);
        let (pending, challenge) = auth
            .request_pairing_peer_bound("Phone", key.public_key().as_ref(), project(), peer, NOW)
            .unwrap();
        assert_eq!(challenge.id, pending.id);
        let signature = key
            .sign(&SystemRandom::new(), &challenge.signing_payload)
            .unwrap();
        (pending, signature.as_ref().to_vec())
    }

    #[test]
    fn peer_pairing_signs_exact_context_and_approves_only_the_proven_peer() {
        let (mut auth, peer) = bound_authority();
        let key = key();
        claim(&mut auth, &peer);
        let (pending, challenge) = auth
            .request_pairing_peer_bound("Phone", key.public_key().as_ref(), project(), &peer, NOW)
            .unwrap();
        let payload: serde_json::Value =
            serde_json::from_slice(&challenge.signing_payload).unwrap();
        let nonce = payload[11].as_str().unwrap();
        assert_eq!(hex::decode(nonce).unwrap().len(), 32);
        assert_eq!(
            payload,
            serde_json::json!([
                "gwt-mobile-pair-v1",
                "pc-host",
                "mobile-client",
                peer.host,
                auth.runtime.lock().unwrap().host_epoch.to_string(),
                hex::encode(ring::digest::digest(
                    &ring::digest::SHA256,
                    key.public_key().as_ref()
                )),
                "Phone",
                project().as_str(),
                peer.connection_id.to_string(),
                hex::encode([1; 32]),
                hex::encode([2; 32]),
                nonce,
                pending.id,
                NOW,
                NOW + PAIRING_TTL_SECS
            ])
        );
        let mut other_connection = peer.clone();
        other_connection.connection_id = Uuid::new_v4();
        assert_eq!(
            auth.approve_peer_bound(&pending.id, &peer, NOW)
                .unwrap_err(),
            AuthorizationError::WrongPeer,
            "an unproven request must not be approvable"
        );
        let signature = key
            .sign(&SystemRandom::new(), &challenge.signing_payload)
            .unwrap();
        let proven = auth
            .prove_pairing(&pending.id, &peer, signature.as_ref(), NOW)
            .unwrap();
        assert_eq!(proven.id, pending.id);
        assert_eq!(
            auth.approve(&pending.id, NOW).unwrap_err(),
            AuthorizationError::WrongPeer,
            "legacy approval must not bypass the peer binding"
        );
        assert_eq!(
            auth.approve_peer_bound(&pending.id, &other_connection, NOW)
                .unwrap_err(),
            AuthorizationError::WrongPeer
        );
        let mut other_fingerprint = peer.clone();
        other_fingerprint.mobile_fingerprint = [9; 32];
        assert_eq!(
            auth.approve_peer_bound(&pending.id, &other_fingerprint, NOW)
                .unwrap_err(),
            AuthorizationError::WrongPeer
        );
        assert!(auth.devices().is_empty());
        let device = auth.approve_peer_bound(&pending.id, &peer, NOW).unwrap();
        assert_eq!(device.project, project().as_str());
        assert_eq!(auth.devices().len(), 1);
        assert_eq!(
            auth.approve_peer_bound(&pending.id, &peer, NOW)
                .unwrap_err(),
            AuthorizationError::UnknownRequest
        );
        let mut session = peer_session(&mut auth, &peer, &device, &key);
        assert_eq!(auth.dispatch(&mut session, &project(), 0, NOW, || 7), Ok(7));
    }

    #[test]
    fn peer_pairing_rejects_wrong_key_peer_host_expiry_and_consumes_failed_proofs() {
        let (mut auth, peer) = bound_authority();
        let key = key();

        let (pending, _) = peer_pairing(&mut auth, &peer, &key);
        let (_, foreign_signature) = {
            let other = self::key();
            let other_peer = fresh_connection(&peer);
            claim(&mut auth, &other_peer);
            let (_, challenge) = auth
                .request_pairing_peer_bound(
                    "Other",
                    other.public_key().as_ref(),
                    project(),
                    &other_peer,
                    NOW,
                )
                .unwrap();
            let sig = other
                .sign(&SystemRandom::new(), &challenge.signing_payload)
                .unwrap();
            ((), sig.as_ref().to_vec())
        };
        assert_eq!(
            auth.prove_pairing(&pending.id, &peer, &foreign_signature, NOW)
                .unwrap_err(),
            AuthorizationError::InvalidSignature
        );
        assert_eq!(
            auth.prove_pairing(&pending.id, &peer, &foreign_signature, NOW)
                .unwrap_err(),
            AuthorizationError::UnknownRequest,
            "a failed proof consumes the request"
        );

        let peer = fresh_connection(&peer);
        let other_connection = fresh_connection(&peer);
        let (pending, signature) = peer_pairing(&mut auth, &peer, &key);
        assert_eq!(
            auth.prove_pairing(&pending.id, &other_connection, &signature, NOW)
                .unwrap_err(),
            AuthorizationError::WrongPeer
        );
        assert_eq!(
            auth.approve_peer_bound(&pending.id, &peer, NOW)
                .unwrap_err(),
            AuthorizationError::UnknownRequest
        );

        let peer = fresh_connection(&peer);
        let (pending, signature) = peer_pairing(&mut auth, &peer, &key);
        assert_eq!(
            auth.request_pairing_peer_bound(
                "Phone",
                self::key().public_key().as_ref(),
                project(),
                &peer,
                NOW
            )
            .unwrap_err(),
            AuthorizationError::Capacity,
            "one connection holds at most one pending pairing"
        );
        assert_eq!(
            auth.prove_pairing(&pending.id, &peer, &signature, NOW + PAIRING_TTL_SECS)
                .unwrap_err(),
            AuthorizationError::Expired
        );

        let peer = fresh_connection(&peer);
        let (pending, signature) = peer_pairing(&mut auth, &peer, &key);
        auth.close_pairing_connection(peer.connection_id);
        assert_eq!(
            auth.prove_pairing(&pending.id, &peer, &signature, NOW)
                .unwrap_err(),
            AuthorizationError::UnknownRequest
        );

        let mut foreign = fresh_connection(&peer);
        claim(&mut auth, &foreign);
        foreign.host =
            HostBinding::new(&Uuid::new_v4().to_string(), "https://mobile.example").unwrap();
        assert_eq!(
            auth.request_pairing_peer_bound(
                "Phone",
                key.public_key().as_ref(),
                project(),
                &foreign,
                NOW
            )
            .unwrap_err(),
            AuthorizationError::WrongPeer
        );

        let legacy = auth
            .request_pairing("Phone", key.public_key().as_ref(), project(), NOW)
            .unwrap();
        assert_eq!(
            auth.prove_pairing(&legacy.id, &peer, &signature, NOW)
                .unwrap_err(),
            AuthorizationError::WrongPeer
        );
        assert_eq!(auth.devices().len(), 0);
    }

    #[test]
    fn peer_pairing_requires_one_claimed_pc_invite_per_request() {
        let (mut auth, peer) = bound_authority();
        let key = key();
        let request = |auth: &mut MobileAuthorization, peer: &PeerBinding| {
            auth.request_pairing_peer_bound(
                "Phone",
                key.public_key().as_ref(),
                project(),
                peer,
                NOW,
            )
            .map(|(pending, _)| pending)
        };

        assert_eq!(
            request(&mut auth, &peer).unwrap_err(),
            AuthorizationError::UnknownRequest,
            "a connection that claimed no invite (e.g. a reconnect) cannot pair"
        );

        let invite = auth.issue_invite(NOW).unwrap();
        assert_eq!(
            Sha256::digest(invite.secret.as_slice()).as_slice(),
            invite.invite_id
        );
        assert_eq!(invite.expires_at, NOW + PAIRING_TTL_SECS);
        assert_eq!(
            auth.claim_invite([7; 32], peer.connection_id, NOW)
                .unwrap_err(),
            AuthorizationError::UnknownRequest
        );
        assert_eq!(
            auth.claim_invite(invite.invite_id, Uuid::nil(), NOW)
                .unwrap_err(),
            AuthorizationError::WrongPeer
        );
        assert_eq!(
            auth.claim_invite(invite.invite_id, peer.connection_id, NOW + PAIRING_TTL_SECS)
                .unwrap_err(),
            AuthorizationError::Expired
        );

        let invite = auth.issue_invite(NOW).unwrap();
        auth.claim_invite(invite.invite_id, peer.connection_id, NOW)
            .unwrap();
        for connection in [peer.connection_id, Uuid::new_v4()] {
            assert_eq!(
                auth.claim_invite(invite.invite_id, connection, NOW)
                    .unwrap_err(),
                AuthorizationError::WrongPeer,
                "an invite is claimed once, by one connection"
            );
        }
        assert_eq!(
            request(&mut auth, &fresh_connection(&peer)).unwrap_err(),
            AuthorizationError::UnknownRequest,
            "another connection cannot use this claim"
        );
        let pending = request(&mut auth, &peer).unwrap();
        assert_eq!(
            auth.prove_pairing(&pending.id, &peer, &[0; 64], NOW)
                .unwrap_err(),
            AuthorizationError::InvalidSignature
        );
        assert_eq!(
            request(&mut auth, &peer).unwrap_err(),
            AuthorizationError::UnknownRequest,
            "a retry after a consumed request needs a new PC invite"
        );

        let closed = fresh_connection(&peer);
        claim(&mut auth, &closed);
        request(&mut auth, &closed).unwrap();
        auth.close_pairing_connection(closed.connection_id);
        assert_eq!(
            request(&mut auth, &closed).unwrap_err(),
            AuthorizationError::UnknownRequest
        );

        let late = fresh_connection(&peer);
        claim(&mut auth, &late);
        assert_eq!(
            auth.request_pairing_peer_bound(
                "Phone",
                key.public_key().as_ref(),
                project(),
                &late,
                NOW + PAIRING_TTL_SECS
            )
            .unwrap_err(),
            AuthorizationError::UnknownRequest,
            "an expired claim admits no request"
        );

        let ok = fresh_connection(&peer);
        let (pending, signature) = peer_pairing(&mut auth, &ok, &key);
        auth.prove_pairing(&pending.id, &ok, &signature, NOW)
            .unwrap();
        auth.approve_peer_bound(&pending.id, &ok, NOW).unwrap();
        assert_eq!(auth.devices().len(), 1);
    }

    #[test]
    fn invites_are_bounded_and_discarded_with_the_host_epoch() {
        let (mut auth, peer) = bound_authority();
        for _ in 0..MAX_PENDING_PAIRINGS {
            auth.issue_invite(NOW).unwrap();
        }
        assert_eq!(
            auth.issue_invite(NOW).err(),
            Some(AuthorizationError::Capacity)
        );
        assert!(auth.issue_invite(NOW + PAIRING_TTL_SECS).is_ok());

        let (mut auth, _) = bound_authority();
        let invite = auth.issue_invite(NOW).unwrap();
        auth.disable();
        assert_eq!(
            auth.issue_invite(NOW).err(),
            Some(AuthorizationError::Disabled)
        );
        auth.enable();
        assert_eq!(
            auth.claim_invite(invite.invite_id, peer.connection_id, NOW)
                .unwrap_err(),
            AuthorizationError::UnknownRequest,
            "a new Host epoch forgets every earlier invite"
        );
    }

    #[test]
    fn peer_pairing_approval_saves_without_peer_binding() {
        let (mut auth, peer) = bound_authority();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("devices.json");
        let key = key();
        let (pending, signature) = peer_pairing(&mut auth, &peer, &key);
        auth.prove_pairing(&pending.id, &peer, &signature, NOW)
            .unwrap();
        let device = auth
            .approve_peer_bound_and_save(&pending.id, &peer, NOW, &path)
            .unwrap();
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.contains(&device.id));
        assert!(!saved.contains(&peer.connection_id.to_string()));
        assert!(!saved.contains(&hex::encode([2; 32])));
    }

    #[test]
    fn webcrypto_fixed_signature_is_project_bound_and_not_replayable() {
        let mut auth = MobileAuthorization::default();
        auth.enable();
        let key = key();
        let device = paired(&mut auth, &key);
        assert_eq!(
            auth.challenge(&device.id, &other_project(), NOW)
                .unwrap_err(),
            AuthorizationError::WrongProject
        );
        let challenge = auth.challenge(&device.id, &project(), NOW).unwrap();
        let signature = key
            .sign(&SystemRandom::new(), &challenge.signing_payload)
            .unwrap();
        let mut session = auth
            .authenticate(&challenge.id, signature.as_ref(), NOW)
            .unwrap();
        assert_eq!(
            auth.authenticate(&challenge.id, signature.as_ref(), NOW)
                .unwrap_err(),
            AuthorizationError::UnknownRequest
        );
        let mut dispatched = 0;
        auth.dispatch(&mut session, &project(), 0, NOW, || dispatched += 1)
            .unwrap();
        assert_eq!(
            auth.dispatch(&mut session, &project(), 0, NOW, || dispatched += 1),
            Err(AuthorizationError::Replay)
        );
        assert_eq!(
            auth.dispatch(&mut session, &other_project(), 1, NOW, || dispatched += 1),
            Err(AuthorizationError::WrongProject)
        );
        auth.dispatch(&mut session, &project(), 1, NOW, || dispatched += 1)
            .unwrap();
        assert_eq!(dispatched, 2);
    }

    #[test]
    fn bad_signatures_and_expired_challenges_never_authenticate() {
        let mut auth = MobileAuthorization::default();
        auth.enable();
        let key = key();
        let device = paired(&mut auth, &key);
        let challenge = auth.challenge(&device.id, &project(), NOW).unwrap();
        assert_eq!(
            auth.authenticate(&challenge.id, &[0; 64], NOW).unwrap_err(),
            AuthorizationError::InvalidSignature
        );
        assert_eq!(
            auth.authenticate(&challenge.id, &[0; 64], NOW).unwrap_err(),
            AuthorizationError::UnknownRequest
        );
        let challenge = auth.challenge(&device.id, &project(), NOW).unwrap();
        let signature = key
            .sign(&SystemRandom::new(), &challenge.signing_payload)
            .unwrap();
        assert_eq!(
            auth.authenticate(&challenge.id, signature.as_ref(), NOW + CHALLENGE_TTL_SECS)
                .unwrap_err(),
            AuthorizationError::Expired
        );
    }

    #[test]
    fn challenge_capacity_is_per_device_and_recovers_after_consumption_or_expiry() {
        let mut auth = MobileAuthorization::default();
        auth.enable();
        let key = key();
        let device = paired(&mut auth, &key);
        let mut challenges: Vec<_> = (0..4)
            .map(|_| auth.challenge(&device.id, &project(), NOW).unwrap())
            .collect();
        assert_eq!(
            auth.challenge(&device.id, &project(), NOW).unwrap_err(),
            AuthorizationError::Capacity
        );
        let other_key = self::key();
        let other = paired(&mut auth, &other_key);
        let mut peer = session(&mut auth, &other, &other_key);
        auth.dispatch(&mut peer, &project(), 0, NOW, || ()).unwrap();

        // Refusal preserves issued challenges; either response consumes one slot.
        let challenge = challenges.pop().unwrap();
        let signature = key
            .sign(&SystemRandom::new(), &challenge.signing_payload)
            .unwrap();
        auth.authenticate(&challenge.id, signature.as_ref(), NOW)
            .unwrap();
        let replacement = auth.challenge(&device.id, &project(), NOW).unwrap();
        assert_eq!(
            auth.authenticate(&replacement.id, &[0; 64], NOW)
                .unwrap_err(),
            AuthorizationError::InvalidSignature
        );
        auth.challenge(&device.id, &project(), NOW).unwrap();
        assert_eq!(
            auth.challenge(&device.id, &project(), NOW).unwrap_err(),
            AuthorizationError::Capacity
        );
        auth.challenge(&device.id, &project(), NOW + CHALLENGE_TTL_SECS)
            .unwrap();
    }

    #[test]
    fn challenge_capacity_remains_globally_bounded_and_recovers_after_revocation() {
        let mut auth = MobileAuthorization::default();
        auth.enable();
        let devices: Vec<_> = (0..16).map(|_| paired(&mut auth, &key())).collect();
        for device in &devices {
            for _ in 0..4 {
                auth.challenge(&device.id, &project(), NOW).unwrap();
            }
        }
        let other = paired(&mut auth, &key());
        assert_eq!(
            auth.challenge(&other.id, &project(), NOW).unwrap_err(),
            AuthorizationError::Capacity
        );
        auth.revoke(&devices[0].id).unwrap();
        auth.challenge(&other.id, &project(), NOW).unwrap();
    }

    #[test]
    fn revocation_rejects_live_sessions_queued_operations_and_reconnection() {
        let mut auth = MobileAuthorization::default();
        auth.enable();
        let key = key();
        let device = paired(&mut auth, &key);
        let mut session = session(&mut auth, &device, &key);
        let challenge = auth.challenge(&device.id, &project(), NOW).unwrap();
        auth.revoke(&device.id).unwrap();
        assert_eq!(
            auth.dispatch(&mut session, &project(), 0, NOW, || panic!(
                "revoked effect ran"
            )),
            Err(AuthorizationError::Revoked)
        );
        assert_eq!(
            auth.challenge(&device.id, &project(), NOW).unwrap_err(),
            AuthorizationError::Revoked
        );
        assert_eq!(
            auth.authenticate(&challenge.id, &[0; 64], NOW).unwrap_err(),
            AuthorizationError::UnknownRequest
        );
    }

    #[test]
    fn expiry_disable_and_host_restart_invalidate_sessions() {
        let mut auth = MobileAuthorization::default();
        auth.enable();
        let key = key();
        let device = paired(&mut auth, &key);
        let mut old = session(&mut auth, &device, &key);
        assert_eq!(
            auth.dispatch(&mut old, &project(), 0, NOW + SESSION_TTL_SECS, || ()),
            Err(AuthorizationError::Expired)
        );
        let mut old = session(&mut auth, &device, &key);
        auth.disable();
        assert_eq!(
            auth.dispatch(&mut old, &project(), 0, NOW, || ()),
            Err(AuthorizationError::Disabled)
        );
        auth.enable();
        assert_eq!(
            auth.dispatch(&mut old, &project(), 0, NOW, || ()),
            Err(AuthorizationError::StaleSession)
        );
        let mut old = session(&mut auth, &device, &key);
        auth.dispatch(&mut old, &project(), 0, NOW, || ()).unwrap();
        let encoded = serde_json::to_string(&auth.snapshot()).unwrap();
        let mut restored =
            MobileAuthorization::restore(serde_json::from_str(&encoded).unwrap()).unwrap();
        assert_eq!(
            restored.challenge(&device.id, &project(), NOW).unwrap_err(),
            AuthorizationError::Disabled
        );
        restored.enable();
        assert_eq!(
            restored.dispatch(&mut old, &project(), 1, NOW, || ()),
            Err(AuthorizationError::StaleSession)
        );
        let mut fresh = session(&mut restored, &device, &key);
        restored
            .dispatch(&mut fresh, &project(), 0, NOW, || ())
            .unwrap();
        assert_eq!(
            restored
                .challenge(&device.id, &project(), NOW + DEVICE_TTL_SECS)
                .unwrap_err(),
            AuthorizationError::Expired
        );
        restored.revoke(&device.id).unwrap();
        let mut restored = MobileAuthorization::restore(restored.snapshot()).unwrap();
        restored.enable();
        assert_eq!(
            restored.challenge(&device.id, &project(), NOW).unwrap_err(),
            AuthorizationError::Revoked
        );
    }

    #[test]
    fn snapshot_restore_rejects_corrupt_and_duplicate_credentials() {
        let mut auth = MobileAuthorization::default();
        auth.enable();
        let device = paired(&mut auth, &key());
        assert!(matches!(
            MobileAuthorization::restore(vec![device.clone(); MAX_DEVICES + 1]),
            Err(AuthorizationError::Capacity)
        ));
        assert!(matches!(
            MobileAuthorization::restore(vec![device.clone(), device.clone()]),
            Err(AuthorizationError::InvalidDevice)
        ));
        let mut duplicate_key = device.clone();
        duplicate_key.id = Uuid::new_v4().to_string();
        assert!(matches!(
            MobileAuthorization::restore(vec![device.clone(), duplicate_key]),
            Err(AuthorizationError::DuplicateKey)
        ));
        let mut invalid_project = device.clone();
        invalid_project.project = "../other-project".into();
        assert!(matches!(
            MobileAuthorization::restore(vec![invalid_project]),
            Err(AuthorizationError::InvalidDevice)
        ));
        let mut invalid_expiry = device.clone();
        invalid_expiry.expires_at += 1;
        assert!(matches!(
            MobileAuthorization::restore(vec![invalid_expiry]),
            Err(AuthorizationError::InvalidDevice)
        ));
        let mut invalid_key = device;
        invalid_key.public_key.clear();
        assert!(matches!(
            MobileAuthorization::restore(vec![invalid_key]),
            Err(AuthorizationError::InvalidDevice)
        ));
    }

    #[test]
    fn host_bound_snapshot_requires_explicit_migration_and_preserves_device_updates() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("devices.json");
        let binding =
            HostBinding::new(&Uuid::new_v4().to_string(), "https://EXAMPLE.com:443/").unwrap();
        let mut auth = MobileAuthorization::default();
        auth.enable();
        let key = key();
        let device = paired(&mut auth, &key);
        let revoked = paired(&mut auth, &self::key());
        auth.revoke(&revoked.id).unwrap();
        let mut old = session(&mut auth, &device, &key);
        auth.save(&path).unwrap();
        let legacy = std::fs::read(&path).unwrap();
        assert!(MobileAuthorization::load_bound(&path, &binding).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), legacy);

        let migrated = MobileAuthorization::bind_legacy_snapshot(&path, &binding).unwrap();
        assert_eq!(migrated.check_enabled(), Err(AuthorizationError::Disabled));
        assert_eq!(migrated.snapshot().len(), 2);
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["schema_version"], 2);
        let legacy: serde_json::Value = serde_json::from_slice(&legacy).unwrap();
        assert_eq!(saved["devices"], legacy["devices"]);
        assert_eq!(
            saved["host_binding"]["coordinator_origin"],
            "https://example.com"
        );
        assert!(MobileAuthorization::load(&path).is_err());
        let mut restored = MobileAuthorization::load_bound(&path, &binding).unwrap();
        assert_eq!(restored.check_enabled(), Err(AuthorizationError::Disabled));
        restored.enable();
        assert_eq!(
            restored.dispatch(&mut old, &project(), 0, NOW, || ()),
            Err(AuthorizationError::StaleSession)
        );
        assert_eq!(
            restored
                .challenge(&revoked.id, &project(), NOW)
                .unwrap_err(),
            AuthorizationError::Revoked
        );
        let pending = restored
            .request_pairing("Tablet", self::key().public_key().as_ref(), project(), NOW)
            .unwrap();
        let added = restored.approve_and_save(&pending.id, NOW, &path).unwrap();
        let missing = dir.path().join("missing/devices.json");
        assert!(matches!(
            restored.revoke_and_save(&added.id, &missing),
            Err(DeviceUpdateError::Storage(_))
        ));
        assert_eq!(restored.check_enabled(), Err(AuthorizationError::Disabled));
        restored.save(&path).unwrap();
        let recovered = MobileAuthorization::load_bound(&path, &binding).unwrap();
        assert_eq!(recovered.snapshot().len(), 3);
        assert!(recovered
            .devices()
            .iter()
            .find(|d| d.id() == added.id)
            .unwrap()
            .is_revoked());
        assert_eq!(recovered.check_enabled(), Err(AuthorizationError::Disabled));
    }

    #[test]
    fn host_bound_snapshot_rejects_mismatch_rebinding_and_invalid_envelopes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("devices.json");
        let id = Uuid::new_v4().to_string();
        let binding = HostBinding::new(&id, "https://example.com").unwrap();
        assert!(MobileAuthorization::bind_legacy_snapshot(&path, &binding).is_err());
        let fresh = MobileAuthorization::load_bound(&path, &binding).unwrap();
        assert!(!path.exists());
        assert_eq!(fresh.check_enabled(), Err(AuthorizationError::Disabled));
        fresh.save(&path).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        for other in [
            HostBinding::new(&Uuid::new_v4().to_string(), "https://example.com").unwrap(),
            HostBinding::new(&id, "https://other.example.com").unwrap(),
            HostBinding::new(&id, "https://example.com:8443").unwrap(),
        ] {
            assert!(MobileAuthorization::load_bound(&path, &other).is_err());
            assert!(MobileAuthorization::bind_legacy_snapshot(&path, &other).is_err());
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
        }
        assert!(MobileAuthorization::bind_legacy_snapshot(&path, &binding).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        let valid: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        for (field, value) in [
            ("schema_version", serde_json::json!(1)),
            ("schema_version", serde_json::json!(3)),
            ("host_binding", serde_json::Value::Null),
            (
                "host_binding",
                serde_json::json!({"host_id": "invalid", "coordinator_origin": "https://example.com"}),
            ),
            (
                "host_binding",
                serde_json::json!({"host_id": id, "coordinator_origin": "http://example.com"}),
            ),
            ("unexpected", serde_json::json!(true)),
        ] {
            let mut invalid = valid.clone();
            invalid[field] = value;
            let encoded = serde_json::to_vec(&invalid).unwrap();
            std::fs::write(&path, &encoded).unwrap();
            assert!(MobileAuthorization::load_bound(&path, &binding).is_err());
            assert!(MobileAuthorization::load(&path).is_err());
            assert!(MobileAuthorization::bind_legacy_snapshot(&path, &binding).is_err());
            assert_eq!(std::fs::read(&path).unwrap(), encoded);
        }
        std::fs::write(&path, br#"{"schema_version":2,"devices":[]}"#).unwrap();
        assert!(MobileAuthorization::load_bound(&path, &binding).is_err());
    }

    #[test]
    fn host_bound_snapshot_oversize_migration_preserves_legacy_and_can_recover() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("devices.json");
        let mut auth = MobileAuthorization::default();
        auth.enable();
        paired(&mut auth, &key());
        auth.save(&path).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let id = Uuid::new_v4().to_string();
        let oversized =
            HostBinding::new(&id, &format!("https://{}.example", "a".repeat(128 * 1024))).unwrap();
        assert!(MobileAuthorization::bind_legacy_snapshot(&path, &oversized).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        let binding = HostBinding::new(&id, "https://example.com").unwrap();
        MobileAuthorization::bind_legacy_snapshot(&path, &binding).unwrap();
        assert_eq!(
            MobileAuthorization::load_bound(&path, &binding)
                .unwrap()
                .devices()
                .len(),
            1
        );
    }

    #[test]
    fn host_binding_validates_origins_and_normalizes_identity_on_deserialization() {
        let id = Uuid::new_v4().to_string();
        let expected = HostBinding::new(&id, "https://example.com").unwrap();
        let encoded = serde_json::json!({"host_id": id.to_uppercase(), "coordinator_origin": "https://EXAMPLE.com:443/"});
        assert_eq!(
            serde_json::from_value::<HostBinding>(encoded).unwrap(),
            expected
        );
        assert!(HostBinding::new("invalid", "https://example.com").is_err());
        assert!(serde_json::from_value::<HostBinding>(serde_json::json!({
            "host_id": "invalid", "coordinator_origin": "https://example.com"
        }))
        .is_err());
        assert!(serde_json::from_value::<HostBinding>(serde_json::json!({
            "host_id": id, "coordinator_origin": "http://example.com"
        }))
        .is_err());
        for origin in [
            "http://example.com",
            "https://@example.com",
            "https://user:password@example.com",
            "https://example.com/mobile/",
            "https://example.com/mobile/..",
            "https://example.com?secret=x",
            "https://example.com#secret",
            "https://example.com\n",
        ] {
            assert!(HostBinding::new(&id, origin).is_err(), "{origin:?}");
        }
    }

    #[test]
    fn disk_roundtrip_restores_devices_disabled_without_transient_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("devices.json");
        let mut auth = MobileAuthorization::load(&path).unwrap();
        assert!(auth.devices().is_empty());
        assert_eq!(auth.check_enabled(), Err(AuthorizationError::Disabled));
        assert!(!path.exists());
        auth.enable();
        let key = key();
        let device = paired(&mut auth, &key);
        let mut old = session(&mut auth, &device, &key);
        let pending = auth
            .request_pairing("Tablet", self::key().public_key().as_ref(), project(), NOW)
            .unwrap();
        let challenge = auth.challenge(&device.id, &project(), NOW).unwrap();
        let signature = key
            .sign(&SystemRandom::new(), &challenge.signing_payload)
            .unwrap();
        auth.save(&path).unwrap();

        let mut restored = MobileAuthorization::load(&path).unwrap();
        assert_eq!(restored.check_enabled(), Err(AuthorizationError::Disabled));
        restored.enable();
        assert_eq!(
            restored.dispatch(&mut old, &project(), 0, NOW, || ()),
            Err(AuthorizationError::StaleSession)
        );
        assert_eq!(
            restored.approve(&pending.id, NOW).unwrap_err(),
            AuthorizationError::UnknownRequest
        );
        assert_eq!(
            restored
                .authenticate(&challenge.id, signature.as_ref(), NOW)
                .unwrap_err(),
            AuthorizationError::UnknownRequest
        );
        let mut fresh = session(&mut restored, &device, &key);
        restored
            .dispatch(&mut fresh, &project(), 0, NOW, || ())
            .unwrap();
    }

    #[test]
    fn disk_replacement_preserves_revocation_and_private_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("devices.json");
        let mut auth = MobileAuthorization::default();
        auth.enable();
        let device = paired(&mut auth, &key());
        auth.save(&path).unwrap();
        auth.revoke(&device.id).unwrap();
        auth.save(&path).unwrap();
        let mut restored = MobileAuthorization::load(&path).unwrap();
        restored.enable();
        assert_eq!(
            restored.challenge(&device.id, &project(), NOW).unwrap_err(),
            AuthorizationError::Revoked
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn disk_load_rejects_corruption_unknown_schema_oversize_and_invalid_devices() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("devices.json");
        let mut auth = MobileAuthorization::default();
        auth.enable();
        paired(&mut auth, &key());
        auth.save(&path).unwrap();
        let valid = std::fs::read_to_string(&path).unwrap();
        let mut invalid_device: serde_json::Value = serde_json::from_str(&valid).unwrap();
        invalid_device["devices"][0]["project"] = "../other-project".into();
        for invalid in [
            "{".into(),
            r#"{"schema_version":2,"devices":[]}"#.into(),
            r#"{"schema_version":1,"devices":[],"enabled":true}"#.into(),
            format!("{valid}{}", " ".repeat(128 * 1024)),
            invalid_device.to_string(),
        ] {
            std::fs::write(&path, &invalid).unwrap();
            assert!(matches!(
                MobileAuthorization::load(&path),
                Err(error) if error.kind() == std::io::ErrorKind::InvalidData
            ));
            assert_eq!(std::fs::read_to_string(&path).unwrap(), invalid);
        }
    }

    #[test]
    fn persisted_updates_save_before_success_and_leave_authorization_rejections_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("devices.json");
        let mut auth = MobileAuthorization::default();
        auth.enable();
        let key = key();
        let pending = auth
            .request_pairing("Phone", key.public_key().as_ref(), project(), NOW)
            .unwrap();
        let device = auth.approve_and_save(&pending.id, NOW, &path).unwrap();
        let mut restored = MobileAuthorization::load(&path).unwrap();
        restored.enable();
        session(&mut restored, &device, &key);

        let before = std::fs::read(&path).unwrap();
        let missing = dir.path().join("missing/devices.json");
        assert!(matches!(
            auth.approve_and_save(&pending.id, NOW, &missing),
            Err(DeviceUpdateError::Authorization(
                AuthorizationError::UnknownRequest
            ))
        ));
        assert!(matches!(
            auth.revoke_and_save("unknown", &missing),
            Err(DeviceUpdateError::Authorization(
                AuthorizationError::UnknownDevice
            ))
        ));
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert_eq!(auth.check_enabled(), Ok(()));

        auth.revoke_and_save(&device.id, &path).unwrap();
        let mut restored = MobileAuthorization::load(&path).unwrap();
        restored.enable();
        assert_eq!(
            restored.challenge(&device.id, &project(), NOW).unwrap_err(),
            AuthorizationError::Revoked
        );
        assert_eq!(auth.check_enabled(), Ok(()));
    }

    #[test]
    fn failed_approval_save_disables_access_and_clears_transient_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("missing/devices.json");
        let mut auth = MobileAuthorization::default();
        auth.enable();
        let key = key();
        let device = paired(&mut auth, &key);
        let mut old = session(&mut auth, &device, &key);
        let challenge = auth.challenge(&device.id, &project(), NOW).unwrap();
        let pending = auth
            .request_pairing("Tablet", self::key().public_key().as_ref(), project(), NOW)
            .unwrap();
        let unapproved = auth
            .request_pairing("Other", self::key().public_key().as_ref(), project(), NOW)
            .unwrap();
        assert!(matches!(
            auth.approve_and_save(&pending.id, NOW, &path),
            Err(DeviceUpdateError::Storage(error)) if error.kind() == io::ErrorKind::NotFound
        ));
        assert_eq!(auth.check_enabled(), Err(AuthorizationError::Disabled));
        assert_eq!(auth.devices().len(), 2);
        assert_eq!(
            auth.dispatch(&mut old, &project(), 0, NOW, || panic!("disabled effect")),
            Err(AuthorizationError::Disabled)
        );

        std::fs::create_dir(path.parent().unwrap()).unwrap();
        auth.save(&path).unwrap();
        assert_eq!(auth.check_enabled(), Err(AuthorizationError::Disabled));
        auth.enable();
        assert_eq!(
            auth.dispatch(&mut old, &project(), 0, NOW, || panic!("stale effect")),
            Err(AuthorizationError::StaleSession)
        );
        assert_eq!(
            auth.authenticate(&challenge.id, &[], NOW).unwrap_err(),
            AuthorizationError::UnknownRequest
        );
        assert_eq!(
            auth.approve(&unapproved.id, NOW).unwrap_err(),
            AuthorizationError::UnknownRequest
        );
        assert_eq!(MobileAuthorization::load(&path).unwrap().devices().len(), 2);
        session(&mut auth, &device, &key);
    }

    #[test]
    fn failed_revocation_save_preserves_tombstone_through_repair() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("devices.json");
        let mut auth = MobileAuthorization::default();
        auth.enable();
        let key = key();
        let device = paired(&mut auth, &key);
        let mut old = session(&mut auth, &device, &key);
        auth.save(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(matches!(
            auth.revoke_and_save(&device.id, &path),
            Err(DeviceUpdateError::Storage(_))
        ));
        assert_eq!(auth.check_enabled(), Err(AuthorizationError::Disabled));
        assert!(auth.devices()[0].is_revoked());
        assert_eq!(
            auth.dispatch(&mut old, &project(), 0, NOW, || panic!("disabled effect")),
            Err(AuthorizationError::Disabled)
        );
        std::fs::remove_dir(&path).unwrap();
        auth.save(&path).unwrap();
        auth.enable();
        let mut restored = MobileAuthorization::load(&path).unwrap();
        restored.enable();
        for authority in [&mut auth, &mut restored] {
            assert_eq!(
                authority
                    .challenge(&device.id, &project(), NOW)
                    .unwrap_err(),
                AuthorizationError::Revoked
            );
        }
    }

    #[test]
    fn disk_io_failures_are_returned_without_leaving_temporary_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("devices.json");
        std::fs::create_dir(&path).unwrap();
        let auth = MobileAuthorization::default();
        assert!(MobileAuthorization::load(&path).is_err());
        assert!(auth.save(&path).is_err());
        assert!(path.is_dir());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        assert!(auth.save(&path.join("missing/devices.json")).is_err());
    }
    #[cfg(unix)]
    fn registered_fixture() -> (
        tempfile::TempDir,
        MobileAuthorization,
        PeerBinding,
        crate::mobile_host::credential::LoadedHostCredential,
    ) {
        use crate::mobile_coordinator::storage::CoordinatorStore;
        use crate::mobile_host::credential::load_host_credential;
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut store = CoordinatorStore::initialize(dir.path(), NOW).unwrap();
        let issued = store
            .issue(
                "https://mobile.example",
                Uuid::new_v4(),
                &[project()],
                NOW + 600,
                NOW,
            )
            .unwrap();
        let binding = HostBinding::new(
            &issued.identity.host_id.to_string(),
            "https://mobile.example",
        )
        .unwrap();
        let credential = load_host_credential(&issued.path, &binding, &project(), NOW).unwrap();
        let mut auth =
            MobileAuthorization::load_bound(&dir.path().join("devices.json"), &binding).unwrap();
        auth.enable();
        let peer = PeerBinding::new(binding, Uuid::new_v4(), [1; 32], [2; 32]).unwrap();
        (dir, auth, peer, credential)
    }

    /// Prepare and accept a coordinator generation in one step, as a Host
    /// actor does when nothing disables it between registration and reply.
    #[cfg(unix)]
    trait RegisterNow {
        fn register_now(
            &mut self,
            credential: &crate::mobile_host::credential::LoadedHostCredential,
            now: Instant,
            wall: u64,
        ) -> Result<RegistrationRenewal, AuthorizationError>;
    }

    #[cfg(unix)]
    impl RegisterNow for MobileAuthorization {
        fn register_now(
            &mut self,
            credential: &crate::mobile_host::credential::LoadedHostCredential,
            now: Instant,
            wall: u64,
        ) -> Result<RegistrationRenewal, AuthorizationError> {
            let epoch = self.prepare_registration(credential)?;
            self.enable_registered(credential, epoch, Uuid::new_v4(), now, wall)
        }
    }

    #[test]
    #[cfg(unix)]
    fn registration_lease_starts_only_on_the_prepared_host_epoch() {
        let (_dir, mut auth, _peer, credential) = registered_fixture();
        let epoch = auth.prepare_registration(&credential).unwrap();
        assert_eq!(auth.runtime.lock().unwrap().host_epoch, epoch);
        assert!(!auth.is_enabled());
        // A disable between registering and the coordinator reply changes the
        // epoch the coordinator recorded; that reply must not start a lease.
        auth.disable();
        assert_eq!(
            auth.enable_registered(&credential, epoch, Uuid::new_v4(), Instant::now(), NOW),
            Err(AuthorizationError::StaleSession)
        );
        assert_eq!(
            auth.poll_registration(Instant::now(), NOW),
            Err(AuthorizationError::Registration(LeaseError::NotRegistered))
        );

        let epoch = auth.prepare_registration(&credential).unwrap();
        let request = auth
            .enable_registered(&credential, epoch, Uuid::new_v4(), Instant::now(), NOW)
            .unwrap();
        auth.accept_registration(
            request.generation(),
            request.nonce(),
            30,
            Instant::now(),
            NOW,
        )
        .unwrap();
        assert!(auth.is_enabled());
        assert_eq!(auth.runtime.lock().unwrap().host_epoch, epoch);
        // An active lease is not a prepared registration: refuse and disable.
        assert_eq!(
            auth.enable_registered(&credential, epoch, Uuid::new_v4(), Instant::now(), NOW),
            Err(AuthorizationError::StaleSession)
        );
        assert!(!auth.is_enabled());
        assert_ne!(auth.runtime.lock().unwrap().host_epoch, epoch);
    }

    #[test]
    #[cfg(unix)]
    fn registration_poll_checks_pending_and_revokes_idle_native_input() {
        use std::time::Duration;
        let (_dir, mut auth, peer, credential) = registered_fixture();
        let key = key();
        let device = paired(&mut auth, &key);
        let started = Instant::now();
        let request = auth.register_now(&credential, started, NOW).unwrap();
        assert_eq!(auth.poll_registration(started, NOW), Ok(None));
        assert_eq!(
            auth.challenge_peer_bound(&device.id, &project(), &peer, NOW)
                .unwrap_err(),
            AuthorizationError::Disabled
        );
        auth.accept_registration(
            request.generation(),
            request.nonce(),
            30,
            Instant::now(),
            NOW,
        )
        .unwrap();
        let session = peer_session(&mut auth, &peer, &device, &key);
        let auth = Arc::new(RwLock::new(auth));
        let connection = Arc::new(MobileConnection::new(auth.clone(), session));
        let input = MobileInputRequest::new(
            connection.clone(),
            "client".into(),
            project(),
            0,
            "pane".into(),
            "text".into(),
        );
        let permit = input.native_permit().unwrap();
        input
            .authorize_native(&permit, || Some(project()), || NOW)
            .unwrap();
        let old_epoch = auth.read().unwrap().runtime.lock().unwrap().host_epoch;
        assert_eq!(
            auth.write()
                .unwrap()
                .poll_registration(started + Duration::from_secs(30), NOW + 30),
            Err(AuthorizationError::Registration(LeaseError::LeaseExpired))
        );
        assert!(permit.is_revoked());
        let closed_epoch = auth.read().unwrap().runtime.lock().unwrap().host_epoch;
        assert_ne!(closed_epoch, old_epoch);
        assert_eq!(
            auth.write()
                .unwrap()
                .poll_registration(started + Duration::from_secs(31), NOW + 31),
            Err(AuthorizationError::Registration(LeaseError::Disabled))
        );
        assert_eq!(
            auth.read().unwrap().runtime.lock().unwrap().host_epoch,
            closed_epoch
        );
        let next = auth
            .write()
            .unwrap()
            .register_now(&credential, Instant::now(), NOW)
            .unwrap();
        auth.write()
            .unwrap()
            .accept_registration(next.generation(), next.nonce(), 30, Instant::now(), NOW)
            .unwrap();
        assert_eq!(
            connection.dispatch(&project(), 1, || NOW, || ()),
            Err(AuthorizationError::StaleSession)
        );
        let session = peer_session(&mut auth.write().unwrap(), &peer, &device, &key);
        let fresh = MobileConnection::new(auth, session);
        assert_eq!(fresh.dispatch(&project(), 0, || NOW, || 7), Ok(7));
    }

    #[test]
    #[cfg(unix)]
    fn registered_authority_requires_a_lease_and_preserves_read_input_fences() {
        use crate::mobile_host::LeaseError;
        use std::time::Instant;
        let (_dir, mut auth, peer, credential) = registered_fixture();
        let key = key();
        let device = paired(&mut auth, &key);
        let request = auth.register_now(&credential, Instant::now(), NOW).unwrap();
        auth.enable();
        assert_eq!(
            auth.challenge_peer_bound(&device.id, &project(), &peer, NOW)
                .unwrap_err(),
            AuthorizationError::Disabled
        );
        assert_eq!(
            auth.accept_registration(Uuid::new_v4(), request.nonce(), 30, Instant::now(), NOW),
            Err(AuthorizationError::Registration(LeaseError::StaleRenewal))
        );
        auth.accept_registration(
            request.generation(),
            request.nonce(),
            30,
            Instant::now(),
            NOW,
        )
        .unwrap();
        let renewal = auth
            .begin_registration_renewal(Instant::now(), NOW)
            .unwrap();
        assert_eq!(
            auth.accept_registration(
                request.generation(),
                request.nonce(),
                30,
                Instant::now(),
                NOW
            ),
            Err(AuthorizationError::Registration(LeaseError::StaleRenewal))
        );
        auth.accept_registration(
            renewal.generation(),
            renewal.nonce(),
            30,
            Instant::now(),
            NOW,
        )
        .unwrap();
        assert_eq!(
            auth.accept_registration(
                renewal.generation(),
                renewal.nonce(),
                30,
                Instant::now(),
                NOW
            ),
            Err(AuthorizationError::Registration(LeaseError::StaleRenewal))
        );
        assert_eq!(
            auth.request_pairing(
                "Other",
                self::key().public_key().as_ref(),
                other_project(),
                NOW
            )
            .unwrap_err(),
            AuthorizationError::WrongProject
        );
        let session = peer_session(&mut auth, &peer, &device, &key);
        let auth = Arc::new(RwLock::new(auth));
        let connection = Arc::new(MobileConnection::new(auth.clone(), session));
        assert_eq!(
            connection.with_authorized_read(&project(), &peer, || NOW, || Ok(7)),
            Ok(7)
        );
        assert_eq!(connection.dispatch(&project(), 0, || NOW, || 9), Ok(9));
        let input = MobileInputRequest::new(
            connection.clone(),
            "client".into(),
            project(),
            1,
            "pane".into(),
            "text".into(),
        );
        let mut saw_deadline = false;
        input
            .authorize_native_with(
                || Some(project()),
                || NOW,
                |_, _, _, deadline| {
                    assert!(deadline.is_some());
                    assert!(auth.try_write().is_err());
                    saw_deadline = true;
                    Ok(())
                },
            )
            .unwrap();
        assert!(saw_deadline);
        auth.write().unwrap().disable();
        auth.write().unwrap().enable();
        assert!(connection
            .with_authorized_read(&project(), &peer, || NOW, || Ok(()))
            .is_err());
        assert!(auth
            .write()
            .unwrap()
            .accept_registration(
                request.generation(),
                request.nonce(),
                30,
                Instant::now(),
                NOW
            )
            .is_err());
        let next = auth
            .write()
            .unwrap()
            .register_now(&credential, Instant::now(), NOW)
            .unwrap();
        auth.write()
            .unwrap()
            .accept_registration(next.generation(), next.nonce(), 30, Instant::now(), NOW)
            .unwrap();
        assert!(
            connection.dispatch(&project(), 2, || NOW, || ()).is_err(),
            "new registration cannot restore old sessions"
        );
        let fresh_session = peer_session(&mut auth.write().unwrap(), &peer, &device, &key);
        let fresh = MobileConnection::new(auth, fresh_session);
        assert_eq!(fresh.dispatch(&project(), 0, || NOW, || 11), Ok(11));
    }

    #[test]
    #[cfg(unix)]
    fn registered_authority_expiry_and_rollback_disable_without_revival() {
        use crate::mobile_host::LeaseError;
        use std::time::{Duration, Instant};
        let (_dir, mut auth, peer, credential) = registered_fixture();
        let key = key();
        let device = paired(&mut auth, &key);
        let request = auth.register_now(&credential, Instant::now(), NOW).unwrap();
        auth.accept_registration(
            request.generation(),
            request.nonce(),
            30,
            Instant::now(),
            NOW,
        )
        .unwrap();
        let session = peer_session(&mut auth, &peer, &device, &key);
        let auth = Arc::new(RwLock::new(auth));
        let connection = Arc::new(MobileConnection::new(auth.clone(), session));
        let input = MobileInputRequest::new(
            connection.clone(),
            "client".into(),
            project(),
            0,
            "pane".into(),
            "text".into(),
        );
        let permit = input.native_permit().unwrap();
        input
            .authorize_native(&permit, || Some(project()), || NOW)
            .unwrap();
        let old_epoch = auth.read().unwrap().runtime.lock().unwrap().host_epoch;
        assert_eq!(
            connection.with_authorized_read(&project(), &peer, || NOW - 1, || Ok(())),
            Err(AuthorizationError::Registration(LeaseError::ClockRollback))
        );
        assert!(permit.is_revoked());
        assert_ne!(
            auth.read().unwrap().runtime.lock().unwrap().host_epoch,
            old_epoch
        );
        assert!(connection.dispatch(&project(), 1, || NOW, || ()).is_err());
        let request = auth
            .write()
            .unwrap()
            .register_now(&credential, Instant::now(), NOW)
            .unwrap();
        auth.write()
            .unwrap()
            .accept_registration(
                request.generation(),
                request.nonce(),
                30,
                Instant::now(),
                NOW,
            )
            .unwrap();
        assert_eq!(
            auth.write()
                .unwrap()
                // test-hygiene: allow-wall-clock-deadline Injects a future observation into the real lease API; no timer wait or latency assertion.
                .begin_registration_renewal(Instant::now() + Duration::from_secs(30), NOW + 30),
            Err(AuthorizationError::Registration(LeaseError::LeaseExpired))
        );
        assert!(auth
            .write()
            .unwrap()
            .accept_registration(
                request.generation(),
                request.nonce(),
                30,
                Instant::now(),
                NOW
            )
            .is_err());
        let request = auth
            .write()
            .unwrap()
            .register_now(&credential, Instant::now(), NOW)
            .unwrap();
        auth.write()
            .unwrap()
            .accept_registration(
                request.generation(),
                request.nonce(),
                30,
                Instant::now(),
                NOW,
            )
            .unwrap();
        let fresh_session = peer_session(&mut auth.write().unwrap(), &peer, &device, &key);
        let fresh = MobileConnection::new(auth.clone(), fresh_session);
        // No timer or renewal check invalidates this lease: the final read must.
        // test-hygiene: allow-wall-clock-deadline An already-expired lease must be rejected by the real final read without a timer or renewal check.
        let past = Instant::now() - Duration::from_secs(60);
        let mut expired = crate::mobile_host::RegistrationLease::new(
            Uuid::new_v4(),
            credential.expires_at(),
            past,
            NOW,
        )
        .unwrap();
        let renewal = expired.begin_renewal(past, NOW).unwrap();
        expired
            .accept_renewal(renewal.generation(), renewal.nonce(), 30, past, NOW)
            .unwrap();
        if let RegistrationMode::Required { lease, .. } = &mut auth
            .write()
            .unwrap()
            .runtime
            .get_mut()
            .unwrap()
            .registration
        {
            *lease = Some(expired);
        }
        let effects = std::cell::Cell::new(0);
        let expired_epoch = auth.read().unwrap().runtime.lock().unwrap().host_epoch;
        assert_eq!(
            fresh.with_authorized_read(
                &project(),
                &peer,
                || NOW,
                || {
                    effects.set(effects.get() + 1);
                    Ok(())
                }
            ),
            Err(AuthorizationError::Registration(LeaseError::LeaseExpired))
        );
        assert_eq!(effects.get(), 0);
        assert_ne!(
            auth.read().unwrap().runtime.lock().unwrap().host_epoch,
            expired_epoch
        );
        assert!(fresh
            .dispatch(&project(), 0, || NOW, || effects.set(1))
            .is_err());
        assert_eq!(effects.get(), 0);
        assert!(auth
            .write()
            .unwrap()
            .register_now(&credential, Instant::now(), credential.expires_at())
            .is_err());
        let (mut foreign, _) = bound_authority();
        assert_eq!(
            foreign.register_now(&credential, Instant::now(), NOW),
            Err(AuthorizationError::WrongPeer)
        );
        foreign.enable();
        assert_eq!(
            foreign.challenge(&device.id, &project(), NOW).unwrap_err(),
            AuthorizationError::Disabled
        );
    }
}
