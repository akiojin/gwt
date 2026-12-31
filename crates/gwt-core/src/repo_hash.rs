//! Repository identification via normalized origin URL hashing.
//!
//! `RepoHash` is the first 16 hex digits of the SHA256 of a canonicalized
//! origin URL (i.e., `SHA256(...)[..16]` in slice notation). The same
//! upstream repository (HTTPS clone, SSH clone, second worktree) always
//! resolves to the same `RepoHash`.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    ffi::OsString,
    fmt, fs, io,
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant, SystemTime},
};

use sha2::{Digest, Sha256};

use crate::file_version::FileVersion;

const HASH_HEX_LEN: usize = 16;

/// 16-character lowercase hex SHA256 prefix identifying a repository.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RepoHash(String);

/// Canonical runtime identity for project-scoped operations.
///
/// This is deliberately an alias, not a second identifier type: project
/// navigation and project-store routing must use the exact same identity
/// resolution contract.
pub type ProjectKey = RepoHash;

/// Why a string could not be read back as a [`ProjectKey`].
///
/// Issue #4535 AC-1: a ProjectKey addresses a directory under
/// `~/.gwt/projects/`, so any value that survives parsing is joined onto a
/// filesystem path. Parsing therefore rejects every value that is not exactly
/// the 16 lowercase hex digits [`compute_repo_hash`] produces — `..`, a
/// separator, or a decorated hash never reaches [`gwt_project_dir`] as a
/// traversal.
///
/// [`gwt_project_dir`]: crate::paths::gwt_project_dir
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectKeyParseError {
    /// The value was empty or only whitespace.
    Empty,
    /// The value was not exactly 16 characters long.
    InvalidLength { actual: usize },
    /// The value contained a character that is not a lowercase hex digit.
    InvalidCharacter { found: char },
}

impl fmt::Display for ProjectKeyParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "project key is empty"),
            Self::InvalidLength { actual } => write!(
                f,
                "project key must be exactly {HASH_HEX_LEN} lowercase hex digits (got {actual} characters)"
            ),
            Self::InvalidCharacter { found } => write!(
                f,
                "project key must contain only lowercase hex digits (found {found:?})"
            ),
        }
    }
}

impl std::error::Error for ProjectKeyParseError {}

impl RepoHash {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Read a [`ProjectKey`] back from an untrusted string.
    ///
    /// The value must be exactly what [`compute_repo_hash`] emits: 16
    /// lowercase hex digits. Whitespace is not trimmed and case is not
    /// folded — a ProjectKey is compared byte-for-byte to route a project
    /// store, so two spellings of one repository would split that store.
    pub fn parse(value: &str) -> Result<Self, ProjectKeyParseError> {
        if value.is_empty() {
            return Err(ProjectKeyParseError::Empty);
        }
        if let Some(found) = value
            .chars()
            .find(|c| !c.is_ascii_digit() && !matches!(c, 'a'..='f'))
        {
            return Err(ProjectKeyParseError::InvalidCharacter { found });
        }
        if value.chars().count() != HASH_HEX_LEN {
            return Err(ProjectKeyParseError::InvalidLength {
                actual: value.chars().count(),
            });
        }
        Ok(Self(value.to_string()))
    }
}

impl std::str::FromStr for RepoHash {
    type Err = ProjectKeyParseError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value)
    }
}

impl fmt::Display for RepoHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Normalize an origin URL to the canonical `host/path` form used by repo hashing.
///
/// Examples — these all produce `github.com/akiojin/gwt`:
///
/// - `https://github.com/akiojin/gwt.git`
/// - `https://github.com/Akiojin/gwt`
/// - `git@github.com:akiojin/gwt.git`
/// - `ssh://git@github.com:22/akiojin/gwt.git`
pub fn normalize_origin_url(url: &str) -> String {
    let trimmed = url.trim();

    // Strip surrounding whitespace and trailing slashes; keep working on a copy.
    let mut s = trimmed.to_string();
    while s.ends_with('/') {
        s.pop();
    }

    // 1. SSH shorthand: git@host:user/repo[.git]
    if let Some(rest) = s.strip_prefix("git@") {
        if let Some(idx) = rest.find(':') {
            let host = &rest[..idx];
            let path = &rest[idx + 1..];
            return finalize_normalized(host, path);
        }
    }

    // 2. Scheme://[user[:pass]@]host[:port]/path
    if let Some(scheme_end) = s.find("://") {
        let after_scheme = &s[scheme_end + 3..];
        // Drop leading user[:pass]@
        let after_user = match after_scheme.find('@') {
            Some(at) => &after_scheme[at + 1..],
            None => after_scheme,
        };
        if let Some(slash) = after_user.find('/') {
            let host_port = &after_user[..slash];
            let host = host_port.split(':').next().unwrap_or(host_port);
            let path = &after_user[slash + 1..];
            return finalize_normalized(host, path);
        }
    }

    // 3. Bare `host/path` form (already mostly normalized).
    if let Some(slash) = s.find('/') {
        let host = &s[..slash];
        let path = &s[slash + 1..];
        return finalize_normalized(host, path);
    }

    s.to_lowercase()
}

fn finalize_normalized(host: &str, path: &str) -> String {
    let mut path = path.trim_matches('/').to_string();
    if let Some(stripped) = path.strip_suffix(".git") {
        path = stripped.to_string();
    }
    format!("{}/{}", host.to_lowercase(), path.to_lowercase())
}

/// Compute a `RepoHash` from a raw origin URL.
pub fn compute_repo_hash(origin_url: &str) -> RepoHash {
    let normalized = normalize_origin_url(origin_url);
    let mut hasher = Sha256::new();
    hasher.update(normalized.as_bytes());
    let digest = hasher.finalize();
    let hex_full = hex::encode(digest);
    RepoHash(hex_full[..HASH_HEX_LEN].to_string())
}

/// Compute a deterministic fallback hash from a canonical filesystem path.
pub fn compute_path_hash(path: &Path) -> RepoHash {
    let canonical = identity_canonical_path(path);
    let normalized = canonical.to_string_lossy().replace('\\', "/");
    let mut hasher = Sha256::new();
    hasher.update(normalized.as_bytes());
    let digest = hasher.finalize();
    let hex_full = hex::encode(digest);
    RepoHash(hex_full[..HASH_HEX_LEN].to_string())
}

/// How a repository identity was resolved.
///
/// Issue #3466: the identity used to be an opaque `Option<RepoHash>`, so a
/// failed lookup silently degraded to a path hash and split the project store
/// in two. Carrying the source makes that observable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepoIdentitySource {
    /// `origin` came from the path's own git directory (or its common dir),
    /// i.e. the path is a repository or one of its worktrees.
    Origin,
    /// The path itself is not a repository, but a bare repository nested
    /// directly beneath it holds `origin`. This is the Nested Bare + Worktree
    /// layout root that gwt materializes worktrees under.
    NestedBareRepository(PathBuf),
}

/// A resolved repository identity together with how it was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoIdentity {
    pub hash: RepoHash,
    pub source: RepoIdentitySource,
}

/// A direct-child bare repository that contributes to an ambiguous layout
/// root. Both the path and normalized origin are retained for diagnostics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoIdentityCandidate {
    pub path: PathBuf,
    pub normalized_origin: String,
    pub hash: RepoHash,
}

/// Result of resolving a path to one repository identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepoIdentityResolution {
    Resolved(RepoIdentity),
    NotFound,
    Ambiguous(Vec<RepoIdentityCandidate>),
}

/// Repository identities and the filesystem inputs consulted by one synchronous,
/// read-only projection prepare. Keep separate entries for each path: Git
/// `includeIf` can distinguish linked worktrees of the same repository.
#[doc(hidden)]
#[derive(Default)]
pub struct RepoIdentityMemo {
    candidates: RefCell<HashMap<PathBuf, Option<RepoIdentityCandidate>>>,
    resolutions: RefCell<HashMap<PathBuf, RepoIdentityResolution>>,
    stamps: RefCell<HashMap<PathBuf, io::Result<IdentityStamp>>>,
    canonical_paths: RefCell<HashMap<PathBuf, PathBuf>>,
    origins: RefCell<HashMap<ConfigFile, Option<Origin>>>,
    environment: [Option<OsString>; 4],
}

/// One file, as it is now: linked worktrees reach their common configuration by
/// a path each. Where the stamp does not tell one file from another, the path
/// it leads to does.
type ConfigFile = (IdentityStamp, Option<PathBuf>);

/// Kind, time, size, and on Unix which file it is, wherever a link leads, and
/// when anything about it last changed, which no program can set back.
type IdentityStamp = Option<(fs::FileType, SystemTime, u64, (u64, u64, i64, i64))>;

thread_local! {
    static IDENTITY_MEMO: RefCell<Option<Rc<RepoIdentityMemo>>> = const { RefCell::new(None) };
}

/// Scope memoization to this invocation, restoring any enclosing scope on exit.
#[doc(hidden)]
pub fn with_repo_identity_memo<T>(operation: impl FnOnce(&RepoIdentityMemo) -> T) -> T {
    struct Restore(Option<Rc<RepoIdentityMemo>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            IDENTITY_MEMO.replace(self.0.take());
        }
    }
    let memo = Rc::new(RepoIdentityMemo {
        environment: identity_environment(),
        ..RepoIdentityMemo::default()
    });
    let _restore = Restore(IDENTITY_MEMO.replace(Some(Rc::clone(&memo))));
    operation(&memo)
}

impl RepoIdentityMemo {
    fn config_file(&self, path: &Path) -> Option<ConfigFile> {
        observe_identity_path(path);
        let stamp = *self.stamps.borrow().get(path)?.as_ref().ok()?;
        let leads_to = (!cfg!(unix)).then(|| identity_canonical_path(path));
        stamp.is_some().then_some((stamp, leads_to))
    }

    /// Record the inputs of a candidate that was just judged to stand, so that
    /// this scope judges them again like its own.
    fn take_over(&self, shared: &SharedCandidate) {
        let mut stamps = self.stamps.borrow_mut();
        for (path, stamp) in &shared.stamps {
            if !stamps.contains_key(path) {
                stamps.insert(path.clone(), Ok(*stamp));
            }
        }
        let mut paths = self.canonical_paths.borrow_mut();
        for (path, canonical) in &shared.canonical_paths {
            if !paths.contains_key(path) {
                paths.insert(path.clone(), canonical.clone());
            }
        }
    }

    /// Check the observed inputs without rereading or parsing Git configuration.
    #[doc(hidden)]
    pub fn dependencies_unchanged(&self) -> bool {
        self.environment == identity_environment()
            && self.stamps.borrow().iter().all(|(path, before)| {
                before
                    .as_ref()
                    .is_ok_and(|before| identity_stamp(path).is_ok_and(|after| *before == after))
            })
            && self
                .canonical_paths
                .borrow()
                .iter()
                .all(|(path, before)| canonical_or_owned(path) == *before)
    }
}

fn identity_environment() -> [Option<OsString>; 4] {
    [
        "GIT_CONFIG_GLOBAL",
        "XDG_CONFIG_HOME",
        "HOME",
        "USERPROFILE",
    ]
    .map(crate::env::var_os)
}

fn identity_stamp(path: &Path) -> io::Result<IdentityStamp> {
    match fs::metadata(path) {
        Ok(meta) => {
            #[cfg(unix)]
            let file = {
                use std::os::unix::fs::MetadataExt;
                (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec())
            };
            #[cfg(not(unix))]
            let file = (0, 0, 0, 0);
            Ok(Some((meta.file_type(), meta.modified()?, meta.len(), file)))
        }
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

fn observe_identity_path(path: &Path) {
    IDENTITY_MEMO.with_borrow(|memo| {
        if let Some(memo) = memo {
            let mut stamps = memo.stamps.borrow_mut();
            if !stamps.contains_key(path) {
                stamps.insert(path.to_path_buf(), identity_stamp(path));
            }
        }
    });
}

/// What `path` is, taken from the one look that also records it as an input.
fn observed_file_type(path: &Path) -> Option<fs::FileType> {
    let memo = IDENTITY_MEMO.with_borrow(Clone::clone);
    let Some(memo) = memo else {
        return fs::metadata(path).ok().map(|metadata| metadata.file_type());
    };
    observe_identity_path(path);
    let stamps = memo.stamps.borrow();
    let stamp = stamps.get(path)?.as_ref().ok()?;
    stamp.map(|(file_type, ..)| file_type)
}

fn identity_canonical_path(path: &Path) -> PathBuf {
    IDENTITY_MEMO.with_borrow(|memo| {
        if let Some(memo) = memo {
            let mut paths = memo.canonical_paths.borrow_mut();
            if let Some(canonical) = paths.get(path) {
                return canonical.clone();
            }
            let canonical = canonical_or_owned(path);
            paths.insert(path.to_path_buf(), canonical.clone());
            canonical
        } else {
            canonical_or_owned(path)
        }
    })
}

/// Detect a `RepoHash` from the `origin` remote configured for `repo_root`.
///
/// Strict: `repo_root` must itself be a repository or worktree. Callers that
/// resolve a *project* scope want [`detect_repo_identity`], which also accepts
/// a Nested Bare + Worktree layout root.
pub fn detect_repo_hash(repo_root: &Path) -> Option<RepoHash> {
    repository_identity_candidate(repo_root).map(|candidate| candidate.hash)
}

/// Resolve the repository identity for `repo_root`, accepting both a
/// repository/worktree and a Nested Bare + Worktree layout root.
pub fn detect_repo_identity(repo_root: &Path) -> Option<RepoIdentity> {
    match resolve_repo_identity(repo_root) {
        RepoIdentityResolution::Resolved(identity) => Some(identity),
        RepoIdentityResolution::NotFound | RepoIdentityResolution::Ambiguous(_) => None,
    }
}

/// Resolve a repository identity without collapsing an ambiguous layout root
/// into whichever child happens to sort first.
pub fn resolve_repo_identity(repo_root: &Path) -> RepoIdentityResolution {
    let memo = IDENTITY_MEMO.with_borrow(Clone::clone);
    if let Some(memo) = &memo {
        if let Some(resolution) = memo.resolutions.borrow().get(repo_root) {
            return resolution.clone();
        }
    }
    let resolution = resolve_repo_identity_uncached(repo_root);
    if let Some(memo) = memo {
        memo.resolutions
            .borrow_mut()
            .insert(repo_root.to_path_buf(), resolution.clone());
    }
    resolution
}

fn resolve_repo_identity_uncached(repo_root: &Path) -> RepoIdentityResolution {
    if let Some(candidate) = repository_identity_candidate(repo_root) {
        return RepoIdentityResolution::Resolved(RepoIdentity {
            hash: candidate.hash,
            source: RepoIdentitySource::Origin,
        });
    }

    if let Some(identity) = recent_layout_identity(repo_root) {
        return RepoIdentityResolution::Resolved(identity);
    }
    // A folder made in the same clock tick as the last change leaves the root's
    // time as it was, so a root that only just changed is looked through again.
    let root = FileVersion::read(repo_root).filter(FileVersion::is_settled);
    let candidates: Vec<_> = child_bare_repositories(repo_root)
        .into_iter()
        .filter_map(|bare| repository_identity_candidate(&bare))
        .collect();
    let Some(first) = candidates.first() else {
        return RepoIdentityResolution::NotFound;
    };
    if candidates
        .iter()
        .all(|candidate| candidate.normalized_origin == first.normalized_origin)
    {
        // A copy beside it does not know the key that the project kept.
        let own = compute_repo_hash(&first.normalized_origin);
        let first = (candidates.iter())
            .find(|candidate| candidate.hash != own)
            .unwrap_or(first);
        let identity = RepoIdentity {
            hash: first.hash.clone(),
            source: RepoIdentitySource::NestedBareRepository(first.path.clone()),
        };
        if let Some(root) = root {
            recent_layouts().insert(
                repo_root.to_path_buf(),
                RecentLayout {
                    identity: identity.clone(),
                    root,
                    looked_at: Instant::now(),
                },
            );
        }
        return RepoIdentityResolution::Resolved(identity);
    }

    RepoIdentityResolution::Ambiguous(candidates)
}

/// How long the look through the folders of a layout root answers for the next
/// ones. Creating, removing or renaming one of them is seen at once; only a
/// folder that was already there and becomes a second repository waits.
const LAYOUT_LOOK_STANDS: Duration = Duration::from_secs(2);

/// The repository a layout root was found to hold.
struct RecentLayout {
    identity: RepoIdentity,
    root: FileVersion,
    looked_at: Instant,
}

fn recent_layouts() -> std::sync::MutexGuard<'static, HashMap<PathBuf, RecentLayout>> {
    static RECENT: std::sync::LazyLock<std::sync::Mutex<HashMap<PathBuf, RecentLayout>>> =
        std::sync::LazyLock::new(Default::default);
    RECENT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Issue #8121: nearly every path gwt keeps for a project starts from the
/// identity of its root. Looking through every folder of a layout root for each
/// of them was the largest part of the load while seats work. A memo judges its
/// inputs later, so it always looks for itself.
fn recent_layout_identity(repo_root: &Path) -> Option<RepoIdentity> {
    if IDENTITY_MEMO.with_borrow(Option::is_some) {
        return None;
    }
    let (identity, root) = recent_layouts()
        .get(repo_root)
        .filter(|layout| layout.looked_at.elapsed() < LAYOUT_LOOK_STANDS)
        .map(|layout| (layout.identity.clone(), layout.root.clone()))?;
    let RepoIdentitySource::NestedBareRepository(bare) = &identity.source else {
        return None;
    };
    // Judged without the lock, as in `shared_repository_identity_candidate`.
    (FileVersion::read(repo_root).is_some_and(|now| now == root)
        && has_bare_repository_layout(bare)
        && repository_identity_candidate(bare)
            .is_some_and(|candidate| candidate.hash == identity.hash))
    .then_some(identity)
}

fn repository_identity_candidate(repo_root: &Path) -> Option<RepoIdentityCandidate> {
    let memo = IDENTITY_MEMO.with_borrow(Clone::clone);
    if let Some(memo) = &memo {
        if let Some(candidate) = memo.candidates.borrow().get(repo_root) {
            return candidate.clone();
        }
    }
    let Some(memo) = memo else {
        return shared_repository_identity_candidate(repo_root);
    };
    let candidate = match standing_candidate(repo_root) {
        Some(shared) => {
            memo.take_over(&shared);
            shared.candidate.clone()
        }
        None => repository_identity_candidate_uncached(repo_root),
    };
    memo.candidates
        .borrow_mut()
        .insert(repo_root.to_path_buf(), candidate.clone());
    candidate
}

/// The most paths [`shared_repository_identity_candidate`] keeps before it
/// starts over.
const SHARED_CANDIDATE_LIMIT: usize = 4096;

/// A candidate this process resolved, beside every input it was read from.
struct SharedCandidate {
    candidate: Option<RepoIdentityCandidate>,
    environment: [Option<OsString>; 4],
    stamps: Vec<(PathBuf, IdentityStamp)>,
    canonical_paths: Vec<(PathBuf, PathBuf)>,
}

impl SharedCandidate {
    /// The same check as [`RepoIdentityMemo::dependencies_unchanged`].
    fn stands(&self) -> bool {
        self.environment == identity_environment()
            && self
                .stamps
                .iter()
                .all(|(path, before)| identity_stamp(path).is_ok_and(|after| *before == after))
            && self
                .canonical_paths
                .iter()
                .all(|(path, before)| canonical_or_owned(path) == *before)
    }
}

/// Issue #8121: periodic callers resolved the same paths again and again, reading and parsing the Git
/// configuration chain each time. A resolved path is kept while its inputs
/// stand; judging that costs their metadata only.
fn shared_repository_identity_candidate(repo_root: &Path) -> Option<RepoIdentityCandidate> {
    if let Some(shared) = standing_candidate(repo_root) {
        return shared.candidate.clone();
    }
    let (candidate, shared) = with_repo_identity_memo(|memo| {
        let candidate = repository_identity_candidate_uncached(repo_root);
        // An input that could not be stamped cannot be judged later.
        let stamps = memo
            .stamps
            .borrow()
            .iter()
            .map(|(path, stamp)| Some((path.clone(), *stamp.as_ref().ok()?)))
            .collect::<Option<Vec<_>>>();
        let shared = stamps.map(|stamps| SharedCandidate {
            candidate: candidate.clone(),
            environment: memo.environment.clone(),
            stamps,
            canonical_paths: memo
                .canonical_paths
                .borrow()
                .iter()
                .map(|(path, canonical)| (path.clone(), canonical.clone()))
                .collect(),
        });
        (candidate, shared)
    });
    let mut kept = shared_candidates();
    match shared {
        Some(shared) => {
            if kept.len() >= SHARED_CANDIDATE_LIMIT && !kept.contains_key(repo_root) {
                kept.clear();
            }
            kept.insert(repo_root.to_path_buf(), std::sync::Arc::new(shared));
        }
        None => {
            kept.remove(repo_root);
        }
    }
    candidate
}

fn shared_candidates(
) -> std::sync::MutexGuard<'static, HashMap<PathBuf, std::sync::Arc<SharedCandidate>>> {
    static SHARED: std::sync::LazyLock<
        std::sync::Mutex<HashMap<PathBuf, std::sync::Arc<SharedCandidate>>>,
    > = std::sync::LazyLock::new(Default::default);
    SHARED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// What this process resolved for `repo_root` before, if its inputs stand.
fn standing_candidate(repo_root: &Path) -> Option<std::sync::Arc<SharedCandidate>> {
    // Judged without the lock: the folder of one project may not answer, and
    // the others must not wait for it (Issue #9051).
    let known = shared_candidates().get(repo_root).cloned();
    known.filter(|shared| shared.stands())
}

#[cfg(test)]
thread_local! {
    static CANDIDATE_RESOLUTIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static LAYOUT_LOOKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static CONFIG_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn repository_identity_candidate_uncached(repo_root: &Path) -> Option<RepoIdentityCandidate> {
    #[cfg(test)]
    CANDIDATE_RESOLUTIONS.with(|count| count.set(count.get() + 1));
    let origin = origin_from_git_config(repo_root)?;
    let normalized_origin = normalize_origin_url(&origin.url);
    if normalized_origin.is_empty() {
        return None;
    }
    Some(RepoIdentityCandidate {
        path: repo_root.to_path_buf(),
        hash: (origin.kept_key).unwrap_or_else(|| compute_repo_hash(&normalized_origin)),
        normalized_origin,
    })
}

/// The repository `path` belongs to, identified by its canonical git common
/// directory.
///
/// Issue #3607: `~/.gwt/projects/<hash>` is a *store* scope, and one repository
/// can end up owning two stores once scope resolution splits (#3466). The git
/// common dir does not split — the main worktree, every linked worktree, and
/// the `pm/worktree` gwt materializes inside a store all point at the same one
/// — so it is the identity a per-repository singleton must key on. It is also
/// defined for a repository with no `origin`, which [`detect_repo_hash`] is
/// not.
///
/// Returns `None` when `path` is neither a repository/worktree nor a Nested
/// Bare + Worktree layout root holding exactly one bare repository; an
/// ambiguous layout root is deliberately not collapsed to whichever child
/// sorts first.
pub fn repository_common_dir(path: &Path) -> Option<PathBuf> {
    if let Some(git_dir) = resolve_git_dir(path) {
        return Some(canonical_or_owned(&resolve_common_git_dir(&git_dir)));
    }
    let mut candidates: Vec<PathBuf> = child_bare_repositories(path)
        .into_iter()
        .map(|bare| canonical_or_owned(&bare))
        .collect();
    candidates.dedup();
    match candidates.as_slice() {
        [only] => Some(only.clone()),
        _ => None,
    }
}

/// Whether `left` and `right` are inside the same repository.
///
/// A path that cannot be resolved to a repository never matches, including
/// against another unresolvable path: "identity unknown" must not read as
/// "identical" for a singleton gate (fail-open would let a duplicate through).
pub fn same_repository(left: &Path, right: &Path) -> bool {
    match (repository_common_dir(left), repository_common_dir(right)) {
        (Some(left), Some(right)) => left == right,
        _ => false,
    }
}

fn canonical_or_owned(path: &Path) -> PathBuf {
    dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Bare repositories sitting *directly* under `repo_path`, sorted by path.
///
/// Only direct children qualify, so an unrelated deep checkout can never
/// hijack the identity of an enclosing directory. Sorting keeps diagnostics
/// stable; resolution itself never chooses between distinct origins by order.
pub fn child_bare_repositories(repo_path: &Path) -> Vec<PathBuf> {
    #[cfg(test)]
    LAYOUT_LOOKS.with(|count| count.set(count.get() + 1));
    observe_identity_path(repo_path);
    let Ok(entries) = fs::read_dir(repo_path) else {
        return Vec::new();
    };
    let mut candidates: Vec<PathBuf> = entries
        .flatten()
        .filter_map(|entry| {
            // The listing already tells plain files and directories apart, so
            // a periodic caller stats one path per worktree, not two (Issue
            // #8121). Links keep the probe that follows them.
            let kind = entry.file_type().ok()?;
            let path = entry.path();
            let bare = if kind.is_dir() {
                has_bare_repository_layout(&path)
            } else {
                !kind.is_file() && is_bare_repository(&path)
            };
            bare.then_some(path)
        })
        .collect();
    candidates.sort();
    candidates
}

/// The shared git directory backing `repo_root`.
///
/// A repository or linked worktree resolves through its own git dir's
/// `commondir`; a Nested Bare + Worktree layout root has no git dir of its own,
/// so the first direct-child bare repository that names an `origin` stands in
/// for it. Returns `None` when neither applies.
pub fn resolve_repository_common_dir(repo_root: &Path) -> Option<PathBuf> {
    if let Some(git_dir) = resolve_git_dir(repo_root) {
        return Some(resolve_common_git_dir(&git_dir));
    }
    child_bare_repositories(repo_root)
        .into_iter()
        .find(|bare| detect_repo_hash(bare).is_some())
}

/// Working-tree roots of every linked worktree registered under `common_dir`.
///
/// Each `worktrees/<name>/gitdir` records the path of that worktree's `.git`
/// file, so its parent is the worktree root. Sorted and deduplicated so callers
/// that key on discovery order stay deterministic.
pub fn linked_worktree_roots(common_dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(common_dir.join("worktrees")) else {
        return Vec::new();
    };
    let mut roots: Vec<PathBuf> = entries
        .flatten()
        .filter_map(|entry| {
            let contents = fs::read_to_string(entry.path().join("gitdir")).ok()?;
            let raw = contents.lines().next().unwrap_or_default().trim();
            // Git can write it from the entry on (`worktree.useRelativePaths`).
            (!raw.is_empty()).then(|| entry.path().join(raw))
        })
        .filter_map(|git_file| git_file.parent().map(Path::to_path_buf))
        .collect();
    roots.sort();
    roots.dedup();
    roots
}

/// Whether `worktree` is still registered in the repository of `repo_root`, but
/// its whole location is out of reach, as it is while an external volume is
/// detached. A deleted worktree leaves the folder that held it behind, and a
/// removed one is no longer registered.
pub fn linked_worktree_is_offline(repo_root: &Path, worktree: &Path) -> bool {
    let missing = |path: &Path| path.try_exists().is_ok_and(|exists| !exists);
    worktree.parent().is_some_and(missing)
        && missing(worktree)
        && resolve_repository_common_dir(repo_root).is_some_and(|common_dir| {
            linked_worktree_roots(&common_dir)
                .iter()
                .any(|root| root == worktree)
        })
}

/// A bare repository has no working tree, so recognise it by its git layout.
fn is_bare_repository(path: &Path) -> bool {
    observe_identity_path(path);
    path.is_dir() && has_bare_repository_layout(path)
}

fn has_bare_repository_layout(path: &Path) -> bool {
    // A folder without the first of them is no repository until that one
    // appears, so the others are neither looked at nor inputs.
    let is = |component: &str, expected: fn(&fs::FileType) -> bool| {
        observed_file_type(&path.join(component)).is_some_and(|kind| expected(&kind))
    };
    is("HEAD", fs::FileType::is_file)
        && is("objects", fs::FileType::is_dir)
        && is("refs", fs::FileType::is_dir)
}

/// The `origin` URL Git would report for `repo_root`, read from its config
/// files (includes and `url.*.insteadOf` rewrites applied) without spawning
/// `git`. `None` when the layout cannot be resolved this way, or when the
/// config chain declares other than exactly one `remote.origin.url`: Git then
/// reports the first value while routing metadata prefers the last, so only
/// Git itself can answer.
pub fn configured_origin_url(repo_root: &Path) -> Option<String> {
    let git_dir = resolve_git_dir(repo_root)?;
    let common_dir = resolve_common_git_dir(&git_dir);
    let mut configs = read_git_config_chain(
        &common_dir.join("config"),
        repo_root,
        &git_dir,
        &mut HashSet::new(),
        0,
    );
    configs.extend(read_user_git_config_contents(repo_root, &git_dir));
    let declared = configs
        .iter()
        .map(|config| count_origin_urls_in_git_config(config))
        .sum::<usize>();
    (declared == 1)
        .then(|| origin_from_git_config(repo_root).map(|origin| origin.url))
        .flatten()
}

/// The section a trimmed Git config line opens. Git allows a comment after the
/// header, and a quoted subsection may hold `]` or a comment character.
fn git_config_section(line: &str) -> Option<&str> {
    let body = line.strip_prefix('[')?;
    let mut quoted = false;
    let mut escaped = false;
    for (index, character) in body.char_indices() {
        match character {
            _ if escaped => escaped = false,
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            ']' if !quoted => {
                let rest = body[index + 1..].trim_start();
                return (rest.is_empty() || rest.starts_with(['#', ';'])).then(|| &body[..index]);
            }
            _ => {}
        }
    }
    None
}

fn count_origin_urls_in_git_config(config: &str) -> usize {
    let mut in_origin_remote = false;
    let mut count = 0;
    for raw_line in config.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(section) = git_config_section(line) {
            in_origin_remote = is_origin_remote_section(section.trim());
            continue;
        }
        if in_origin_remote
            && line
                .split_once('=')
                .is_some_and(|(key, _)| key.trim().eq_ignore_ascii_case("url"))
        {
            count += 1;
        }
    }
    count
}

/// Git's setting that keeps the key a project had before it got an `origin`
/// (project-data-directory FR-034), as [`kept_key`] writes it.
pub const KEPT_KEY_SETTING: &str = "gwt.projectKey";

/// `key` for a project whose `origin` becomes `origin`. It counts for that
/// origin only: a copy of the folder that goes elsewhere is another project.
pub fn kept_key(key: &ProjectKey, origin: &str) -> String {
    format!("{key} {}", compute_repo_hash(origin))
}

/// Which repository this is for every computer: the key that its `origin`
/// gives. The [`ProjectKey`] of a project can be another one, kept from before
/// it had an origin, and is only for this computer.
pub fn origin_hash(repo_root: &Path) -> Option<RepoHash> {
    let origin = match detect_repo_identity(repo_root)?.source {
        RepoIdentitySource::Origin => origin_from_git_config(repo_root),
        RepoIdentitySource::NestedBareRepository(bare) => origin_from_git_config(&bare),
    };
    origin.map(|origin| compute_repo_hash(&origin.url))
}

/// What the Git configuration of a repository says about where it came from.
#[derive(Clone)]
struct Origin {
    url: String,
    kept_key: Option<RepoHash>,
}

fn origin_from_git_config(repo_root: &Path) -> Option<Origin> {
    let git_dir = resolve_git_dir(repo_root)?;
    let config = resolve_common_git_dir(&git_dir).join("config");
    let Some(memo) = IDENTITY_MEMO.with_borrow(Clone::clone) else {
        return read_origin_url(&config, repo_root, &git_dir).0;
    };
    let file = memo.config_file(&config);
    let known = file.as_ref().and_then(|file| {
        let origins = memo.origins.borrow();
        origins.get(file).cloned()
    });
    if let Some(origin) = known {
        return origin;
    }
    let (origin, for_all) = read_origin_url(&config, repo_root, &git_dir);
    if let Some(file) = file.filter(|_| for_all) {
        memo.origins.borrow_mut().insert(file, origin.clone());
    }
    origin
}

/// The origin, and whether every worktree that shares `config` has the same.
/// Issue #8631: gwt asks for hundreds of them at a time, and each branch that is
/// made changes the file.
fn read_origin_url(config: &Path, repo_root: &Path, git_dir: &Path) -> (Option<Origin>, bool) {
    #[cfg(test)]
    CONFIG_READS.with(|count| count.set(count.get() + 1));
    let local_configs = read_git_config_chain(config, repo_root, git_dir, &mut HashSet::new(), 0);
    // Git looks for what the shared file includes beside the path it came by.
    let mut for_all = !has_section(&local_configs, "include");
    let origin = parse_origin_url_from_git_configs(&local_configs).map(|url| {
        let mut rewrite_configs = read_user_git_config_contents(repo_root, git_dir);
        for_all &= !has_section(&rewrite_configs, "includeif");
        let kept = (local_configs.iter().rev())
            .find_map(|config| git_config_value(config, "gwt", "projectkey"));
        rewrite_configs.extend(local_configs);
        // A person can have Git reach the same address in another way.
        let plain = compute_repo_hash(&url);
        let url =
            apply_url_instead_of_rewrite(&url, &url_rewrite_rules_from_configs(&rewrite_configs));
        let kept_key = kept.and_then(|kept| {
            let (key, origin) = kept.split_once(' ')?;
            (origin == plain.as_str() || origin == compute_repo_hash(&url).as_str())
                .then_some(())?;
            ProjectKey::parse(key).ok()
        });
        Origin { url, kept_key }
    });
    (origin, for_all)
}

fn has_section(configs: &[String], begins: &str) -> bool {
    let lines = configs.iter().flat_map(|config| config.lines());
    let mut sections = lines.filter_map(|line| git_config_section(line.trim()));
    sections.any(|section| {
        let name = section.trim_start().get(..begins.len());
        name.is_some_and(|name| name.eq_ignore_ascii_case(begins))
    })
}

/// Raw repository-local identity for consent decisions. Unlike normal project
/// routing, this must not honor environment overrides, includes, or URL rewrites.
pub fn repository_local_origin(repo_root: &Path) -> Option<String> {
    let common = repository_common_dir(repo_root)?;
    parse_origin_url_from_git_config(&fs::read_to_string(common.join("config")).ok()?)
}

/// What gwt keeps under `[gwt]` in a repository's own Git configuration.
pub fn repository_setting(repo_root: &Path, name: &str) -> Option<String> {
    let common = repository_common_dir(repo_root)?;
    git_config_value(
        &fs::read_to_string(common.join("config")).ok()?,
        "gwt",
        name,
    )
}

/// Git directory of a worktree or bare repository, read from the filesystem
/// without starting Git. For a linked worktree this is its own per-worktree
/// directory, not the shared common directory.
pub fn resolve_git_dir(repo_root: &Path) -> Option<PathBuf> {
    let dot_git = repo_root.join(".git");
    observe_identity_path(&dot_git);
    if dot_git.is_dir() {
        return Some(dot_git);
    }
    if dot_git.is_file() {
        return resolve_gitdir_file(&dot_git);
    }
    let config = repo_root.join("config");
    let head = repo_root.join("HEAD");
    observe_identity_path(&config);
    observe_identity_path(&head);
    if config.is_file() && head.is_file() {
        return Some(repo_root.to_path_buf());
    }
    None
}

fn resolve_gitdir_file(dot_git: &Path) -> Option<PathBuf> {
    let contents = fs::read_to_string(dot_git).ok()?;
    let raw = contents
        .lines()
        .find_map(|line| line.trim().strip_prefix("gitdir:"))?
        .trim();
    if raw.is_empty() {
        return None;
    }
    let git_dir = PathBuf::from(raw);
    if git_dir.is_absolute() {
        Some(git_dir)
    } else {
        Some(dot_git.parent()?.join(git_dir))
    }
}

fn resolve_common_git_dir(git_dir: &Path) -> PathBuf {
    let commondir = git_dir.join("commondir");
    observe_identity_path(&commondir);
    let Ok(contents) = fs::read_to_string(commondir) else {
        return git_dir.to_path_buf();
    };
    let raw = contents.lines().next().unwrap_or_default().trim();
    if raw.is_empty() {
        return git_dir.to_path_buf();
    }
    let common_dir = PathBuf::from(raw);
    if common_dir.is_absolute() {
        common_dir
    } else {
        git_dir.join(common_dir)
    }
}

fn read_git_config_chain(
    path: &Path,
    repo_root: &Path,
    git_dir: &Path,
    visited: &mut HashSet<PathBuf>,
    depth: usize,
) -> Vec<String> {
    if depth > 8 {
        return Vec::new();
    }
    observe_identity_path(path);
    // Only tells one file from another. Where the stamp does that too, a later
    // judgement needs no resolved path, which costs several times a stamp.
    let key = if cfg!(unix) {
        canonical_or_owned(path)
    } else {
        identity_canonical_path(path)
    };
    if !visited.insert(key) {
        return Vec::new();
    }
    let Ok(config) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let config_dir = path.parent().unwrap_or_else(|| Path::new("."));
    let mut configs = Vec::new();
    let mut current_config = String::new();
    let mut include_enabled = false;
    for raw_line in config.lines() {
        let line = raw_line.trim();
        let mut include_path = None;
        if !line.is_empty() && !line.starts_with('#') && !line.starts_with(';') {
            if let Some(section) = git_config_section(line) {
                include_enabled = include_section_enabled(section.trim(), repo_root, git_dir);
            } else if include_enabled {
                if let Some((key, value)) = line.split_once('=') {
                    if key.trim().eq_ignore_ascii_case("path") {
                        let path = clean_git_config_value(value);
                        if !path.is_empty() {
                            include_path = Some(resolve_git_config_include_path(path, config_dir));
                        }
                    }
                }
            }
        }
        current_config.push_str(raw_line);
        current_config.push('\n');
        if let Some(include_path) = include_path {
            if !current_config.trim().is_empty() {
                configs.push(std::mem::take(&mut current_config));
            }
            configs.extend(read_git_config_chain(
                &include_path,
                repo_root,
                git_dir,
                visited,
                depth + 1,
            ));
        }
    }
    if !current_config.trim().is_empty() {
        configs.push(current_config);
    }
    configs
}

fn include_section_enabled(section: &str, repo_root: &Path, git_dir: &Path) -> bool {
    section.eq_ignore_ascii_case("include")
        || include_if_condition_from_section(section)
            .map(|condition| include_if_condition_matches(&condition, repo_root, git_dir))
            .unwrap_or(false)
}

fn include_if_condition_from_section(section: &str) -> Option<String> {
    // A section such as `branch "機能"` has no character boundary at byte 9.
    if let Some(rest) = section
        .get(..9)
        .filter(|name| name.eq_ignore_ascii_case("includeif"))
        .and_then(|_| section.get(9..))
    {
        let rest = rest.trim_start();
        if let Some(value) = rest.strip_prefix('.') {
            let value = value.trim();
            return (!value.is_empty()).then(|| value.to_string());
        }
        let value = rest.trim();
        if value.starts_with('"') && value.ends_with('"') && value.len() >= 2 {
            return Some(value[1..value.len() - 1].to_string());
        }
    }
    None
}

fn include_if_condition_matches(condition: &str, _repo_root: &Path, git_dir: &Path) -> bool {
    if let Some(pattern) = condition.strip_prefix("gitdir/i:") {
        return gitdir_pattern_matches(pattern, git_dir, true);
    }
    if let Some(pattern) = condition.strip_prefix("gitdir:") {
        return gitdir_pattern_matches(pattern, git_dir, false);
    }
    false
}

fn gitdir_pattern_matches(pattern: &str, git_dir: &Path, case_insensitive: bool) -> bool {
    let pattern = normalize_git_config_pattern(pattern);
    let mut candidate = normalize_path_for_config_match(git_dir);
    if !candidate.ends_with('/') {
        candidate.push('/');
    }
    let mut pattern = pattern.replace('\\', "/");
    if !pattern.ends_with('/') && !pattern.contains('*') && !pattern.contains('?') {
        pattern.push('/');
    }
    if case_insensitive {
        wildcard_match(&pattern.to_lowercase(), &candidate.to_lowercase())
    } else {
        wildcard_match(&pattern, &candidate)
    }
}

fn wildcard_match(pattern: &str, value: &str) -> bool {
    fn matches(pattern: &[u8], value: &[u8]) -> bool {
        match pattern {
            [] => value.is_empty(),
            [b'*', rest @ ..] => {
                matches(rest, value) || (!value.is_empty() && matches(pattern, &value[1..]))
            }
            [b'?', rest @ ..] => !value.is_empty() && matches(rest, &value[1..]),
            [head, rest @ ..] => value.first() == Some(head) && matches(rest, &value[1..]),
        }
    }
    matches(pattern.as_bytes(), value.as_bytes())
}

fn resolve_git_config_include_path(path: &str, config_dir: &Path) -> PathBuf {
    let path = expand_home_path(path);
    if path.is_absolute() {
        path
    } else {
        config_dir.join(path)
    }
}

fn normalize_git_config_pattern(pattern: &str) -> String {
    let expanded = expand_home_path(pattern);
    if pattern.contains('*') || pattern.contains('?') {
        normalize_path_string(&expanded)
    } else {
        normalize_path_for_config_match(&expanded)
    }
}

fn normalize_path_for_config_match(path: &Path) -> String {
    normalize_path_string(&identity_canonical_path(path))
}

fn normalize_path_string(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn expand_home_path(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/") {
        if let Some(home) = home_dir_from_env() {
            return home.join(rest);
        }
    }
    PathBuf::from(path)
}

fn parse_origin_url_from_git_configs(configs: &[String]) -> Option<String> {
    configs
        .iter()
        .filter_map(|config| parse_origin_url_from_git_config(config))
        .next_back()
}

/// The last value of `name` in a section without a name of its own.
fn git_config_value(config: &str, section: &str, name: &str) -> Option<String> {
    let mut in_section = false;
    let mut found = None;
    for line in config.lines().map(str::trim) {
        if let Some(begins) = git_config_section(line) {
            in_section = begins.trim().eq_ignore_ascii_case(section);
        } else if let Some((key, value)) = line.split_once('=').filter(|_| in_section) {
            if key.trim().eq_ignore_ascii_case(name) {
                found = Some(clean_git_config_value(value).to_owned());
            }
        }
    }
    found
}

fn parse_origin_url_from_git_config(config: &str) -> Option<String> {
    let mut in_origin_remote = false;
    for raw_line in config.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(section) = git_config_section(line) {
            in_origin_remote = is_origin_remote_section(section.trim());
            continue;
        }
        if !in_origin_remote {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case("url") {
            let url = clean_git_config_value(value);
            if !url.is_empty() {
                return Some(url.to_string());
            }
        }
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct UrlRewriteRule {
    base: String,
    instead_of: String,
}

fn url_rewrite_rules_from_configs(configs: &[String]) -> Vec<UrlRewriteRule> {
    configs
        .iter()
        .flat_map(|config| parse_url_rewrite_rules_from_git_config(config))
        .collect()
}

fn parse_url_rewrite_rules_from_git_config(config: &str) -> Vec<UrlRewriteRule> {
    let mut rules = Vec::new();
    let mut current_base = None;
    for raw_line in config.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(section) = git_config_section(line) {
            current_base = url_rewrite_base_from_section(section.trim());
            continue;
        }
        let Some(base) = current_base.as_ref() else {
            continue;
        };
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case("insteadOf") {
            let instead_of = clean_git_config_value(value);
            if !instead_of.is_empty() {
                rules.push(UrlRewriteRule {
                    base: base.clone(),
                    instead_of: instead_of.to_string(),
                });
            }
        }
    }
    rules
}

fn url_rewrite_base_from_section(section: &str) -> Option<String> {
    if let Some(rest) = section
        .get(..3)
        .filter(|name| name.eq_ignore_ascii_case("url"))
        .and_then(|_| section.get(3..))
    {
        let rest = rest.trim_start();
        if let Some(value) = rest.strip_prefix('.') {
            let value = value.trim();
            return (!value.is_empty()).then(|| value.to_string());
        }
        let value = rest.trim();
        if value.starts_with('"') && value.ends_with('"') && value.len() >= 2 {
            return Some(value[1..value.len() - 1].to_string());
        }
    }
    None
}

fn apply_url_instead_of_rewrite(url: &str, rules: &[UrlRewriteRule]) -> String {
    let Some(rule) = rules
        .iter()
        .filter(|rule| url.starts_with(&rule.instead_of))
        .max_by_key(|rule| rule.instead_of.len())
    else {
        return url.to_string();
    };
    format!("{}{}", rule.base, &url[rule.instead_of.len()..])
}

fn read_user_git_config_contents(repo_root: &Path, git_dir: &Path) -> Vec<String> {
    let mut visited = HashSet::new();
    user_git_config_paths()
        .into_iter()
        .flat_map(|path| read_git_config_chain(&path, repo_root, git_dir, &mut visited, 0))
        .collect()
}

fn user_git_config_paths() -> Vec<PathBuf> {
    if let Some(path) = non_empty_env_path("GIT_CONFIG_GLOBAL") {
        return vec![path];
    }
    let mut paths = Vec::new();
    if let Some(xdg_config_home) = non_empty_env_path("XDG_CONFIG_HOME") {
        paths.push(xdg_config_home.join("git").join("config"));
    } else if let Some(home) = home_dir_from_env() {
        paths.push(home.join(".config").join("git").join("config"));
    }
    if let Some(home) = home_dir_from_env() {
        paths.push(home.join(".gitconfig"));
    }
    paths
}

fn home_dir_from_env() -> Option<PathBuf> {
    non_empty_env_path("HOME").or_else(|| non_empty_env_path("USERPROFILE"))
}

fn non_empty_env_path(key: &str) -> Option<PathBuf> {
    crate::env::var_os(key)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn is_origin_remote_section(section: &str) -> bool {
    section.eq_ignore_ascii_case(r#"remote "origin""#)
        || section.eq_ignore_ascii_case("remote.origin")
}

fn clean_git_config_value(value: &str) -> &str {
    let trimmed = value.trim();
    let trimmed = trimmed
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
        .unwrap_or(trimmed);
    let mut end = trimmed.len();
    for marker in [" #", "\t#", " ;", "\t;"] {
        if let Some(index) = trimmed.find(marker) {
            end = end.min(index);
        }
    }
    trimmed[..end].trim()
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path};

    use crate::{process::scrub_git_env, test_support::open_directory_for_times};

    use super::*;

    /// The approval of outgoing feedback and the project store both rest on
    /// how many repositories a layout root holds right now.
    #[test]
    fn a_child_that_becomes_a_repository_is_listed_at_once() {
        let root = tempfile::tempdir().expect("tempdir");
        let make = |name: &str| {
            let path = root.path().join(name);
            for directory in ["objects", "refs"] {
                fs::create_dir_all(path.join(directory)).expect("directory");
            }
            fs::write(path.join("HEAD"), "ref: refs/heads/main\n").expect("HEAD");
            path
        };
        fs::write(root.path().join("notes.txt"), "plain file").expect("file");
        fs::create_dir(root.path().join("second.git")).expect("plain directory");
        let first = make("first.git");
        assert_eq!(child_bare_repositories(root.path()), vec![first.clone()]);
        assert_eq!(
            repository_common_dir(root.path()),
            Some(canonical_or_owned(&first))
        );
        let second = make("second.git");
        assert_eq!(child_bare_repositories(root.path()), vec![first, second]);
        assert_eq!(repository_common_dir(root.path()), None);
    }

    /// Issue #8121: the paths of a project are derived from its root many times
    /// a second. One look through its folders answers for the next moment, and
    /// a folder that comes or goes is still seen at once.
    #[test]
    fn a_layout_root_is_looked_through_once_for_a_moment() {
        let root = tempfile::tempdir().expect("tempdir");
        let make = |name: &str, origin: &str| {
            let path = root.path().join(name);
            for directory in ["objects", "refs"] {
                fs::create_dir_all(path.join(directory)).expect("directory");
            }
            fs::write(
                path.join("config"),
                format!("[remote \"origin\"]\n\turl = https://example.test/{origin}.git\n"),
            )
            .expect("config");
            fs::write(path.join("HEAD"), "ref: refs/heads/main\n").expect("HEAD");
            path
        };
        let resolve = || {
            LAYOUT_LOOKS.with(|count| count.set(0));
            let resolution = resolve_repo_identity(root.path());
            (resolution, LAYOUT_LOOKS.with(std::cell::Cell::get))
        };
        let change_root_at = |at: SystemTime| {
            open_directory_for_times(root.path())
                .and_then(|directory| directory.set_modified(at))
                .expect("root time");
        };
        assert_eq!(resolve(), (RepoIdentityResolution::NotFound, 1));
        let first = make("first.git", "one");
        fs::create_dir(root.path().join("work")).expect("plain directory");
        change_root_at(SystemTime::now() - Duration::from_secs(60));
        let (found, looks) = resolve();
        assert!(matches!(found, RepoIdentityResolution::Resolved(_)));
        assert_eq!(looks, 1);
        assert_eq!(resolve(), (found.clone(), 0));

        let second = make("second.git", "two");
        let (both, looks) = resolve();
        assert!(matches!(both, RepoIdentityResolution::Ambiguous(_)));
        assert_eq!(looks, 1);
        fs::remove_dir_all(second).expect("remove");
        assert_eq!(resolve().0, found);
        fs::write(
            first.join("config"),
            "[remote \"origin\"]\n\turl = https://example.test/moved.git\n",
        )
        .expect("config");
        assert_ne!(resolve().0, found, "a changed origin is another identity");
        fs::remove_file(first.join("HEAD")).expect("remove");
        assert_eq!(resolve().0, RepoIdentityResolution::NotFound);
    }

    /// Two folders made within one tick of the clock leave the same time on the
    /// root, so a look at a root that only just changed answers for itself only.
    #[test]
    fn a_second_repository_made_in_the_same_clock_tick_is_seen_at_once() {
        let root = tempfile::tempdir().expect("tempdir");
        let tick = SystemTime::now() + Duration::from_secs(60);
        let make = |name: &str| {
            let path = root.path().join(name);
            for directory in ["objects", "refs"] {
                fs::create_dir_all(path.join(directory)).expect("directory");
            }
            fs::write(
                path.join("config"),
                format!("[remote \"origin\"]\n\turl = https://example.test/{name}\n"),
            )
            .expect("config");
            fs::write(path.join("HEAD"), "ref: refs/heads/main\n").expect("HEAD");
            open_directory_for_times(root.path())
                .and_then(|directory| directory.set_modified(tick))
                .expect("root time");
        };
        make("first.git");
        assert!(matches!(
            resolve_repo_identity(root.path()),
            RepoIdentityResolution::Resolved(_)
        ));
        make("second.git");
        assert!(matches!(
            resolve_repo_identity(root.path()),
            RepoIdentityResolution::Ambiguous(_)
        ));
    }

    #[test]
    fn git_config_section_headers_may_carry_a_comment() {
        let repo = tempfile::tempdir().expect("tempdir");
        let mut init = crate::process::hidden_command("git");
        init.args(["init", "--quiet"]).current_dir(repo.path());
        scrub_git_env(&mut init);
        assert!(init.status().expect("git init").success());
        let config = repo.path().join(".git/config");
        let mut text = fs::read_to_string(&config).expect("config");
        text.push_str(concat!(
            "[url \"https://example.invalid/\"] ; short]cut\n\tinsteadOf = ex:\n",
            "[remote \"origin\"] # the [main] one\n\turl = ex:acme/commented.git\n",
        ));
        fs::write(&config, text).expect("write config");

        assert_eq!(
            configured_origin_url(repo.path()).as_deref(),
            Some("https://example.invalid/acme/commented.git")
        );
        assert_eq!(
            git_config_section("[branch \"a]b\"]"),
            Some("branch \"a]b\"")
        );
        assert_eq!(git_config_section("[core] bare = true"), None);
    }

    #[test]
    fn only_a_registered_worktree_with_its_location_gone_is_offline() {
        let root = tempfile::tempdir().expect("tempdir");
        let root = dunce::canonicalize(root.path()).expect("canonical root");
        let repo = root.join("repo");
        let volume = root.join("volume");
        fs::create_dir_all(&repo).expect("repo");
        let git = |args: &[&str]| {
            let mut command = crate::process::hidden_command("git");
            command
                .args([
                    "-c",
                    "user.name=gwt",
                    "-c",
                    "user.email=gwt@example.invalid",
                ])
                .args(args)
                .current_dir(&repo);
            scrub_git_env(&mut command);
            assert!(command.status().expect("git").success(), "git {args:?}");
        };
        git(&["init", "--quiet"]);
        git(&["commit", "--quiet", "--allow-empty", "-m", "init"]);
        let worktree = volume.join("feature");
        git(&[
            "worktree",
            "add",
            "--quiet",
            "--detach",
            worktree.to_str().expect("utf-8 path"),
        ]);
        assert!(!linked_worktree_is_offline(&repo, &worktree), "present");

        let detached = root.join("detached");
        fs::rename(&volume, &detached).expect("detach the volume");
        assert!(linked_worktree_is_offline(&repo, &worktree), "volume gone");
        assert!(
            !linked_worktree_is_offline(&repo, &volume.join("never-registered")),
            "an unregistered path is not a worktree"
        );

        fs::rename(&detached, &volume).expect("attach the volume");
        fs::remove_dir_all(&worktree).expect("delete the worktree");
        assert!(!linked_worktree_is_offline(&repo, &worktree), "deleted");
    }

    #[test]
    fn git_config_sections_with_non_ascii_names_are_read() {
        // The names place byte 9 inside a character.
        for section in ["branch \"機能\"", "branch \"é\"", "includé", "機能"] {
            assert_eq!(
                include_if_condition_from_section(section),
                None,
                "{section}"
            );
        }
        assert_eq!(
            include_if_condition_from_section("IncludeIf \"gitdir:~/仕事/\"").as_deref(),
            Some("gitdir:~/仕事/")
        );
    }

    #[test]
    fn normalizes_https_https_form() {
        assert_eq!(
            normalize_origin_url("https://github.com/Akiojin/gwt.git"),
            "github.com/akiojin/gwt"
        );
    }

    #[test]
    fn normalizes_ssh_shorthand() {
        assert_eq!(
            normalize_origin_url("git@github.com:akiojin/gwt.git"),
            "github.com/akiojin/gwt"
        );
    }

    #[test]
    fn normalizes_ssh_protocol_form() {
        assert_eq!(
            normalize_origin_url("ssh://git@github.com:22/akiojin/gwt.git"),
            "github.com/akiojin/gwt"
        );
    }

    #[test]
    fn https_and_ssh_yield_same_hash() {
        let a = compute_repo_hash("https://github.com/akiojin/gwt.git");
        let b = compute_repo_hash("git@github.com:akiojin/gwt.git");
        assert_eq!(a.as_str(), b.as_str());
    }

    #[test]
    fn hash_is_16_lowercase_hex_chars() {
        let h = compute_repo_hash("https://github.com/akiojin/gwt.git");
        assert_eq!(h.as_str().len(), 16);
        assert!(h
            .as_str()
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
    }

    /// Issue #4535 AC-1: a parsed ProjectKey is joined onto `~/.gwt/projects/`,
    /// so every traversal-shaped spelling has to be refused before it can name
    /// a directory outside the project store.
    #[test]
    fn project_key_parse_rejects_traversal_like_values() {
        for value in [
            "..",
            ".",
            "../../etc/pa",
            "..f0f0f0f0f0f0f0",
            "a/../b0b0b0b0b0b0",
            "0123456789abcd/.",
            "0123456789abc..",
            r"..\windows\syst",
            "~/0123456789abc",
        ] {
            assert!(
                RepoHash::parse(value).is_err(),
                "traversal-like project key {value:?} must be refused"
            );
        }
    }

    #[test]
    fn project_key_parse_rejects_non_canonical_hash_spellings() {
        use ProjectKeyParseError::*;

        assert_eq!(RepoHash::parse(""), Err(Empty));
        // Uppercase would route the same repository to a second store on a
        // case-sensitive filesystem.
        assert!(matches!(
            RepoHash::parse("0123456789ABCDEF"),
            Err(InvalidCharacter { .. })
        ));
        assert!(matches!(
            RepoHash::parse(" 0123456789abcde"),
            Err(InvalidCharacter { found: ' ' })
        ));
        assert_eq!(
            RepoHash::parse("0123456789abcde"),
            Err(InvalidLength { actual: 15 })
        );
        assert_eq!(
            RepoHash::parse("0123456789abcdef0"),
            Err(InvalidLength { actual: 17 })
        );
    }

    /// The parse is the inverse of [`compute_repo_hash`]: every value the
    /// hasher emits must round-trip, and `FromStr` must agree with `parse`.
    #[test]
    fn project_key_parse_round_trips_a_computed_hash() {
        let computed = compute_repo_hash("https://github.com/akiojin/gwt.git");

        let parsed: ProjectKey = RepoHash::parse(computed.as_str()).expect("computed hash parses");
        assert_eq!(parsed, computed);
        assert_eq!(
            computed.as_str().parse::<RepoHash>().expect("FromStr"),
            computed
        );
    }

    #[test]
    fn detect_repo_hash_reads_origin_remote() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        init_git_repo(&repo);
        add_origin(&repo, "git@github.com:example/project.git");

        let actual = detect_repo_hash(&repo).expect("repo hash");

        assert_eq!(
            actual.as_str(),
            compute_repo_hash("https://github.com/example/project.git").as_str()
        );
    }

    /// project-data-directory FR-034 (AC-022).
    #[test]
    fn a_key_kept_from_before_the_origin_goes_on_and_a_broken_one_does_not_count() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        init_git_repo(&repo);
        let set = |args: &[&str]| {
            let run = crate::process::hidden_command("git")
                .args(args)
                .current_dir(&repo)
                .status()
                .unwrap();
            assert!(run.success());
        };
        let before = compute_path_hash(&repo);
        let origin = "https://github.com/example/kept.git";
        let keep = |value: &str| set(&["config", KEPT_KEY_SETTING, value]);
        keep(&kept_key(&before, origin));
        assert_eq!(detect_repo_hash(&repo), None, "only an origin asks for it");
        add_origin(&repo, origin);
        assert_eq!(detect_repo_hash(&repo), Some(before.clone()));
        assert_eq!(configured_origin_url(&repo).as_deref(), Some(origin));
        assert_eq!(origin_hash(&repo), Some(compute_repo_hash(origin)));

        let alias = "url.git@github.com-mine:.insteadOf";
        set(&["config", alias, "https://github.com/"]);
        assert_eq!(detect_repo_hash(&repo), Some(before));
        set(&["config", "--unset", alias]);

        // A copy that goes to another place is another project.
        let other = "https://github.com/example/other.git";
        set(&["remote", "set-url", "origin", other]);
        assert_eq!(detect_repo_hash(&repo), Some(compute_repo_hash(other)));
        set(&["remote", "set-url", "origin", origin]);
        keep(&format!("../../elsewhere {}", compute_repo_hash(origin)));
        assert_eq!(detect_repo_hash(&repo), Some(compute_repo_hash(origin)));
    }

    #[test]
    fn detect_repo_hash_reads_origin_remote_from_config() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        fs::create_dir_all(repo.join(".git")).unwrap();
        fs::write(
            repo.join(".git/config"),
            r#"
[core]
    repositoryformatversion = 0
[remote "origin"]
    url = https://github.com/example/config-only.git
    fetch = +refs/heads/*:refs/remotes/origin/*
"#,
        )
        .unwrap();

        let actual = detect_repo_hash(&repo).expect("repo hash");

        assert_eq!(
            actual.as_str(),
            compute_repo_hash("https://github.com/example/config-only.git").as_str()
        );
    }

    #[test]
    fn detect_repo_hash_ignores_plain_directory_with_config_file() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("config"),
            r#"
[remote "origin"]
    url = https://github.com/example/not-a-repo.git
"#,
        )
        .unwrap();

        assert_eq!(detect_repo_hash(dir.path()), None);
    }

    #[test]
    fn detect_repo_hash_applies_local_url_instead_of_rewrite() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        fs::create_dir_all(repo.join(".git")).unwrap();
        fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(
            repo.join(".git/config"),
            r#"
[url "git@github.com:"]
    insteadOf = gh:
[remote "origin"]
    url = gh:example/rewrite.git
    fetch = +refs/heads/*:refs/remotes/origin/*
"#,
        )
        .unwrap();

        let actual = detect_repo_hash(&repo).expect("repo hash");

        assert_eq!(
            actual.as_str(),
            compute_repo_hash("git@github.com:example/rewrite.git").as_str()
        );
    }

    #[test]
    fn detect_repo_hash_applies_url_rewrite_from_included_config() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        fs::create_dir_all(repo.join(".git")).unwrap();
        fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(
            repo.join(".git/config"),
            r#"
[include]
    path = rewrites.inc
[remote "origin"]
    url = gh:example/included.git
    fetch = +refs/heads/*:refs/remotes/origin/*
"#,
        )
        .unwrap();
        fs::write(
            repo.join(".git/rewrites.inc"),
            r#"
[url "git@github.com:"]
    insteadOf = gh:
"#,
        )
        .unwrap();

        let github = compute_repo_hash("git@github.com:example/included.git");
        let changed = compute_repo_hash("git@gitlab.example.com:example/included.git");
        with_repo_identity_memo(|memo| {
            let identity = detect_repo_identity(&repo).expect("repo identity");
            assert_eq!(identity.hash, github);
            assert!(memo.dependencies_unchanged());

            fs::write(
                repo.join(".git/rewrites.inc"),
                "[url \"git@gitlab.example.com:\"]\n    insteadOf = gh:\n",
            )
            .unwrap();
            assert_eq!(detect_repo_hash(&repo), Some(github));
            assert!(!memo.dependencies_unchanged());
        });
        assert_eq!(detect_repo_hash(&repo), Some(changed));
    }

    /// Issue #8121: periodic work resolves the same paths again and again.
    /// A path whose inputs stand is not read and parsed a second time.
    #[test]
    fn an_unchanged_path_is_resolved_once_until_an_input_changes() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        fs::create_dir_all(repo.join(".git")).unwrap();
        fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        let origin = |url: &str| {
            fs::write(
                repo.join(".git/config"),
                format!("[remote \"origin\"]\n    url = {url}\n"),
            )
            .unwrap();
        };
        let resolutions = || CANDIDATE_RESOLUTIONS.with(std::cell::Cell::get);
        let start = resolutions();

        origin("git@github.com:example/first.git");
        let first = compute_repo_hash("git@github.com:example/first.git");
        assert_eq!(detect_repo_hash(&repo), Some(first.clone()));
        assert_eq!(detect_repo_hash(&repo), Some(first));
        assert_eq!(resolutions() - start, 1);

        origin("git@github.com:example/second-one.git");
        let second = compute_repo_hash("git@github.com:example/second-one.git");
        assert_eq!(detect_repo_hash(&repo), Some(second));
        assert_eq!(resolutions() - start, 2);

        // "Not a repository" is an answer too, until the path becomes one.
        let plain = dir.path().join("plain");
        fs::create_dir_all(&plain).unwrap();
        assert_eq!(detect_repo_hash(&plain), None);
        assert_eq!(detect_repo_hash(&plain), None);
        assert_eq!(resolutions() - start, 3);
        fs::create_dir_all(plain.join(".git")).unwrap();
        fs::write(plain.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(
            plain.join(".git/config"),
            "[remote \"origin\"]\n    url = git@github.com:example/third.git\n",
        )
        .unwrap();
        assert_eq!(
            detect_repo_hash(&plain),
            Some(compute_repo_hash("git@github.com:example/third.git"))
        );

        // An edit of the same length whose time was set back is one as well.
        #[cfg(unix)]
        {
            let config = repo.join(".git/config");
            let modified = fs::metadata(&config).unwrap().modified().unwrap();
            origin("git@github.com:example/second-two.git");
            fs::File::options()
                .write(true)
                .open(&config)
                .unwrap()
                .set_modified(modified)
                .unwrap();
            let edited = compute_repo_hash("git@github.com:example/second-two.git");
            assert_eq!(detect_repo_hash(&repo), Some(edited));
        }

        // An enclosing scope reads nothing again either, and still knows the
        // inputs its answer depends on.
        with_repo_identity_memo(|memo| {
            let before = resolutions();
            assert!(detect_repo_hash(&repo).is_some());
            assert_eq!(resolutions(), before);
            assert!(memo.dependencies_unchanged());
            origin("git@github.com:example/fourth.git");
            assert!(!memo.dependencies_unchanged());
        });
    }

    /// Issue #8631: making a branch changes the configuration that hundreds of
    /// worktrees share.
    #[test]
    fn one_scope_reads_the_configuration_of_many_worktrees_once() {
        let dir = tempfile::tempdir().unwrap();
        let _home = crate::test_support::ScopedEnvOverride::set("HOME", dir.path());
        let _xdg = crate::test_support::ScopedEnvOverride::unset("XDG_CONFIG_HOME");
        let _global = crate::test_support::ScopedEnvOverride::unset("GIT_CONFIG_GLOBAL");
        let common = dir.path().join("repo.git");
        let worktrees = ["one", "two", "three"].map(|name| {
            let git_dir = common.join("worktrees").join(name);
            fs::create_dir_all(&git_dir).unwrap();
            fs::write(git_dir.join("commondir"), "../..\n").unwrap();
            let worktree = dir.path().join(name);
            fs::create_dir_all(&worktree).unwrap();
            let link = format!("gitdir: {}\n", git_dir.display());
            fs::write(worktree.join(".git"), link).unwrap();
            worktree
        });
        let plain = "[branch \"includes\"]\n    merge = x\n[remote \"origin\"]\n    url = gh:example/a.git\n";
        let github = "[url \"git@github.com:\"]\n    insteadOf = gh:\n";
        let two_only = format!(
            "[includeIf \"gitdir:{}/worktrees/two\"]\n    path = two.inc\n",
            common.display()
        );
        fs::write(dir.path().join("two.inc"), github).unwrap();
        fs::write(common.join("two.inc"), github).unwrap();
        let hash = |url: &str| Some(compute_repo_hash(url));
        let (here, there) = (
            hash("git@github.com:example/a.git"),
            hash("gh:example/a.git"),
        );
        let ask = |local: &str, user: &str| {
            fs::write(common.join("config"), local).unwrap();
            fs::write(dir.path().join(".gitconfig"), user).unwrap();
            let before = CONFIG_READS.with(std::cell::Cell::get);
            let found = with_repo_identity_memo(|memo| {
                let found = worktrees.each_ref().map(|path| detect_repo_hash(path));
                assert!(memo.dependencies_unchanged());
                fs::write(common.join("config"), format!("{local}\n# more\n")).unwrap();
                assert!(!memo.dependencies_unchanged());
                found
            });
            (found, CONFIG_READS.with(std::cell::Cell::get) - before)
        };

        let all_here = [here.clone(), here.clone(), here.clone()];
        assert_eq!(ask(plain, github), (all_here.clone(), 1));
        assert_eq!(ask(&format!("{plain}{github}"), ""), (all_here, 1));
        assert_eq!(
            ask("[core]\n    bare = true\n", ""),
            ([None, None, None], 1)
        );

        // What is included for one of them does not hold for the others.
        let two_differs = [there.clone(), here, there];
        assert_eq!(ask(plain, &two_only), (two_differs.clone(), 3));
        assert_eq!(ask(&format!("{plain}{two_only}"), ""), (two_differs, 3));
    }

    /// A file that changes while the worktrees are asked is read again.
    #[test]
    fn a_shared_configuration_that_changed_in_between_is_read_again() {
        let dir = tempfile::tempdir().unwrap();
        let common = dir.path().join("repo.git");
        let repo = |name: &str| {
            let git_dir = common.join("worktrees").join(name);
            fs::create_dir_all(&git_dir).unwrap();
            fs::write(git_dir.join("commondir"), "../..\n").unwrap();
            let worktree = dir.path().join(name);
            fs::create_dir_all(&worktree).unwrap();
            let link = format!("gitdir: {}\n", git_dir.display());
            fs::write(worktree.join(".git"), link).unwrap();
            worktree
        };
        let (one, two) = (repo("one"), repo("two"));
        let origin = |url: &str| {
            let config = format!("[remote \"origin\"]\n    url = {url}\n");
            fs::write(common.join("config"), config).unwrap();
        };
        let (first, longer) = (
            "git@github.com:example/a.git",
            "git@github.com:example/longer.git",
        );
        with_repo_identity_memo(|memo| {
            origin(first);
            assert_eq!(detect_repo_hash(&one), Some(compute_repo_hash(first)));
            origin(longer);
            assert_eq!(detect_repo_hash(&two), Some(compute_repo_hash(longer)));
            assert!(!memo.dependencies_unchanged());
        });
    }

    #[test]
    fn detect_repo_hash_preserves_include_insertion_order_for_origin_url() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        fs::create_dir_all(repo.join(".git")).unwrap();
        fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(
            repo.join(".git/config"),
            r#"
[include]
    path = included-origin.inc
[remote "origin"]
    url = https://github.com/example/local.git
    fetch = +refs/heads/*:refs/remotes/origin/*
"#,
        )
        .unwrap();
        fs::write(
            repo.join(".git/included-origin.inc"),
            r#"
[remote "origin"]
    url = https://github.com/example/included.git
    fetch = +refs/heads/*:refs/remotes/origin/*
"#,
        )
        .unwrap();

        let actual = detect_repo_hash(&repo).expect("repo hash");

        assert_eq!(
            actual.as_str(),
            compute_repo_hash("https://github.com/example/local.git").as_str()
        );
    }

    #[test]
    fn detect_repo_hash_applies_url_rewrite_from_matching_include_if_config() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        let git_dir = repo.join(".git");
        fs::create_dir_all(&git_dir).unwrap();
        fs::write(git_dir.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        let git_dir_pattern = format!("{}/", git_dir.display());
        fs::write(
            git_dir.join("config"),
            format!(
                r#"
[includeIf "gitdir:{git_dir_pattern}"]
    path = conditional.inc
[remote "origin"]
    url = gh:example/conditional.git
    fetch = +refs/heads/*:refs/remotes/origin/*
"#
            ),
        )
        .unwrap();
        fs::write(
            git_dir.join("conditional.inc"),
            r#"
[url "git@github.com:"]
    insteadOf = gh:
"#,
        )
        .unwrap();

        let actual = detect_repo_hash(&repo).expect("repo hash");

        assert_eq!(
            actual.as_str(),
            compute_repo_hash("git@github.com:example/conditional.git").as_str()
        );
    }

    #[test]
    fn detect_repo_hash_returns_same_hash_for_linked_worktree() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        let wt = dir.path().join("wt-feature");
        init_git_repo(&repo);
        add_origin(&repo, "https://github.com/example/project.git");
        commit_file(&repo, "README.md", "# repo\n");

        let mut wt_cmd = crate::process::hidden_command("git");
        wt_cmd
            .args([
                "worktree",
                "add",
                "-b",
                "feature/shared",
                wt.to_str().unwrap(),
            ])
            .current_dir(&repo);
        scrub_git_env(&mut wt_cmd);
        let output = wt_cmd.output().expect("git worktree add");
        assert!(
            output.status.success(),
            "git worktree add failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let repo_hash = detect_repo_hash(&repo).expect("repo hash");
        let wt_hash = detect_repo_hash(&wt).expect("worktree hash");
        assert_eq!(repo_hash.as_str(), wt_hash.as_str());
    }

    /// Issue #3607 AC-1: PM uniqueness keys on the repository, and the two
    /// stores a scope split produces both hold `pm/worktree` linked worktrees
    /// of the *same* repository. Those must be recognised as one repository
    /// even though their store hashes differ.
    #[test]
    fn repository_common_dir_is_shared_by_main_worktree_and_linked_worktrees() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        init_git_repo(&repo);
        commit_file(&repo, "README.md", "# repo\n");

        let first = dir.path().join("store-a-pm");
        let second = dir.path().join("store-b-pm");
        add_worktree(&repo, "pm/a", &first);
        add_worktree(&repo, "pm/b", &second);

        let expected = repository_common_dir(&repo).expect("main worktree common dir");
        assert_eq!(
            repository_common_dir(&first).as_ref(),
            Some(&expected),
            "a linked worktree must resolve to the repository's common dir"
        );
        assert_eq!(repository_common_dir(&second).as_ref(), Some(&expected));
        assert!(same_repository(&first, &second));
        assert!(same_repository(&first, &repo));
    }

    /// The layout root that split the store in #3466 has no `.git` of its own,
    /// so it must resolve through its nested bare repository to the same
    /// common dir its worktrees use.
    #[test]
    fn repository_common_dir_resolves_a_nested_bare_layout_root() {
        let dir = tempfile::tempdir().unwrap();
        let layout_root = dir.path().join("layout");
        fs::create_dir_all(&layout_root).unwrap();
        let bare = layout_root.join("project.git");
        init_bare_git_repo(&bare);

        let worktree = layout_root.join("work");
        add_worktree(&bare, "feature/one", &worktree);

        let from_root = repository_common_dir(&layout_root).expect("layout root common dir");
        let from_worktree = repository_common_dir(&worktree).expect("worktree common dir");
        assert_eq!(
            from_root, from_worktree,
            "the layout root and its worktree are one repository"
        );
        assert!(same_repository(&layout_root, &worktree));
    }

    #[test]
    fn repository_common_dir_separates_unrelated_repositories() {
        let dir = tempfile::tempdir().unwrap();
        let left = dir.path().join("left");
        let right = dir.path().join("right");
        init_git_repo(&left);
        init_git_repo(&right);

        assert_ne!(
            repository_common_dir(&left),
            repository_common_dir(&right),
            "unrelated repositories must not share an identity"
        );
        assert!(!same_repository(&left, &right));
    }

    /// A singleton gate must fail closed: two paths that are not repositories
    /// are not thereby "the same repository".
    #[test]
    fn repository_common_dir_is_none_outside_a_repository() {
        let dir = tempfile::tempdir().unwrap();
        let plain = dir.path().join("plain");
        fs::create_dir_all(&plain).unwrap();
        let other = dir.path().join("other");
        fs::create_dir_all(&other).unwrap();

        assert_eq!(repository_common_dir(&plain), None);
        assert!(!same_repository(&plain, &other));
    }

    #[test]
    fn compute_path_hash_is_deterministic_for_same_path() {
        let dir = tempfile::tempdir().unwrap();
        let a = compute_path_hash(dir.path());
        let b = compute_path_hash(dir.path());
        assert_eq!(a.as_str(), b.as_str());
    }

    fn init_git_repo(path: &Path) {
        let mut init_cmd = crate::process::hidden_command("git");
        init_cmd.args(["init", path.to_str().unwrap()]);
        scrub_git_env(&mut init_cmd);
        let output = init_cmd.output().expect("git init");
        assert!(output.status.success(), "git init failed");
        init_git_identity(path);
    }

    fn init_git_identity(path: &Path) {
        let mut email_cmd = crate::process::hidden_command("git");
        email_cmd
            .args(["config", "user.email", "test@example.com"])
            .current_dir(path);
        scrub_git_env(&mut email_cmd);
        let email = email_cmd.output().expect("git config user.email");
        assert!(email.status.success(), "git config user.email failed");

        let mut name_cmd = crate::process::hidden_command("git");
        name_cmd
            .args(["config", "user.name", "Test User"])
            .current_dir(path);
        scrub_git_env(&mut name_cmd);
        let name = name_cmd.output().expect("git config user.name");
        assert!(name.status.success(), "git config user.name failed");
    }

    fn init_bare_git_repo(path: &Path) {
        let mut init_cmd = crate::process::hidden_command("git");
        init_cmd.args(["init", "--bare", path.to_str().unwrap()]);
        scrub_git_env(&mut init_cmd);
        let output = init_cmd.output().expect("git init --bare");
        assert!(output.status.success(), "git init --bare failed");

        // A bare repository has no commit to branch from, so seed one through a
        // scratch clone; `git worktree add` needs a resolvable HEAD.
        let scratch = path.parent().expect("parent").join(".seed");
        let mut clone_cmd = crate::process::hidden_command("git");
        clone_cmd.args(["clone", path.to_str().unwrap(), scratch.to_str().unwrap()]);
        scrub_git_env(&mut clone_cmd);
        assert!(
            clone_cmd.output().expect("git clone").status.success(),
            "git clone failed"
        );
        init_git_identity(&scratch);
        commit_file(&scratch, "README.md", "# seed\n");
        let mut push_cmd = crate::process::hidden_command("git");
        push_cmd
            .args(["push", "origin", "HEAD"])
            .current_dir(&scratch);
        scrub_git_env(&mut push_cmd);
        let push = push_cmd.output().expect("git push");
        assert!(
            push.status.success(),
            "git push failed: {}",
            String::from_utf8_lossy(&push.stderr)
        );
        fs::remove_dir_all(&scratch).expect("remove seed clone");
    }

    fn add_worktree(git_root: &Path, branch: &str, target: &Path) {
        let mut cmd = crate::process::hidden_command("git");
        cmd.args(["worktree", "add", "-b", branch, target.to_str().unwrap()])
            .current_dir(git_root);
        scrub_git_env(&mut cmd);
        let output = cmd.output().expect("git worktree add");
        assert!(
            output.status.success(),
            "git worktree add failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn add_origin(path: &Path, url: &str) {
        let mut cmd = crate::process::hidden_command("git");
        cmd.args(["remote", "add", "origin", url]).current_dir(path);
        scrub_git_env(&mut cmd);
        let output = cmd.output().expect("git remote add origin");
        assert!(
            output.status.success(),
            "git remote add origin failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn commit_file(path: &Path, name: &str, body: &str) {
        std::fs::write(path.join(name), body).unwrap();
        let mut add_cmd = crate::process::hidden_command("git");
        add_cmd.args(["add", name]).current_dir(path);
        scrub_git_env(&mut add_cmd);
        let add = add_cmd.output().expect("git add");
        assert!(add.status.success(), "git add failed");

        let mut commit_cmd = crate::process::hidden_command("git");
        commit_cmd.args(["commit", "-m", "init"]).current_dir(path);
        scrub_git_env(&mut commit_cmd);
        let commit = commit_cmd.output().expect("git commit");
        assert!(
            commit.status.success(),
            "git commit failed: {}",
            String::from_utf8_lossy(&commit.stderr)
        );
    }
}
