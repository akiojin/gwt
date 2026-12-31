//! Mobile connections signalled through the person's own GitHub (Issue #6476,
//! FR-014 to FR-026).
//!
//! While mobile access is enabled, one task looks at the mailboxes of the
//! paired phones, verifies each new offer, writes this PC's signed answer and
//! hands the direct connection to the session launcher. It also runs the one
//! pairing the person may have open. With no phone and no open pairing it
//! makes no call at all. Existing connections do not depend on this task's
//! calls: GitHub failing only delays new ones.
//!
//! The PC's identity, the mailboxes and the phones' tokens live in the same
//! private directory as the device ledger, under its lock.

use super::{
    github::{
        Allowance, Endpoints, GitHub, GitHubError, GitHubWaits, LinkRepository, MobileApp,
        PairingError, PairingStep, Slot,
    },
    handshake::{Handshake, HandshakeError, PairingDesk, Purpose, WaitingPhone},
    host_key::HostKey,
    mailbox::{
        encode_answer, encode_ended, peek_connection, verify_offer, MailboxError, SeenConnections,
        Sender,
    },
    sockets::{FixedUdp, HostSockets, DEFAULT_STUN},
};
use crate::{
    mobile_connection::{AuthorizationError, DeviceUpdateError, HostBinding, MobileAuthorization},
    mobile_coordinator::storage::{
        has_repository_marker, open_directory, read_private_credential, LockedDirectory, StoreError,
    },
    mobile_transport::MobileSessionLauncher,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use gwt_core::repo_hash::ProjectKey;
use ring::rand::{SecureRandom as _, SystemRandom};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io::Write as _,
    net::IpAddr,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, MutexGuard, RwLock,
    },
    time::{Duration, Instant},
};
use tokio::{
    sync::{mpsc, watch},
    task::JoinSet,
};
use uuid::Uuid;
use zeroize::Zeroizing;

const PORT_TAKEN: &str = "Another program on this computer uses this port.";
const LINK_FILE: &str = "link.json";
const KEY_FILE: &str = "host-key.p8";
/// The fixed port, while the person uses one. Apart from the link file, so
/// that a gwt without this setting can still read that one.
const PORT_FILE: &str = "udp-port.json";
/// When each phone was last connected. Only shown; nothing is decided by it.
const SEEN_FILE: &str = "last-connected.json";
/// Stands there while the person wants phone connections on. It lets nobody
/// in: only the phones on the saved list come back, each with its own key.
const ON_FILE: &str = "turned-on.json";
/// What gwt knows of the keys it has to withdraw. Holds no key.
const REFUSED_FILE: &str = "refused-keys.json";
/// So often in a row GitHub may refuse one key before gwt stops asking.
const KEY_REFUSALS: u32 = 6;
/// Seconds between two saves of the time of a phone that stays connected.
const KEEP_TIMES_EVERY: u64 = 10 * 60;
/// Below the numbers systems hand out by themselves, above the reserved ones.
const PORTS: std::ops::Range<u16> = 20_000..32_000;

/// Waits between looks: while a QR code is shown, in ordinary use, and after
/// a day without any phone.
const PAIRING_WAIT: Duration = Duration::from_secs(2);
const USUAL_WAIT: Duration = Duration::from_secs(5);
/// So long a phone that was put away is awaited as closely as a new one: it
/// comes back many times a day, and its person waits for it.
const COMES_BACK: u64 = 10 * 60;
const QUIET_WAIT: Duration = Duration::from_secs(15);
const QUIET_AFTER: Duration = Duration::from_secs(24 * 60 * 60);
/// With little allowance left, gwt's own work goes first.
const LOW_WAIT: Duration = Duration::from_secs(60);
const MAX_BACKOFF: Duration = Duration::from_secs(300);
/// How long it stands that phones of other computers still need the keys.
const OTHERS_CHECK: u64 = 60 * 60;
/// How long the repository counts as the person's own private one.
const REPOSITORY_CHECK: Duration = Duration::from_secs(60 * 60);
/// Connections being set up at once.
const MAX_HANDSHAKES: usize = 8;
const COMMANDS: usize = 8;
const CLOSING_TIME: Duration = Duration::from_secs(5);

#[derive(Debug, thiserror::Error)]
pub enum LinkError {
    #[error("mobile access is already enabled")]
    AlreadyEnabled,
    #[error("phone connections are still being turned off; try again in a few seconds")]
    Closing,
    #[error("mobile access is not enabled")]
    NotEnabled,
    #[error("no phone is waiting under this request")]
    NoWaitingPhone,
    #[error("GitHub asked gwt to wait; a QR code can be shown in {0} min")]
    GitHubWaits(u64),
    #[error("gwt is still removing the phones' keys at GitHub; try again when it is done")]
    RemovingKeys,
    #[error("the mobile settings of this PC are unreadable")]
    InvalidSettings,
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Authorization(#[from] AuthorizationError),
    #[error(transparent)]
    Device(#[from] DeviceUpdateError),
}

/// The kinds of address one side offered, to find out why no direct connection
/// came about. Never an address itself.
fn address_kinds(sdp: &str) -> &'static str {
    let (mut v4, mut v6) = (false, false);
    for line in sdp.lines() {
        let Some(candidate) = line.strip_prefix("a=candidate:") else {
            continue;
        };
        let fields: Vec<_> = candidate.split_ascii_whitespace().collect();
        let (Some(protocol), Some(address)) = (fields.get(2), fields.get(4)) else {
            continue;
        };
        if protocol.eq_ignore_ascii_case("udp") {
            // A name ending in `.local` hides an address and is neither.
            match address.parse() {
                Ok(IpAddr::V4(_)) => v4 = true,
                Ok(IpAddr::V6(_)) => v6 = true,
                Err(_) => {}
            }
        }
    }
    match (v4, v6) {
        (true, true) => "IPv4 and IPv6",
        (true, false) => "IPv4",
        (false, true) => "IPv6",
        (false, false) => "no address",
    }
}

/// Fixed choices of the PC, none of them a secret.
pub struct LinkSetup {
    pub app: MobileApp,
    pub endpoints: Endpoints,
    pub stun: Vec<String>,
    /// Waits between looks while a QR code is shown, and in ordinary use.
    pub waits: [Duration; 2],
    /// Reads the PC's existing GitHub token. Blocking.
    pub token: Arc<dyn Fn() -> Option<Zeroizing<String>> + Send + Sync>,
    /// Told of every call that spends the hourly allowance.
    pub meter: Arc<dyn Fn() + Send + Sync>,
    /// Shared by every link of this gwt.
    pub github_waits: GitHubWaits,
}

impl LinkSetup {
    pub fn new(
        app: MobileApp,
        token: Arc<dyn Fn() -> Option<Zeroizing<String>> + Send + Sync>,
        meter: Arc<dyn Fn() + Send + Sync>,
        github_waits: GitHubWaits,
    ) -> Self {
        Self {
            app,
            endpoints: Endpoints::default(),
            stun: DEFAULT_STUN
                .iter()
                .map(|server| (*server).to_owned())
                .collect(),
            waits: [PAIRING_WAIT, USUAL_WAIT],
            token,
            meter,
            github_waits,
        }
    }
}

/// A phone's token as stored. Never printed.
#[derive(Clone, Serialize, Deserialize)]
#[serde(transparent)]
struct Token(Zeroizing<String>);

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Phone {
    slot: Slot,
    token: Token,
    /// `None` until the PC approved the pairing that uses this mailbox.
    device_id: Option<String>,
}

/// A mailbox whose phone lost its access, and its key. The mailbox is closed at
/// once. The key goes when no phone of any computer is left, as GitHub takes
/// every key of the person back together with one.
/// A key that never got a mailbox has the issue 0, which GitHub never gives
/// out, and its own number as the comment. Earlier versions of gwt read this,
/// too, and find nothing to close.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Withdrawn {
    slot: Slot,
    token: Option<Token>,
}

impl Withdrawn {
    fn has_mailbox(&self) -> bool {
        self.slot.issue != 0
    }
}

/// Kept apart from [`Stored`], which earlier versions of gwt read, too.
#[derive(Clone, Default, Serialize, Deserialize)]
struct KeyNotes {
    /// Keys gwt stopped asking about, until the person looked at GitHub.
    unconfirmed: usize,
    keys: Vec<RefusedKey>,
    /// Keys that no phone took. The next QR code shows one of them.
    #[serde(default)]
    unused: Vec<Slot>,
    /// Unix time when phones of other computers were last seen to need them.
    #[serde(default)]
    others_at: Option<u64>,
    /// The person wants every key gone, whoever still uses one.
    #[serde(default)]
    remove_all: bool,
}

fn new_key_slot() -> Slot {
    let (number, _) = Uuid::new_v4().as_u64_pair();
    Slot {
        issue: 0,
        comment: number >> 11,
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct RefusedKey {
    slot: Slot,
    times: u32,
    /// Unix time before which gwt does not ask again.
    again: u64,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    schema_version: u32,
    binding: HostBinding,
    repository: Option<LinkRepository>,
    phones: Vec<Phone>,
    withdrawn: Vec<Withdrawn>,
}

impl Stored {
    fn has_key_to_withdraw(&self, held: &[Slot]) -> bool {
        self.withdrawn
            .iter()
            .any(|entry| entry.token.is_some() && !held.contains(&entry.slot))
    }
}

/// What the PC shows of the pairing it has open.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "stage", rename_all = "snake_case")]
pub enum Pairing {
    #[default]
    None,
    Preparing {},
    /// The person must first agree to the private repository.
    AskRepository {
        name: String,
    },
    /// The person approves this phone's access at GitHub.
    ApproveAtGithub {
        user_code: String,
        verification_uri: String,
        /// Needed once, before the first approval.
        install_url: String,
        expires_at: u64,
    },
    /// Show the QR code. `code` holds a key: never log or keep it.
    Scan {
        code: String,
        expires_at: u64,
    },
    Waiting(WaitingPhone),
    Paired {
        device_id: String,
    },
    Failed {
        reason: String,
    },
}

/// PC-only view; no part of it authorizes anything.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkStatus {
    /// `owner/name` of the connection repository, once there is one.
    pub repository: Option<String>,
    /// Why the last look at GitHub failed, in words.
    pub github_problem: Option<String>,
    /// Until when GitHub asked gwt to stay away. The person cannot shorten it.
    pub github_wait_until: Option<u64>,
    /// The person asked for another look, and it has not ended yet.
    pub looking_again: bool,
    /// Until when GitHub lets gwt prepare no QR code.
    pub pairing_wait_until: Option<u64>,
    /// Phones whose access ended, but not yet everything of it at GitHub.
    pub revocations_left: usize,
    /// Those among them whose key GitHub has not confirmed revoked yet.
    pub keys_left: usize,
    /// Keys that no phone uses here any more, but that stay at GitHub as long
    /// as another phone of the person's needs its own.
    pub keys_resting: usize,
    /// Keys GitHub refused to withdraw so often that gwt stopped asking.
    pub keys_unconfirmed: usize,
    /// Until when GitHub keeps gwt from going on with them.
    pub withdrawal_wait_until: Option<u64>,
    /// Why the last connection attempt failed, in words.
    pub last_failure: Option<String>,
    /// The one UDP port phones reach this PC at, if the person chose that.
    pub udp_port: Option<u16>,
    /// Why the last connection could not use that port.
    pub udp_port_problem: Option<String>,
}

#[derive(Default)]
struct Phones {
    phones: BTreeMap<String, Presence>,
    saved_at: u64,
}

/// What the PC shows of one allowed phone's connections.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Presence {
    /// Connections open now.
    pub connected: usize,
    /// Unix time since when the phone is connected, or when it last was.
    pub last: Option<u64>,
    /// How often it connected since gwt started.
    #[serde(skip)]
    joins: u64,
}

enum Command {
    Pair {
        project: ProjectKey,
        create_repository: bool,
    },
    CancelPairing,
}

pub struct Link {
    setup: LinkSetup,
    store: Arc<LockedDirectory>,
    key: HostKey,
    binding: HostBinding,
    stored: Mutex<Stored>,
    /// Held while `stored` goes to the disk, so that of two saves at once the
    /// older one never comes last.
    saving: Mutex<()>,
    key_notes: Mutex<KeyNotes>,
    /// The entry of a key whose pairing goes on. It is on the list only in
    /// case gwt ends before the key is a phone's.
    held: Mutex<Vec<Slot>>,
    /// Shared by every QR code that is being prepared. It may use a key that
    /// would be withdrawn otherwise.
    preparing: Arc<()>,
    /// Mailboxes closed since gwt started. GitHub's list may still show them
    /// for a moment, and they are nobody else's.
    closed: Mutex<HashSet<u64>>,
    authorization: Arc<RwLock<MobileAuthorization>>,
    desk: PairingDesk,
    pairing: Mutex<Pairing>,
    /// The mailbox behind the QR code shown last.
    pairing_slot: Mutex<Option<Slot>>,
    status: Mutex<LinkStatus>,
    presence: Mutex<Phones>,
    udp: Arc<FixedUdp>,
    commands: mpsc::Sender<Command>,
    inbox: Mutex<Option<mpsc::Receiver<Command>>>,
    wake: tokio::sync::Notify,
    look_again: tokio::sync::Notify,
    stop: watch::Sender<bool>,
}

pub(super) struct Opened {
    pub(super) link: Arc<Link>,
    pub(super) store: Arc<LockedDirectory>,
    pub(super) authorization: Arc<RwLock<MobileAuthorization>>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

/// Create the private directories `names` of one feature, one in the other.
/// An existing one is only checked, never repaired.
#[cfg(any(unix, windows))]
pub(crate) fn private_directory(
    home: &Path,
    names: &[&str],
) -> Result<std::path::PathBuf, StoreError> {
    #[cfg(unix)]
    fn create(path: &Path) -> std::io::Result<()> {
        use std::os::unix::fs::DirBuilderExt as _;
        std::fs::DirBuilder::new().mode(0o700).create(path)
    }
    #[cfg(windows)]
    use crate::windows_private::create_directory as create;

    let mut path = home.join(".gwt");
    std::fs::create_dir_all(&path)?;
    for name in names {
        path.push(name);
        match create(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
        open_directory(&path)?;
    }
    Ok(path.canonicalize()?)
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn private_directory(_: &Path, _: &[&str]) -> Result<std::path::PathBuf, StoreError> {
    Err(StoreError::UnsupportedPrivateStorage)
}

pub(crate) fn write_private(
    store: &LockedDirectory,
    name: &str,
    bytes: &[u8],
) -> Result<(), StoreError> {
    let directory = store.checked_path()?;
    // Created with mode 0600 on Unix and with the access list of the private
    // directory on Windows, before any data is written.
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist(directory.join(name))
        .map_err(|error| error.error)?;
    #[cfg(unix)]
    std::fs::File::open(directory)?.sync_all()?;
    Ok(())
}

pub(crate) fn read_optional(path: &Path) -> Result<Option<Zeroizing<Vec<u8>>>, StoreError> {
    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
        Ok(_) => read_private_credential(path).map(Some),
    }
}

/// Whether phone connections were ever turned on here.
pub(super) fn was_used(home: &Path) -> bool {
    host_directory(home).join(LINK_FILE).is_file()
}

/// Whether the person left phone connections on.
pub(super) fn was_left_on(directory: &Path) -> Result<bool, StoreError> {
    let path = directory.join(ON_FILE);
    Ok(read_optional(&path)?.is_some_and(|bytes| bytes.as_slice() == b"true"))
}

/// Phone connections stay off after a restart. Works on storage that takes
/// nothing new, and while another gwt holds it.
pub(super) fn forget_on(directory: &Path) -> std::io::Result<()> {
    let gone = |error: std::io::Error| match error.kind() {
        std::io::ErrorKind::NotFound => Ok(()),
        _ => Err(error),
    };
    std::fs::remove_file(directory.join(ON_FILE)).or_else(gone)?;
    // Also when it was gone already: the last try may have failed right here.
    #[cfg(unix)]
    std::fs::File::open(directory)
        .and_then(|directory| directory.sync_all())
        .or_else(gone)?;
    Ok(())
}

pub(super) fn host_directory(home: &Path) -> std::path::PathBuf {
    home.join(".gwt/mobile/host")
}

impl Link {
    /// Phone connections come back by themselves after a restart.
    pub(super) fn keep_on(&self) -> Result<(), StoreError> {
        write_private(&self.store, ON_FILE, b"true")
    }

    /// Say at once that the fixed port is taken, not only once a phone calls.
    /// gwt keeps the number: the person's router lets that one through.
    pub(super) fn look_at_port(&self) {
        let is_taken = self.udp.port().is_some_and(|port| {
            std::net::UdpSocket::bind((std::net::Ipv4Addr::UNSPECIFIED, port))
                .is_err_and(|error| error.kind() == std::io::ErrorKind::AddrInUse)
        });
        locked(&self.status).udp_port_problem = is_taken.then(|| PORT_TAKEN.to_owned());
    }

    /// Load or first create this PC's identity. Makes no network call.
    pub(super) fn open(home: &Path, setup: LinkSetup) -> Result<Opened, LinkError> {
        let directory = private_directory(home, &["mobile", "host"])?;
        if has_repository_marker(&directory)? {
            return Err(StoreError::UnsafeStorage.into());
        }
        let store = Arc::new(LockedDirectory::lock_directory(
            &directory,
            open_directory(&directory)?,
        )?);
        let key = match read_optional(&directory.join(KEY_FILE))? {
            Some(bytes) => HostKey::from_pkcs8(&bytes).map_err(|_| LinkError::InvalidSettings)?,
            None => {
                let (key, bytes) = HostKey::generate().map_err(|_| LinkError::InvalidSettings)?;
                write_private(&store, KEY_FILE, &bytes)?;
                key
            }
        };
        let mut stored = match read_optional(&directory.join(LINK_FILE))? {
            Some(bytes) => {
                let mut stored: Stored =
                    serde_json::from_slice(&bytes).map_err(|_| LinkError::InvalidSettings)?;
                if stored.schema_version != 1 {
                    return Err(LinkError::InvalidSettings);
                }
                // A pairing never approved before gwt stopped is withdrawn.
                let (kept, dropped) = stored
                    .phones
                    .into_iter()
                    .partition(|phone| phone.device_id.is_some());
                stored.phones = kept;
                stored.withdrawn.extend(withdraw(dropped));
                stored
            }
            None => Stored {
                schema_version: 1,
                binding: HostBinding::new(&Uuid::new_v4().to_string(), &setup.app.page_origin)
                    .map_err(|_| LinkError::InvalidSettings)?,
                repository: None,
                phones: Vec::new(),
                withdrawn: Vec::new(),
            },
        };
        let port = match read_optional(&directory.join(PORT_FILE))? {
            Some(bytes) => {
                serde_json::from_slice(&bytes).map_err(|_| LinkError::InvalidSettings)?
            }
            None => None,
        };
        // Only shown, so a file that cannot be read keeps nobody from turning
        // phone connections on.
        let seen: BTreeMap<String, u64> = read_optional(&directory.join(SEEN_FILE))
            .ok()
            .flatten()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let mut key_notes: KeyNotes = read_optional(&directory.join(REFUSED_FILE))
            .ok()
            .flatten()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        // gwt may have stopped between the last key and this note.
        key_notes.remove_all &= stored.withdrawn.iter().any(|entry| entry.token.is_some());
        let binding = stored.binding.clone();
        if binding.coordinator_origin() != setup.app.page_origin.trim_end_matches('/') {
            return Err(LinkError::InvalidSettings);
        }
        let authorization =
            MobileAuthorization::load_bound(&directory.join("devices.json"), &binding)
                .map_err(StoreError::Io)?;
        // An access that ended while this file could not be written.
        let ended: Vec<_> = authorization
            .devices()
            .into_iter()
            .filter(|device| device.is_revoked())
            .map(|device| device.id().to_owned())
            .collect();
        let (dropped, kept) = stored.phones.into_iter().partition(|phone| {
            phone
                .device_id
                .as_ref()
                .is_some_and(|device| ended.contains(device))
        });
        stored.phones = kept;
        stored.withdrawn.extend(withdraw(dropped));
        let authorization = Arc::new(RwLock::new(authorization));
        let (commands, inbox) = mpsc::channel(COMMANDS);
        let link = Arc::new(Self {
            setup,
            store: store.clone(),
            key,
            binding,
            stored: Mutex::new(stored),
            saving: Mutex::new(()),
            key_notes: Mutex::new(key_notes),
            held: Mutex::default(),
            preparing: Arc::default(),
            closed: Mutex::default(),
            authorization: authorization.clone(),
            desk: PairingDesk::default(),
            pairing: Mutex::default(),
            pairing_slot: Mutex::default(),
            status: Mutex::default(),
            presence: Mutex::new(Phones {
                saved_at: 0,
                phones: seen
                    .into_iter()
                    .map(|(device, last)| {
                        let last = Some(last);
                        (
                            device,
                            Presence {
                                last,
                                ..Presence::default()
                            },
                        )
                    })
                    .collect(),
            }),
            udp: Arc::new(FixedUdp::new(port)),
            commands,
            inbox: Mutex::new(Some(inbox)),
            wake: tokio::sync::Notify::new(),
            look_again: tokio::sync::Notify::new(),
            stop: watch::channel(false).0,
        });
        link.save()?;
        // gwt may have stopped between ending an access and taking its time away.
        link.note_presence(0, |_| {});
        Ok(Opened {
            link,
            store,
            authorization,
        })
    }

    pub(super) fn start(self: &Arc<Self>, launcher: &MobileSessionLauncher) {
        let Some(inbox) = locked(&self.inbox).take() else {
            return;
        };
        let (link, launcher) = (self.clone(), launcher.clone());
        let mut stop = self.stop.subscribe();
        launcher.runtime().clone().spawn(async move {
            tokio::select! {
                biased;
                _ = stop.wait_for(|stopped| *stopped) => {}
                () = launcher.stopped() => {}
                () = Runner::new(link.clone(), launcher.clone()).run(inbox) => {}
            }
            link.all_left((launcher.clock())());
            link.desk.clear();
            // An open QR code must not outlive the feature.
            link.withdraw_unapproved();
            // What GitHub does not confirm now is tried again when the feature
            // is next enabled.
            if link.has_withdrawals() {
                let _ = tokio::time::timeout(CLOSING_TIME, link.finish_withdrawals()).await;
            }
        });
    }

    pub(super) fn stop(&self) {
        self.stop.send_replace(true);
        self.desk.clear();
        *locked(&self.pairing) = Pairing::None;
    }

    pub fn desk(&self) -> &PairingDesk {
        &self.desk
    }

    /// Open a pairing for one phone and one Project. `create_repository`
    /// records that the person agreed to the private repository.
    /// While GitHub asked gwt to wait, nothing changes: a code shown now
    /// stays.
    pub fn pair(
        &self,
        project: ProjectKey,
        create_repository: bool,
        now: u64,
    ) -> Result<(), LinkError> {
        if self.still_removes_all() {
            return Err(LinkError::RemovingKeys);
        }
        if let Some(until) = self.pairing_waits() {
            let left = until.saturating_sub(now).div_ceil(60).max(1);
            return Err(LinkError::GitHubWaits(left));
        }
        *locked(&self.pairing) = Pairing::Preparing {};
        self.commands
            .try_send(Command::Pair {
                project,
                create_repository,
            })
            .map_err(|_| LinkError::NotEnabled)
    }

    /// The person left the QR code: it lets nobody in from now on.
    pub fn cancel_pairing(&self) {
        *locked(&self.pairing) = Pairing::None;
        self.desk.clear();
        let _ = self.commands.try_send(Command::CancelPairing);
    }

    pub fn pairing(&self) -> Pairing {
        if let Some(phone) = self.desk.waiting() {
            return Pairing::Waiting(phone);
        }
        locked(&self.pairing).clone()
    }

    pub fn status(&self) -> LinkStatus {
        let mut status = locked(&self.status).clone();
        let notes = locked(&self.key_notes).clone();
        status.keys_unconfirmed = notes.unconfirmed;
        let withdrawn = self.withdrawn();
        let keys = withdrawn
            .iter()
            .filter(|entry| entry.token.is_some())
            .count();
        let rest = !notes.remove_all && (self.has_phones() || notes.others_at.is_some());
        if rest {
            status.keys_resting = keys;
            status.revocations_left = withdrawn.iter().filter(|entry| entry.has_mailbox()).count();
        } else {
            status.keys_left = keys;
            status.revocations_left = withdrawn.len();
        }
        let stored = locked(&self.stored);
        status.repository = stored
            .repository
            .as_ref()
            .map(|repository| repository.full_name.clone());
        drop(stored);
        status.udp_port = self.udp.port();
        status.pairing_wait_until = self.pairing_waits();
        let waits = &self.setup.github_waits;
        let person = waits.until(Allowance::Person).filter(|_| !notes.remove_all);
        let withdrawal = waits.until(Allowance::Withdrawal);
        status.withdrawal_wait_until = match (status.revocations_left, status.keys_left) {
            (0, _) => None,
            (_, 0) => person,
            _ => person.max(withdrawal),
        };
        status
    }

    /// Until when GitHub keeps gwt from preparing a QR code.
    fn pairing_waits(&self) -> Option<u64> {
        let waits = &self.setup.github_waits;
        waits
            .until(Allowance::Person)
            .max(waits.until(Allowance::Approval))
    }

    /// Look at GitHub now instead of after the wait that gwt chose itself. The
    /// time that GitHub asked for stands (FR-023).
    pub fn look_again(&self, now: u64) {
        if self.github_waits(now) {
            return;
        }
        let mut status = locked(&self.status);
        if status.github_problem.is_none() || status.looking_again {
            return;
        }
        status.looking_again = true;
        drop(status);
        self.look_again.notify_one();
    }

    fn github_waits(&self, now: u64) -> bool {
        locked(&self.status)
            .github_wait_until
            .is_some_and(|until| now < until)
    }

    /// How the allowed phones are connected.
    pub fn presence(&self) -> BTreeMap<String, Presence> {
        locked(&self.presence).phones.clone()
    }

    fn joins(&self, device_id: &str) -> u64 {
        locked(&self.presence)
            .phones
            .get(device_id)
            .map_or(0, |phone| phone.joins)
    }

    fn joined(&self, device_id: &str, now: u64) {
        self.note_presence(now, |presence| {
            let phone = presence.entry(device_id.to_owned()).or_default();
            if phone.connected == 0 {
                phone.last = Some(now);
            }
            phone.connected += 1;
            phone.joins += 1;
        });
    }

    fn left(&self, device_id: &str, now: u64) {
        self.note_presence(now, |presence| {
            let Some(phone) = presence.get_mut(device_id) else {
                return;
            };
            // Already counted by `all_left`.
            if phone.connected > 0 {
                phone.connected -= 1;
                if phone.connected == 0 {
                    phone.last = Some(now);
                }
            }
        });
    }

    /// Whether a phone left a moment ago.
    fn awaits_one_back(&self) -> bool {
        let now = self.setup.github_waits.now();
        locked(&self.presence).phones.values().any(|phone| {
            phone.connected == 0
                && (phone.last)
                    .and_then(|last| now.checked_sub(last))
                    .is_some_and(|away| away < COMES_BACK)
        })
    }

    /// Phone connections are turned off, which cuts every phone off.
    fn all_left(&self, now: u64) {
        self.note_presence(now, |presence| {
            for phone in presence.values_mut().filter(|phone| phone.connected > 0) {
                *phone = Presence {
                    connected: 0,
                    last: Some(now),
                    ..*phone
                };
            }
        });
    }

    /// gwt may end without a word: a phone that is connected now was here at
    /// this time at least.
    fn keep_times(&self, now: u64) {
        let mut presence = locked(&self.presence);
        let due = now >= presence.saved_at + KEEP_TIMES_EVERY;
        if due && presence.phones.values().any(|phone| phone.connected > 0) {
            self.save_times(&mut presence, now);
        }
    }

    fn note_presence(&self, now: u64, change: impl FnOnce(&mut BTreeMap<String, Presence>)) {
        let mut presence = locked(&self.presence);
        let before = presence.phones.clone();
        change(&mut presence.phones);
        // A phone whose access ended leaves no trace here.
        let allowed: HashSet<String> = locked(&self.stored)
            .phones
            .iter()
            .filter_map(|phone| phone.device_id.clone())
            .collect();
        presence.phones.retain(|device, _| allowed.contains(device));
        if presence.phones != before {
            self.save_times(&mut presence, now);
        }
    }

    /// Under the lock, so that an older time is never written last.
    fn save_times(&self, presence: &mut Phones, now: u64) {
        presence.saved_at = now;
        let seen: BTreeMap<&String, u64> = presence
            .phones
            .iter()
            .filter_map(|(device, phone)| {
                let last = if phone.connected > 0 {
                    now
                } else {
                    phone.last?
                };
                Some((device, last))
            })
            .collect();
        let saved = serde_json::to_vec(&seen)
            .map_err(|_| LinkError::InvalidSettings)
            .and_then(|bytes| Ok(write_private(&self.store, SEEN_FILE, &bytes)?));
        if let Err(error) = saved {
            tracing::warn!(%error, "could not save when a phone was connected last");
        }
    }

    /// Reach this PC at one UDP port from the next connection on, or no longer.
    /// The number is this PC's own choice, so that nobody can look for gwt by
    /// a known one. gwt never changes the router.
    pub fn use_fixed_port(&self, on: bool) -> Result<(), LinkError> {
        if on == self.udp.port().is_some() {
            return Ok(());
        }
        let port = on
            .then(|| {
                let mut bytes = [0u8; 2];
                SystemRandom::new()
                    .fill(&mut bytes)
                    .map(|()| PORTS.start + u16::from_be_bytes(bytes) % (PORTS.end - PORTS.start))
                    .map_err(|_| LinkError::InvalidSettings)
            })
            .transpose()?;
        let bytes = serde_json::to_vec(&port).map_err(|_| LinkError::InvalidSettings)?;
        write_private(&self.store, PORT_FILE, &bytes)?;
        self.udp.set_port(port);
        locked(&self.status).udp_port_problem = None;
        Ok(())
    }

    fn save(&self) -> Result<(), LinkError> {
        let _saving = locked(&self.saving);
        let bytes = Zeroizing::new(
            serde_json::to_vec(&*locked(&self.stored)).map_err(|_| LinkError::InvalidSettings)?,
        );
        Ok(write_private(&self.store, LINK_FILE, &bytes)?)
    }

    /// The approved device now owns the mailbox its pairing used.
    pub(super) fn adopt_device(&self, device_id: &str) -> Result<(), LinkError> {
        let slot = *locked(&self.pairing_slot);
        {
            let mut stored = locked(&self.stored);
            let phone = stored
                .phones
                .iter_mut()
                .find(|phone| phone.device_id.is_none() && Some(phone.slot) == slot)
                .ok_or(LinkError::NoWaitingPhone)?;
            phone.device_id = Some(device_id.to_owned());
        }
        self.save()
    }

    /// The device is already revoked on the ledger; take its GitHub access
    /// back too (FR-024).
    pub(super) fn release_device(&self, device_id: &str) {
        self.withdraw_where(|phone| phone.device_id.as_deref() == Some(device_id));
    }

    /// A phone whose time is over cannot connect any more; its key at GitHub
    /// goes too.
    fn release_expired(&self, now: u64) {
        let expired: HashSet<String> = match self.authorization.read() {
            Ok(authority) => authority
                .devices()
                .into_iter()
                .filter(|device| device.expires_at() <= now)
                .map(|device| device.id().to_owned())
                .collect(),
            Err(_) => return,
        };
        self.withdraw_where(|phone| {
            phone
                .device_id
                .as_ref()
                .is_some_and(|id| expired.contains(id))
        });
    }

    /// Withdraw one mailbox unless a device owns it by now. The key of a QR
    /// code that no phone answered to serves the next one.
    fn withdraw_slot(&self, slot: Slot, unused: bool) {
        if unused {
            self.note_keys(|notes| notes.unused.push(slot));
        }
        self.withdraw_where(|phone| phone.slot == slot && phone.device_id.is_none());
    }

    fn withdraw_unapproved(&self) {
        self.withdraw_where(|phone| phone.device_id.is_none());
    }

    fn withdraw_where(&self, gone: impl Fn(&Phone) -> bool) {
        {
            let mut stored = locked(&self.stored);
            let (dropped, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut stored.phones)
                .into_iter()
                .partition(|phone| gone(phone));
            stored.phones = kept;
            if dropped.is_empty() {
                return;
            }
            stored.withdrawn.extend(withdraw(dropped));
        }
        if let Err(error) = self.save() {
            tracing::warn!(%error, "could not save the withdrawn mobile mailbox");
        }
        self.look_for_others_again();
        // The time a phone was here last goes with its access.
        let saved_at = locked(&self.presence).saved_at;
        self.note_presence(saved_at, |_| {});
        self.wake.notify_one();
    }

    /// Put a new key on the list at once, so that it is withdrawn also when
    /// gwt ends before a phone has it. Until then the entry is only held.
    fn hold_key(&self, key: Zeroizing<String>) -> (Slot, Result<(), LinkError>) {
        let slot = new_key_slot();
        locked(&self.held).push(slot);
        locked(&self.stored).withdrawn.push(Withdrawn {
            slot,
            token: Some(Token(key)),
        });
        (slot, self.save())
    }

    /// The held key is a phone's now, waiting for its approval on this PC.
    fn hand_over(&self, held: Slot, slot: Slot) -> Result<(), LinkError> {
        {
            let mut stored = locked(&self.stored);
            let at = stored.withdrawn.iter().position(|one| one.slot == held);
            let token = at.and_then(|at| stored.withdrawn.remove(at).token);
            stored.phones.push(Phone {
                slot,
                token: token.ok_or(LinkError::NoWaitingPhone)?,
                device_id: None,
            });
        }
        locked(&self.held).retain(|one| *one != held);
        self.save()
    }

    /// No phone gets the held key: it is withdrawn like one that ended.
    fn let_go(&self, held: Slot) {
        locked(&self.held).retain(|one| *one != held);
        self.look_for_others_again();
    }

    /// Hold a key that was shown to no phone, instead of asking for one more.
    /// Its mailbox may still have to be closed.
    fn hold_unused_key(&self) -> Option<(Slot, Zeroizing<String>)> {
        let mut held = locked(&self.held);
        let mut stored = locked(&self.stored);
        let unused = locked(&self.key_notes).unused.clone();
        let entry = stored
            .withdrawn
            .iter_mut()
            .find(|entry| entry.token.is_some() && unused.contains(&entry.slot))?;
        let was = entry.slot;
        let token = entry.token.clone()?;
        let slot = if entry.has_mailbox() {
            entry.token = None;
            let slot = new_key_slot();
            stored.withdrawn.push(Withdrawn {
                slot,
                token: Some(token.clone()),
            });
            slot
        } else {
            was
        };
        held.push(slot);
        drop((held, stored));
        self.note_keys(|notes| notes.unused.retain(|one| *one != was));
        Some((slot, token.0))
    }

    /// A key for the next phone that was paid for with an earlier approval, if
    /// there is one and GitHub still takes it.
    async fn reuse_key(
        &self,
        github: &GitHub,
        repository: &LinkRepository,
    ) -> Option<(Slot, Zeroizing<String>)> {
        while let Some((held, token)) = self.hold_unused_key() {
            if self.save().is_err() {
                locked(&self.held).retain(|one| *one != held);
                return None;
            }
            match github.check_reach(&token, repository).await {
                Ok(()) => return Some((held, token)),
                answer => {
                    // GitHub does not know it any more: nothing to withdraw.
                    if answer == Err(GitHubError::Unauthorized) {
                        self.key_is_gone(held);
                    }
                    locked(&self.held).retain(|one| *one != held);
                }
            }
        }
        None
    }

    /// Whether a phone of this computer has a key, or is about to get one.
    fn has_phones(&self) -> bool {
        Arc::strong_count(&self.preparing) > 1
            || !locked(&self.held).is_empty()
            || !locked(&self.stored).phones.is_empty()
    }

    /// The last phone may have gone, or an old finding does not count any more.
    fn look_for_others_again(&self) {
        self.note_keys(|notes| notes.others_at = None);
    }

    /// Seconds until gwt looks again whether other computers still have phones,
    /// while keys wait for that.
    fn rest_left(&self) -> Option<u64> {
        let left = {
            let notes = locked(&self.key_notes);
            let at = notes.others_at.filter(|_| !notes.remove_all)?;
            // A longer wait is not believed: the clock was set back.
            (at + OTHERS_CHECK)
                .checked_sub(self.setup.github_waits.now())
                .filter(|left| *left <= OTHERS_CHECK)?
        };
        let keys = self.withdrawn().iter().any(|entry| entry.token.is_some());
        (keys && left > 0).then_some(left)
    }

    /// Whether anything can be done now about access that ended.
    fn has_withdrawals(&self) -> bool {
        let withdrawn = self.withdrawn();
        let keys = withdrawn.iter().any(|entry| entry.token.is_some());
        withdrawn.iter().any(Withdrawn::has_mailbox)
            || keys && (self.removes_all() || !self.has_phones() && self.rest_left().is_none())
    }

    fn removes_all(&self) -> bool {
        locked(&self.key_notes).remove_all
    }

    /// Like `removes_all`, but takes note when the last key is gone.
    fn still_removes_all(&self) -> bool {
        if !self.removes_all() {
            return false;
        }
        // Kept locked, so that no key the person wants gone comes in between.
        let held = locked(&self.held);
        let stored = locked(&self.stored);
        let left = stored.has_key_to_withdraw(&held);
        if !left {
            self.note_keys(|notes| notes.remove_all = false);
        }
        left
    }

    /// Whether another computer's phone has an open mailbox. Such a phone could
    /// not come back without its key.
    async fn others_have_phones(&self, github: &GitHub) -> Result<bool, GitHubError> {
        let Some(repository) = locked(&self.stored).repository.clone() else {
            return Ok(false);
        };
        let open = match github.open_mailboxes(&repository).await {
            Ok(open) => open,
            Err(GitHubError::NotFound) => {
                // The repository is there, but not what gwt asked for.
                if self.sees_repository(github, &repository).await? {
                    return Err(GitHubError::NotFound);
                }
                Vec::new()
            }
            Err(error) => return Err(error),
        };
        let mut own: HashSet<u64> = locked(&self.stored)
            .withdrawn
            .iter()
            .map(|entry| entry.slot.issue)
            .collect();
        own.extend(locked(&self.closed).iter());
        Ok(open.iter().any(|issue| !own.contains(issue)))
    }

    /// What "not found" means: true if only a part of the repository is gone,
    /// false if all of it is. GitHub answers so also when this computer's
    /// sign-in is another account's. Then other computers still use the
    /// repository, and nothing may be taken for gone.
    async fn sees_repository(
        &self,
        github: &GitHub,
        repository: &LinkRepository,
    ) -> Result<bool, GitHubError> {
        let found = github.find_repository().await?;
        if found.is_some_and(|found| self.is_same_repository(&found, repository)) {
            return Ok(true);
        }
        self.refuse_other_account(github, repository).await?;
        Ok(false)
    }

    /// Whether GitHub's answer is the repository that this computer knows. It
    /// keeps the new address if the person's name at GitHub changed.
    fn is_same_repository(&self, found: &LinkRepository, known: &LinkRepository) -> bool {
        if found.id != known.id {
            return false;
        }
        if found.full_name != known.full_name {
            locked(&self.stored).repository = Some(found.clone());
            if let Err(error) = self.save() {
                // Asked again after the next start.
                tracing::warn!(%error, "could not save the repository's new address");
            }
        }
        true
    }

    /// Refuse if a phone's key still reaches the repository that this
    /// computer's sign-in does not see.
    async fn refuse_other_account(
        &self,
        github: &GitHub,
        repository: &LinkRepository,
    ) -> Result<(), GitHubError> {
        let keys: Vec<Token> = {
            let stored = locked(&self.stored);
            let phones = stored.phones.iter().map(|phone| phone.token.clone());
            let ended = stored.withdrawn.iter().filter_map(|one| one.token.clone());
            phones.chain(ended).collect()
        };
        for key in keys {
            match github.check_reach(&key.0, repository).await {
                Ok(()) => return Err(GitHubError::OtherAccount),
                // Not a key of the repository, or of nothing any more.
                Err(
                    GitHubError::Unauthorized | GitHubError::NotFound | GitHubError::TokenTooBroad,
                ) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// Take back the keys that ended, once no phone of any computer is left.
    async fn withdraw_keys(&self, github: &GitHub) -> Result<(), GitHubError> {
        let keys = self.withdrawn().iter().any(|entry| entry.token.is_some());
        if self.removes_all() || !keys || self.has_phones() || self.rest_left().is_some() {
            return Ok(());
        }
        if self.others_have_phones(github).await? {
            let now = self.setup.github_waits.now();
            self.note_keys(|notes| notes.others_at = Some(now));
            return Ok(());
        }
        self.revoke_keys().await
    }

    /// The person lost a phone: every key goes, also those that phones of other
    /// computers still use. The access here has ended before this.
    pub(super) fn remove_all_keys(&self) -> Result<(), LinkError> {
        self.withdraw_unapproved();
        // Kept locked, so that the last key does not go in between.
        let held = locked(&self.held);
        let stored = locked(&self.stored);
        let mut notes = locked(&self.key_notes);
        let mut next = notes.clone();
        next.remove_all = stored.has_key_to_withdraw(&held);
        next.unused.clear();
        self.save_notes(&next)?;
        *notes = next;
        drop((notes, stored, held));
        self.wake.notify_one();
        Ok(())
    }

    async fn sign_in(&self) -> Option<GitHub> {
        let read = self.setup.token.clone();
        let token = tokio::task::spawn_blocking(move || read())
            .await
            .ok()
            .flatten()?;
        GitHub::new(
            self.setup.endpoints.clone(),
            token,
            self.setup.meter.clone(),
            self.setup.github_waits.clone(),
        )
        .ok()
    }

    /// Take back every key on the list. Needs no sign-in. GitHub may end them
    /// all with the first one, but does not say so: every key is tried, whatever
    /// becomes of another, and the first problem is returned.
    async fn revoke_keys(&self) -> Result<(), GitHubError> {
        let withdrawn = self.withdrawn();
        let github = GitHub::signed_out(
            self.setup.endpoints.clone(),
            self.setup.meter.clone(),
            self.setup.github_waits.clone(),
        )?;
        let mut problem = Ok(());
        for one in withdrawn {
            let Some(token) = one.token else { continue };
            // A phone is being added since.
            if !self.removes_all() && self.has_phones() {
                break;
            }
            match self.refusals(one.slot) {
                Some(key) if key.times >= KEY_REFUSALS => {
                    self.give_up(one.slot);
                    continue;
                }
                Some(key) if self.waits(&key) => continue,
                _ => {}
            }
            match github.revoke_token(&token.0).await {
                Ok(()) => {
                    self.key_is_gone(one.slot);
                    self.forget_refusals(one.slot);
                }
                Err(error) if error.ends_the_round() => return Err(error),
                // GitHub does not say what it answers for a key that no longer
                // works, so asking has to end some time.
                Err(GitHubError::NotFound | GitHubError::Refused(422, _))
                    if self.stops_asking(one.slot) => {}
                Err(error) => problem = problem.and(Err(error)),
            }
        }
        self.still_removes_all();
        problem
    }

    /// Close the mailboxes of access that ended. Each is forgotten only when
    /// GitHub confirmed it; one that fails holds up no other.
    async fn close_withdrawn(&self, github: &GitHub) -> Result<(), GitHubError> {
        let repository = locked(&self.stored).repository.clone();
        let withdrawn = self.withdrawn();
        let mut problem = Ok(());
        for one in withdrawn.iter().filter(|one| one.has_mailbox()) {
            if let Some(repository) = &repository {
                let ended = encode_ended(&self.key, &self.binding, one.slot.issue)
                    .map_err(|_| GitHubError::Invalid)?;
                match github.close_slot(repository, one.slot, &ended).await {
                    Ok(()) => {}
                    Err(gone @ (GitHubError::NotFound | GitHubError::Moved)) => {
                        let there = self.sees_repository(github, repository).await?;
                        // Asked at the old address: the mailbox may still be
                        // open at the new one.
                        if locked(&self.stored).repository.as_ref() != Some(repository)
                            || (gone == GitHubError::Moved && !there)
                        {
                            return Err(GitHubError::Moved);
                        }
                    }
                    Err(error) if error.ends_the_round() => return Err(error),
                    Err(error) => {
                        problem = problem.and(Err(error));
                        continue;
                    }
                }
            }
            locked(&self.closed).insert(one.slot.issue);
            self.mailbox_is_closed(one.slot);
        }
        problem
    }

    /// Only its key is left on the list, under a number of its own.
    fn mailbox_is_closed(&self, slot: Slot) {
        let key = new_key_slot();
        self.note_keys(|notes| {
            for one in notes
                .unused
                .iter_mut()
                .chain(notes.keys.iter_mut().map(|key| &mut key.slot))
            {
                if *one == slot {
                    *one = key;
                }
            }
        });
        self.settle(slot, |entry| {
            entry.slot = key;
            entry.token.is_some()
        });
    }

    /// Both steps once, for a caller that cannot come back to them. What stays
    /// is tried again while the feature is on.
    async fn finish_withdrawals(&self) {
        if self.removes_all() {
            let _ = self.revoke_keys().await;
        }
        if let Some(github) = self.sign_in().await {
            let _ = self.close_withdrawn(&github).await;
            let _ = self.withdraw_keys(&github).await;
        }
    }

    /// The phones on the PC's ledger, whether or not they may connect now.
    pub(super) fn device_summaries(&self) -> Result<Vec<super::DeviceSummary>, LinkError> {
        let authority = self
            .authorization
            .read()
            .map_err(|_| AuthorizationError::Unavailable)?;
        Ok(super::summaries(&authority))
    }

    /// End a phone's access while phone connections are off.
    pub(super) fn revoke_while_off(&self, device_id: &str) -> Result<(), LinkError> {
        let path = self.store.checked_path()?.join("devices.json");
        let mut authority = self
            .authorization
            .write()
            .map_err(|_| AuthorizationError::Unavailable)?;
        authority.revoke(device_id)?;
        authority.save(&path).map_err(DeviceUpdateError::Storage)?;
        drop(authority);
        super::keep_back_words_of(device_id);
        self.release_device(device_id);
        Ok(())
    }

    /// Try once to finish what is left, while phone connections are off.
    pub(super) fn tidy_while_off(self: &Arc<Self>, launcher: &MobileSessionLauncher) {
        if !self.has_withdrawals() {
            return;
        }
        let link = self.clone();
        launcher.runtime().spawn(async move {
            let _ = tokio::time::timeout(CLOSING_TIME, link.finish_withdrawals()).await;
        });
    }

    pub(super) fn note_failure(&self, reason: String) {
        locked(&self.status).last_failure = Some(reason);
    }

    /// What is to be withdrawn, without the key of a pairing that goes on.
    fn withdrawn(&self) -> Vec<Withdrawn> {
        // Kept locked, so that no key is held in between and missed.
        let held = locked(&self.held);
        let mut withdrawn = locked(&self.stored).withdrawn.clone();
        withdrawn.retain(|entry| !held.contains(&entry.slot));
        withdrawn
    }

    fn key_is_gone(&self, slot: Slot) -> bool {
        self.note_keys(|notes| notes.unused.retain(|one| *one != slot));
        self.settle(slot, |entry| {
            entry.token = None;
            entry.has_mailbox()
        })
    }

    fn refusals(&self, slot: Slot) -> Option<RefusedKey> {
        let notes = locked(&self.key_notes);
        notes.keys.iter().find(|key| key.slot == slot).cloned()
    }

    fn waits(&self, key: &RefusedKey) -> bool {
        let left = key.again.saturating_sub(self.setup.github_waits.now());
        // A longer wait is not believed: the clock was set back.
        (1..=MAX_BACKOFF.as_secs()).contains(&left)
    }

    /// The person was told. The count stays until the key is off the list on
    /// disk, too, so that no restart begins again.
    fn give_up(&self, slot: Slot) {
        if self.key_is_gone(slot) {
            self.forget_refusals(slot);
        }
    }

    /// Count one refusal. True once gwt gave up: the key left the list, and
    /// the person is told instead.
    fn stops_asking(&self, slot: Slot) -> bool {
        let mut notes = locked(&self.key_notes);
        let mut next = notes.clone();
        let times = 1 + next
            .keys
            .iter()
            .find(|key| key.slot == slot)
            .map_or(0, |key| key.times);
        next.keys.retain(|key| key.slot != slot);
        let stop = times >= KEY_REFUSALS;
        next.unconfirmed += usize::from(stop);
        let wait = backoff(self.setup.waits[1], times);
        next.keys.push(RefusedKey {
            slot,
            times,
            again: self.setup.github_waits.now() + wait.as_secs(),
        });
        // What cannot be told after a restart is asked about further on.
        if self.save_notes(&next).is_err() && stop {
            return false;
        }
        *notes = next;
        drop(notes);
        if stop {
            tracing::warn!("GitHub kept refusing to withdraw a phone's key");
            self.give_up(slot);
        }
        stop
    }

    fn forget_refusals(&self, slot: Slot) {
        self.note_keys(|notes| notes.keys.retain(|key| key.slot != slot));
    }

    /// Change what gwt knows of the keys. What cannot be saved costs only
    /// calls, or one more key, after a restart.
    fn note_keys(&self, change: impl FnOnce(&mut KeyNotes)) {
        let mut notes = locked(&self.key_notes);
        let before = serde_json::to_vec(&*notes).ok();
        change(&mut notes);
        if serde_json::to_vec(&*notes).ok() != before {
            let _ = self.save_notes(&notes);
        }
    }

    /// The person looked at GitHub for the keys gwt stopped asking about.
    pub fn keys_checked(&self) -> Result<(), LinkError> {
        let mut notes = locked(&self.key_notes);
        let mut next = notes.clone();
        next.unconfirmed = 0;
        self.save_notes(&next)?;
        *notes = next;
        Ok(())
    }

    fn save_notes(&self, notes: &KeyNotes) -> Result<(), LinkError> {
        let saved = serde_json::to_vec(notes)
            .map_err(|_| LinkError::InvalidSettings)
            .and_then(|bytes| Ok(write_private(&self.store, REFUSED_FILE, &bytes)?));
        if let Err(error) = &saved {
            tracing::warn!(%error, "could not save what became of the phones' keys");
        }
        saved
    }

    /// True once it is saved.
    fn settle(&self, slot: Slot, keep: impl Fn(&mut Withdrawn) -> bool) -> bool {
        locked(&self.stored)
            .withdrawn
            .retain_mut(|entry| entry.slot != slot || keep(entry));
        let saved = self.save();
        if let Err(error) = &saved {
            tracing::warn!(%error, "could not save the settled mobile mailbox");
        }
        saved.is_ok()
    }
}

fn backoff(usual: Duration, failures: u32) -> Duration {
    (usual * 2u32.saturating_pow(failures.min(8))).min(MAX_BACKOFF)
}

fn withdraw(phones: Vec<Phone>) -> impl Iterator<Item = Withdrawn> {
    phones.into_iter().map(|phone| Withdrawn {
        slot: phone.slot,
        token: Some(phone.token),
    })
}

/// The pairing whose QR code is shown.
struct OpenPairing {
    slot: Slot,
    secret: Zeroizing<[u8; 32]>,
    invite_id: [u8; 32],
    project: ProjectKey,
    expires_at: u64,
    /// The QR code admits one phone; further offers are ignored.
    used: bool,
}

struct Runner {
    link: Arc<Link>,
    launcher: MobileSessionLauncher,
    now: fn() -> u64,
    github: Option<GitHub>,
    open: Option<OpenPairing>,
    /// Set to stop the preparation still running, if any.
    cancel: Arc<AtomicBool>,
    prepared: mpsc::UnboundedReceiver<Preparation>,
    prepared_by: mpsc::UnboundedSender<Preparation>,
    handshakes: JoinSet<Option<Slot>>,
    /// The connection last found in each mailbox, handled or refused.
    handled: HashMap<u64, Uuid>,
    /// Mailboxes read while the PC could not take their offer yet. GitHub does
    /// not send an unchanged mailbox again, so they are kept for the next look.
    waiting: Vec<(u64, String)>,
    seen: SeenConnections,
    last_use: Instant,
    failures: u32,
    /// Withdrawals GitHub refused, and when to try them again.
    refused: Option<(u32, Instant, GitHubError)>,
    /// When the repository was last seen to be the person's own private one.
    checked: Option<Instant>,
    /// GitHub has the repository at another address than the stored one.
    moved: bool,
    /// Seconds that GitHub asked for with its last answer.
    asked_to_wait: Option<u64>,
}

impl Drop for Runner {
    fn drop(&mut self) {
        // Nobody would show what is still being prepared.
        self.cancel.store(true, Ordering::Release);
    }
}

enum Prepared {
    NeedsRepository,
    Ready {
        repository: LinkRepository,
        slot: Slot,
        token: Zeroizing<String>,
        project: ProjectKey,
    },
}

struct PairingFailure(String);

/// What became of the offer in one mailbox.
#[derive(PartialEq, Eq)]
enum Offer {
    /// Answered, refused or nothing to answer.
    Done,
    /// New, but the PC cannot take it yet.
    Later,
}

/// A finished preparation and the flag it was started with.
type Preparation = (Arc<AtomicBool>, Result<Prepared, PairingFailure>);

impl From<PairingError> for PairingFailure {
    fn from(stopped: PairingError) -> Self {
        Self(match stopped.error {
            GitHubError::NotFound if stopped.step == PairingStep::Reach => {
                "The gwt app cannot reach the connection repository yet. Install it for that repository, then try again."
                    .into()
            }
            // When it can be tried again is shown beside it.
            GitHubError::Limited(_) => "GitHub asked gwt to wait.".into(),
            // These say what to do or what happened without the step.
            GitHubError::ForeignRepository
            | GitHubError::TokenTooBroad
            | GitHubError::OtherAccount
            | GitHubError::NotApproved => stopped.error.to_string(),
            _ => stopped.to_string(),
        })
    }
}

impl Runner {
    fn new(link: Arc<Link>, launcher: MobileSessionLauncher) -> Self {
        let now = launcher.clock();
        let (prepared_by, prepared) = mpsc::unbounded_channel();
        Self {
            link,
            launcher,
            now,
            github: None,
            open: None,
            cancel: Arc::default(),
            prepared,
            prepared_by,
            handshakes: JoinSet::new(),
            handled: HashMap::new(),
            waiting: Vec::new(),
            seen: SeenConnections::default(),
            last_use: Instant::now(),
            failures: 0,
            refused: None,
            checked: None,
            moved: false,
            asked_to_wait: None,
        }
    }

    async fn run(mut self, mut inbox: mpsc::Receiver<Command>) {
        loop {
            self.expire_pairing();
            self.link.release_expired((self.now)());
            let wait = if self.has_work() {
                Some(self.turn().await)
            } else {
                // No phone, no QR code, nothing to do about ended access: no
                // call, and nothing that a problem at GitHub keeps waiting.
                self.looked(None, None);
                self.link.rest_left().map(Duration::from_secs)
            };
            self.link.keep_times((self.now)());
            let pause = async {
                match wait {
                    Some(wait) => tokio::time::sleep(wait).await,
                    None => std::future::pending().await,
                }
            };
            let (link, now) = (self.link.clone(), self.now);
            // Pressed during the round that just ended, it must not go against
            // what GitHub said in it.
            let look_again = async {
                loop {
                    link.look_again.notified().await;
                    if !link.github_waits(now()) {
                        return;
                    }
                }
            };
            tokio::select! {
                command = inbox.recv() => match command {
                    Some(command) => self.command(command),
                    None => return,
                },
                Some((cancel, prepared)) = self.prepared.recv() => {
                    if !cancel.load(Ordering::Acquire) {
                        self.show(prepared);
                    }
                }
                Some(finished) = self.handshakes.join_next() => {
                    if let Ok(Some(slot)) = finished {
                        self.pairing_ended(slot);
                    }
                }
                // Something new to withdraw does not wait for an older refusal.
                () = self.link.wake.notified() => self.refused = None,
                // Neither does a person who solved the problem, nor do the
                // tries after that one.
                () = look_again => {
                    self.refused = None;
                    self.failures = 0;
                }
                () = pause => {}
            }
        }
    }

    fn has_work(&self) -> bool {
        self.awaits_offers() || self.link.has_withdrawals()
    }

    /// Whether a phone could connect: one that is allowed, or by the QR code.
    fn awaits_offers(&self) -> bool {
        let stored = locked(&self.link.stored);
        self.open.is_some() || stored.phones.iter().any(|phone| phone.device_id.is_some())
    }

    /// One round of GitHub calls; returns how long to wait before the next.
    async fn turn(&mut self) -> Duration {
        match self.look().await {
            Ok(wait) => {
                self.failures = 0;
                // A withdrawal that GitHub asked to wait with keeps no phone
                // from connecting; it is shown with the phones.
                let problem = self
                    .refused
                    .as_ref()
                    .filter(|(_, _, error)| !matches!(error, GitHubError::Limited(_)))
                    .map(|(_, _, error)| error.to_string());
                let asked = self.asked_to_wait;
                self.looked(problem, asked);
                wait
            }
            Err(error) => {
                // A refused or lapsed sign-in is read again next time.
                self.github = None;
                self.moved = error == GitHubError::Moved;
                self.failures = self.failures.saturating_add(1);
                let asked = match error {
                    GitHubError::Limited(seconds) => Some(seconds),
                    _ => None,
                };
                self.looked(Some(error.to_string()), asked);
                match error {
                    GitHubError::Limited(seconds) => self.within_wait(seconds),
                    _ => self.backoff(self.failures),
                }
            }
        }
    }

    /// How long to rest while GitHub takes no signed-in call. A key that may be
    /// withdrawn sooner is not kept waiting, nor is a QR code or a phone whose
    /// time is over; every call that has to wait is held back by itself.
    fn within_wait(&self, seconds: u64) -> Duration {
        let status = self.link.status();
        let key = status
            .withdrawal_wait_until
            .filter(|_| status.keys_left > 0)
            .map_or(seconds, |until| until.saturating_sub((self.now)()).max(1));
        Duration::from_secs(seconds.min(key)).min(LOW_WAIT)
    }

    /// Show how a round ended. `asked` are the seconds GitHub wants to be left
    /// alone.
    fn looked(&self, problem: Option<String>, asked: Option<u64>) {
        let mut status = locked(&self.link.status);
        // It stands also when nothing went wrong: a press during that look is
        // still waiting to be answered.
        if let Some(seconds) = asked {
            status.github_wait_until = Some((self.now)() + seconds);
        }
        status.github_problem = problem;
        status.looking_again = false;
    }

    /// The person may have renamed or published the repository since.
    async fn check_repository(
        &mut self,
        github: &GitHub,
        repository: LinkRepository,
    ) -> Result<LinkRepository, GitHubError> {
        if self
            .checked
            .is_some_and(|checked| checked.elapsed() < REPOSITORY_CHECK)
        {
            return Ok(repository);
        }
        self.checked = None;
        let found = github.find_repository().await?;
        let foreign = match found {
            Some(found) if self.link.is_same_repository(&found, &repository) => {
                self.checked = Some(Instant::now());
                return Ok(found);
            }
            Some(_) => GitHubError::ForeignRepository,
            None => GitHubError::NotFound,
        };
        self.link.refuse_other_account(github, &repository).await?;
        Err(foreign)
    }

    fn backoff(&self, failures: u32) -> Duration {
        backoff(self.link.setup.waits[1], failures)
    }

    async fn look(&mut self) -> Result<Duration, GitHubError> {
        self.asked_to_wait = None;
        let left = self.link.has_withdrawals();
        if !left {
            self.refused = None;
        }
        let withdraw = left
            && self
                .refused
                .as_ref()
                .is_none_or(|(_, again, _)| Instant::now() >= *again);
        // Keys that all go need no sign-in and wait for nothing.
        let mut keys = if withdraw && self.link.removes_all() {
            self.link.revoke_keys().await
        } else {
            Ok(())
        };
        match keys {
            // GitHub counts these calls apart: the allowed phones go on.
            Err(GitHubError::Limited(_)) | Ok(()) => {}
            Err(error) if error.ends_the_round() => return Err(error),
            Err(_) => {}
        }
        let mut github = match self.github.take() {
            Some(github) => github,
            None => self.link.sign_in().await.ok_or(GitHubError::Unauthorized)?,
        };
        if std::mem::take(&mut self.moved) {
            let known = locked(&self.link.stored).repository.clone();
            if let Some(known) = known {
                self.link.sees_repository(&github, &known).await?;
            }
        }
        if withdraw {
            let closed = self.link.close_withdrawn(&github).await;
            if let Err(error) = closed {
                if error.ends_the_round() {
                    return Err(error);
                }
            }
            let ended = self.link.withdraw_keys(&github).await;
            match ended {
                Err(GitHubError::Limited(_)) | Ok(()) => {}
                Err(error) if error.ends_the_round() => return Err(error),
                Err(_) => {}
            }
            keys = keys.and(ended);
            self.refused = keys.and(closed).err().map(|error| {
                let times = self.refused.as_ref().map_or(1, |(times, _, _)| times + 1);
                let again = match error {
                    // Held back where the calls are sent.
                    GitHubError::Limited(_) => Duration::ZERO,
                    _ => self.backoff(times),
                };
                (times, Instant::now() + again, error)
            });
        }
        let repository = locked(&self.link.stored).repository.clone();
        let [pairing_wait, usual_wait] = self.link.setup.waits;
        let mut wait = if self.open.is_some() || self.link.awaits_one_back() {
            pairing_wait
        } else if self.last_use.elapsed() >= QUIET_AFTER {
            QUIET_WAIT
        } else {
            usual_wait
        };
        if let (Some(repository), true) = (repository, self.awaits_offers()) {
            let repository = self.check_repository(&github, repository).await?;
            let look = github.look(&repository).await?;
            let waiting = std::mem::take(&mut self.waiting);
            for (issue, body) in look.bodies.unwrap_or(waiting) {
                if self.offer(&github, &repository, issue, &body).await? == Offer::Later {
                    self.waiting.push((issue, body));
                }
            }
            if look.low && self.open.is_none() {
                wait = wait.max(LOW_WAIT);
            }
            self.asked_to_wait = look.wait;
            wait = wait.max(Duration::from_secs(look.wait.unwrap_or(0)));
        }
        self.github = Some(github);
        Ok(wait)
    }

    /// Answer the offer in one mailbox, if it is new and its phone's.
    async fn offer(
        &mut self,
        github: &GitHub,
        repository: &LinkRepository,
        issue: u64,
        body: &str,
    ) -> Result<Offer, GitHubError> {
        let Some(connection_id) = peek_connection(body) else {
            self.handled.entry(issue).or_default();
            return Ok(Offer::Done);
        };
        if self.handled.get(&issue) == Some(&connection_id) {
            return Ok(Offer::Done);
        }
        if self.handshakes.len() >= MAX_HANDSHAKES {
            return Ok(Offer::Later);
        }
        let now = (self.now)();
        let (slot, verified) =
            if let Some(open) = self.open.as_ref().filter(|open| open.slot.issue == issue) {
                if open.used {
                    // The phone's next connection, while its first one ends.
                    return Ok(Offer::Later);
                }
                let sender = Sender::Invite(&open.secret);
                let verified =
                    verify_offer(body, &self.link.binding, issue, sender, &mut self.seen, now);
                let purpose = Purpose::Pair {
                    invite_id: open.invite_id,
                    project: open.project.clone(),
                    expires_at: open.expires_at,
                };
                (open.slot, verified.map(|offer| (offer, purpose)))
            } else {
                let phone = locked(&self.link.stored)
                    .phones
                    .iter()
                    .find(|phone| phone.slot.issue == issue)
                    .cloned();
                let Some((slot, device_id)) =
                    phone.and_then(|phone| phone.device_id.map(|id| (phone.slot, id)))
                else {
                    return Ok(Offer::Done);
                };
                let Some(public_key) = self.device_key(&device_id) else {
                    return Ok(Offer::Done);
                };
                let sender = Sender::Device {
                    id: &device_id,
                    public_key: &public_key,
                };
                let verified =
                    verify_offer(body, &self.link.binding, issue, sender, &mut self.seen, now);
                (
                    slot,
                    verified.map(|offer| (offer, Purpose::Reconnect { device_id })),
                )
            };
        // Refused or not, this body is not looked at again.
        let first = self.handled.insert(issue, connection_id).is_none();
        let (offer, purpose) = match verified {
            Ok(verified) => verified,
            // Left from before gwt started: nobody waits for it any more.
            Err(MailboxError::Expired) if first => return Ok(Offer::Done),
            Err(error) => {
                self.refuse(error);
                return Ok(Offer::Done);
            }
        };
        self.last_use = Instant::now();
        let pairing = matches!(purpose, Purpose::Pair { .. });
        let known = match &purpose {
            Purpose::Reconnect { device_id } => {
                Some((device_id.clone(), self.link.joins(device_id)))
            }
            Purpose::Pair { .. } => None,
        };
        if let (true, Some(open)) = (pairing, self.open.as_mut()) {
            open.used = true;
        }
        let prepared = async {
            let (sockets, problem) = HostSockets::bind_routed(&self.link.udp)
                .await
                .map_err(|_| HandshakeError::NoAddress)?;
            if let Some(error) = &problem {
                tracing::warn!(%error, "mobile connection without its fixed port");
            }
            locked(&self.link.status).udp_port_problem = problem.map(|_| PORT_TAKEN.to_owned());
            let candidates = sockets.candidates(&self.link.setup.stun).await;
            Handshake::begin(
                self.link.binding.clone(),
                &offer,
                purpose,
                sockets,
                candidates,
                self.link.authorization.clone(),
                self.link.desk.clone(),
                now,
            )
        }
        .await;
        let (handshake, answer) = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                self.failed(error);
                if pairing {
                    self.pairing_ended(slot);
                    *locked(&self.link.pairing) = Pairing::Failed {
                        reason: error.to_string(),
                    };
                }
                return Ok(Offer::Done);
            }
        };
        let written =
            match encode_answer(&self.link.key, &self.link.binding, issue, &offer, &answer) {
                Ok(answer) => github.write_answer(repository, slot, &answer).await,
                Err(error) => {
                    self.refuse(error);
                    Err(GitHubError::Invalid)
                }
            };
        if let Err(error) = written {
            if pairing {
                self.pairing_ended(slot);
                *locked(&self.link.pairing) = Pairing::Failed {
                    reason: error.to_string(),
                };
            }
            return Err(error);
        }
        let kinds = (address_kinds(&offer.sdp), address_kinds(&answer));
        let (link, launcher, clock) = (self.link.clone(), self.launcher.clone(), self.now);
        self.handshakes.spawn(async move {
            match handshake.finish(clock).await {
                Ok((session, device_id)) => {
                    locked(&link.status).last_failure = None;
                    if pairing {
                        *locked(&link.pairing) = Pairing::Paired {
                            device_id: device_id.clone(),
                        };
                    }
                    if let Some(session) = session {
                        link.joined(&device_id, clock());
                        let running = launcher.launch(session, |_| true);
                        // Turning phone connections off does not wait for it.
                        let link = Arc::downgrade(&link);
                        launcher.runtime().spawn(async move {
                            let _ = running.await;
                            if let Some(link) = link.upgrade() {
                                link.left(&device_id, clock());
                            }
                        });
                    }
                }
                Err(error) => {
                    let (phone, pc) = kinds;
                    tracing::info!(%error, phone, pc, "mobile connection not established");
                    // The phone may have given this try up for a later one, which connected.
                    let given_up = matches!(
                        error,
                        HandshakeError::Unreachable
                            | HandshakeError::Timeout
                            | HandshakeError::Closed
                    ) && known
                        .is_some_and(|(device_id, joins)| link.joins(&device_id) > joins);
                    if !given_up {
                        locked(&link.status).last_failure = Some(match error {
                            HandshakeError::Unreachable => {
                                format!("{error} (phone: {phone}; this computer: {pc})")
                            }
                            _ => error.to_string(),
                        });
                    }
                    if pairing {
                        *locked(&link.pairing) = Pairing::Failed {
                            reason: error.to_string(),
                        };
                    }
                }
            }
            pairing.then_some(slot)
        });
        Ok(Offer::Done)
    }

    fn device_key(&self, device_id: &str) -> Option<Vec<u8>> {
        let authority = self.link.authorization.read().ok()?;
        let key = authority
            .devices()
            .into_iter()
            .find(|device| device.id() == device_id && !device.is_revoked())
            .map(|device| device.public_key().to_vec());
        key
    }

    fn refuse(&self, error: MailboxError) {
        tracing::info!(%error, "mobile connection offer refused");
        locked(&self.link.status).last_failure = Some(error.to_string());
    }

    fn failed(&self, error: HandshakeError) {
        tracing::info!(%error, "mobile connection not started");
        locked(&self.link.status).last_failure = Some(error.to_string());
    }

    fn command(&mut self, command: Command) {
        self.close_pairing();
        let Command::Pair {
            project,
            create_repository,
        } = command
        else {
            return;
        };
        let (link, now, cancel) = (self.link.clone(), self.now, self.cancel.clone());
        let done = self.prepared_by.clone();
        let preparing = self.link.preparing.clone();
        // Not aborted: once GitHub gave out a key, this task must see it
        // either shown or withdrawn.
        tokio::spawn(async move {
            let prepared = prepare(&link, project, create_repository, now, &cancel).await;
            drop(preparing);
            link.wake.notify_one();
            let slot = match &prepared {
                Ok(Prepared::Ready { slot, .. }) => Some(*slot),
                _ => None,
            };
            let unwanted = cancel.load(Ordering::Acquire) || done.send((cancel, prepared)).is_err();
            if let (true, Some(slot)) = (unwanted, slot) {
                link.withdraw_slot(slot, true);
                link.finish_withdrawals().await;
            }
        });
    }

    /// Withdraw the shown QR code and stop preparing another.
    fn close_pairing(&mut self) {
        self.cancel.store(true, Ordering::Release);
        self.cancel = Arc::default();
        let open = self.open.take();
        if open.is_some() {
            self.link.desk.clear();
        }
        if let Some(slot) = locked(&self.link.pairing_slot).take() {
            let unused = open.is_some_and(|open| open.slot == slot && !open.used);
            self.link.withdraw_slot(slot, unused);
        }
    }

    fn expire_pairing(&mut self) {
        let expired = self
            .open
            .as_ref()
            .is_some_and(|open| !open.used && (self.now)() >= open.expires_at);
        if expired {
            self.close_pairing();
            *locked(&self.link.pairing) = Pairing::Failed {
                reason: "The QR code expired. Show a new one.".into(),
            };
        }
    }

    /// The phone that used the QR code is approved, refused or gone.
    fn pairing_ended(&mut self, slot: Slot) {
        if self.open.as_ref().is_some_and(|open| open.slot == slot) {
            self.open = None;
            self.link.withdraw_slot(slot, false);
        }
    }

    fn show(&mut self, prepared: Result<Prepared, PairingFailure>) {
        let shown = match prepared {
            Ok(Prepared::NeedsRepository) => Pairing::AskRepository {
                name: super::github::LINK_REPOSITORY.into(),
            },
            Ok(Prepared::Ready {
                repository,
                slot,
                token,
                project,
            }) => self
                .show_code(repository, slot, token, project)
                .unwrap_or_else(|error| {
                    self.link.withdraw_slot(slot, true);
                    Pairing::Failed {
                        reason: error.to_string(),
                    }
                }),
            Err(PairingFailure(reason)) => Pairing::Failed { reason },
        };
        *locked(&self.link.pairing) = shown;
    }

    fn show_code(
        &mut self,
        repository: LinkRepository,
        slot: Slot,
        token: Zeroizing<String>,
        project: ProjectKey,
    ) -> Result<Pairing, LinkError> {
        let invite = self
            .link
            .authorization
            .write()
            .map_err(|_| AuthorizationError::Unavailable)?
            .issue_invite((self.now)())?;
        // Read in this order by the phone (mobile page, `pairing-code.js`).
        let code = serde_json::to_string(&(
            &repository.full_name,
            slot.issue,
            slot.comment,
            token.as_str(),
            URL_SAFE_NO_PAD.encode(self.link.key.fingerprint()),
            URL_SAFE_NO_PAD.encode(invite.secret.as_slice()),
            self.link.binding.host_id(),
            project.as_str(),
            invite.expires_at,
        ))
        .map_err(|_| LinkError::InvalidSettings)?;
        *locked(&self.link.pairing_slot) = Some(slot);
        self.open = Some(OpenPairing {
            slot,
            secret: invite.secret,
            invite_id: invite.invite_id,
            project,
            expires_at: invite.expires_at,
            used: false,
        });
        Ok(Pairing::Scan {
            code: format!("gwt1:{code}"),
            expires_at: invite.expires_at,
        })
    }
}

/// Neither the step nor the error holds a key, a code or a GitHub answer.
fn stopped(stopped: PairingError) -> PairingFailure {
    tracing::warn!(step = %stopped.step, error = %stopped.error, "a phone was not added");
    PairingFailure::from(stopped)
}

/// Everything before the QR code: the repository, the person's approval at
/// GitHub, and a mailbox.
async fn prepare(
    link: &Link,
    project: ProjectKey,
    create_repository: bool,
    now: fn() -> u64,
    cancel: &AtomicBool,
) -> Result<Prepared, PairingFailure> {
    let at = |step: PairingStep| move |error| stopped(step.failed(error));
    let github = link
        .sign_in()
        .await
        .ok_or(GitHubError::Unauthorized)
        .map_err(at(PairingStep::Repository))?;
    let found = github
        .find_repository()
        .await
        .map_err(at(PairingStep::Repository))?;
    // Phones here use the repository of another account: another one in its
    // place would hide them, and the phones of other computers.
    let known = locked(&link.stored).repository.clone();
    let found_id = found.as_ref().map(|found| found.id);
    if let Some(known) = known.filter(|known| found_id != Some(known.id)) {
        link.refuse_other_account(&github, &known)
            .await
            .map_err(at(PairingStep::Repository))?;
    }
    let repository = match found {
        Some(found) => found,
        None if create_repository => github
            .create_repository()
            .await
            .map_err(at(PairingStep::NewRepository))?,
        None => return Ok(Prepared::NeedsRepository),
    };
    locked(&link.stored).repository = Some(repository.clone());
    link.save()
        .map_err(|error| PairingFailure(error.to_string()))?;
    let reused = link.reuse_key(&github, &repository).await;
    let (held, token) = match reused {
        Some(key) => key,
        None => new_key(link, &github, &repository, now, cancel).await?,
    };
    let slot = match github.open_slot(&repository).await {
        Ok(slot) => slot,
        Err(error) => {
            link.note_keys(|notes| notes.unused.push(held));
            link.let_go(held);
            return Err(stopped(PairingStep::Mailbox.failed(error)));
        }
    };
    if let Err(error) = link.hand_over(held, slot) {
        link.withdraw_slot(slot, true);
        return Err(PairingFailure(error.to_string()));
    }
    Ok(Prepared::Ready {
        repository,
        slot,
        token,
        project,
    })
}

/// A key that the person approves at GitHub now, held until a phone has it.
async fn new_key(
    link: &Link,
    github: &GitHub,
    repository: &LinkRepository,
    now: fn() -> u64,
    cancel: &AtomicBool,
) -> Result<(Slot, Zeroizing<String>), PairingFailure> {
    let approval = github
        .start_approval(&link.setup.app)
        .await
        .map_err(|error| stopped(PairingStep::Code.failed(error)))?;
    *locked(&link.pairing) = Pairing::ApproveAtGithub {
        user_code: approval.user_code.clone(),
        verification_uri: approval.verification_uri.clone(),
        install_url: link.setup.app.install_url(),
        expires_at: now().saturating_add(approval.expires_in),
    };
    let key = github
        .finish_approval(&link.setup.app, approval, repository, cancel)
        .await
        .map_err(stopped)?;
    let (held, saved) = link.hold_key(key.token.clone());
    if let Err(error) = saved {
        link.let_go(held);
        return Err(PairingFailure(error.to_string()));
    }
    if let Err(error) = github.check_key(&key, repository).await {
        link.let_go(held);
        return Err(stopped(error));
    }
    Ok((held, key.token))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(home: &Path) -> Arc<Link> {
        let app = MobileApp {
            client_id: "Iv1.test".into(),
            slug: "test".into(),
            page_origin: "https://page.example".into(),
        };
        let setup = LinkSetup::new(
            app,
            Arc::new(|| None),
            Arc::new(|| {}),
            GitHubWaits::new(|| 1_800_000_000),
        );
        Link::open(home, setup).unwrap().link
    }

    fn ended(token: Option<&str>) -> Withdrawn {
        Withdrawn {
            slot: new_key_slot(),
            token: token.map(|token| Token(Zeroizing::new(token.to_owned()))),
        }
    }

    /// The person allows a phone while gwt tidies up behind it.
    #[test]
    fn what_two_save_at_once_is_all_on_the_disk() {
        let home = tempfile::tempdir().unwrap();
        let link = link(home.path());
        let start = std::sync::Barrier::new(2);
        for round in 1..=50 {
            std::thread::scope(|scope| {
                for _ in 0..2 {
                    scope.spawn(|| {
                        start.wait();
                        locked(&link.stored).withdrawn.push(ended(None));
                        link.save().unwrap();
                    });
                }
            });
            let path = home.path().join(".gwt/mobile/host").join(LINK_FILE);
            let kept: Stored = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            assert_eq!(kept.withdrawn.len(), 2 * round, "the older one came last");
        }
    }

    #[test]
    fn a_phone_that_was_just_put_away_is_awaited_for_a_while() {
        let home = tempfile::tempdir().unwrap();
        let link = link(home.path());
        let now = 1_800_000_000;
        locked(&link.stored).phones.push(Phone {
            slot: new_key_slot(),
            token: Token(Zeroizing::new("key".into())),
            device_id: Some("one".into()),
        });
        assert!(!link.awaits_one_back(), "no phone was here");
        link.joined("one", now);
        assert!(!link.awaits_one_back());
        link.left("one", now);
        assert!(link.awaits_one_back());
        link.joined("one", now);
        link.left("one", now - COMES_BACK);
        assert!(!link.awaits_one_back());
    }

    #[test]
    fn a_qr_code_can_be_asked_for_as_soon_as_no_key_is_left() {
        let home = tempfile::tempdir().unwrap();
        let link = link(home.path());
        let project = ProjectKey::parse("0123456789abcdef").unwrap();
        let pair = || link.pair(project.clone(), true, 0);
        locked(&link.stored).withdrawn.push(ended(Some("key")));
        link.remove_all_keys().unwrap();
        assert!(matches!(pair(), Err(LinkError::RemovingKeys)));
        assert_eq!(link.status().keys_left, 1);

        // GitHub took it. That it was the last one is noted a moment later, or
        // never if it went just before the person asked for this.
        let slot = locked(&link.stored).withdrawn[0].slot;
        assert!(link.key_is_gone(slot));
        assert_eq!(link.status().revocations_left, 0);
        pair().unwrap();
        // The key of the next phone is not one of those the person meant.
        assert!(!locked(&link.key_notes).remove_all);
    }
}
