//! A [`Link`] over any git remote: one branch per machine, holding only that
//! machine's documents.
//!
//! Each publication replaces the branch with a single parentless commit, so
//! the remote does not grow with every change. A machine pushes only its own
//! branch and only over the commit it pushed before; a second machine with the
//! same identity is therefore noticed instead of overwritten.
//!
//! The branch name is what establishes the sender. Everyone who can push to
//! the remote is trusted with that, which fits the machines of one person and
//! nothing wider.

use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Child, Output, Stdio},
    time::{Duration, Instant, SystemTime},
};

use super::{
    document::{Collected, Document, Link, LinkError, Received, SCHEMA_VERSION, WITHOUT_LINES},
    item::MachineId,
};
use crate::operation_deadline::NamedFileLock;

pub mod letters;

const REMOTE_PREFIX: &str = "refs/heads/machines/";
const COPY_PREFIX: &str = "refs/copies/machines/";
/// The commit this machine's branch is known to hold.
const PUBLISHED: &str = "refs/own/published";
/// The commit of a push whose result was not seen.
const ATTEMPTED: &str = "refs/own/attempted";
/// A remote that says nothing must not hold the mailbox for the other projects.
const REMOTE_LIMIT: Duration = Duration::from_secs(60);
/// The commit says up to which version its machine reads documents. In the
/// documents it would keep an older gwt from reading them.
const SUBJECT: &str = "gwt shared state, reads version ";
/// Far above a project's request list; bounds what is read into memory.
const MAX_DOCUMENT_BYTES: usize = 4 * 1024 * 1024;

pub struct GitMailbox {
    root: PathBuf,
    remote: String,
    me: MachineId,
    reuse_fetch: Duration,
}

impl GitMailbox {
    /// `root` belongs to the mailbox alone. Nothing is created before use.
    pub fn new(root: impl Into<PathBuf>, remote: &str, me: MachineId) -> Self {
        Self {
            root: root.into(),
            remote: remote.into(),
            me,
            reuse_fetch: Duration::ZERO,
        }
    }

    /// Accept a fetch that another project of this machine made this recently.
    /// One fetch brings the documents of every project.
    pub fn reuse_fetch(mut self, age: Duration) -> Self {
        self.reuse_fetch = age;
        self
    }

    /// Ask the remote once, before anything is settled on it.
    pub fn reach(&self) -> Result<(), LinkError> {
        let _lock = self.lock()?;
        self.remote_git(&["ls-remote", &self.remote, REMOTE_PREFIX])
            .map(drop)
    }

    /// Up to which version each of the other machines reads documents, from
    /// what was fetched last. Never touches the network.
    pub fn read_versions(&self) -> Result<BTreeMap<MachineId, u32>, LinkError> {
        let _lock = self.lock()?;
        let listed = self.git(
            &[
                "for-each-ref",
                "--format=%(refname) %(contents:subject)",
                COPY_PREFIX,
            ],
            b"",
        )?;
        Ok(listed
            .lines()
            .filter_map(|line| {
                let (name, subject) = line.split_once(' ').unwrap_or((line, ""));
                let machine = MachineId::try_from(name.strip_prefix(COPY_PREFIX)?.to_string());
                // The versions before this line was written say nothing.
                let reads = subject
                    .strip_prefix(SUBJECT)
                    .and_then(|version| version.parse().ok())
                    .unwrap_or(WITHOUT_LINES);
                Some((machine.ok()?, reads))
            })
            .filter(|(machine, _)| *machine != self.me)
            .collect())
    }

    fn repository(&self) -> PathBuf {
        self.root.join("mailbox.git")
    }

    fn outbox(&self) -> PathBuf {
        self.root.join("outbox")
    }

    fn lock(&self) -> Result<NamedFileLock, LinkError> {
        // Git would read it as an option.
        if self.remote.starts_with('-') {
            return Err(LinkError::Unusable("the remote is not an address".into()));
        }
        fs::create_dir_all(&self.root).map_err(local)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&self.root, fs::Permissions::from_mode(0o700)).map_err(local)?;
        }
        let lock = NamedFileLock::acquire(&self.root.join("mailbox.lock"), "sharing.git_mailbox")
            .map_err(local)?;
        if !self.repository().join("HEAD").is_file() {
            fs::create_dir_all(self.repository()).map_err(local)?;
            self.git(&["init", "--bare", "--quiet", "."], b"")?;
        }
        Ok(lock)
    }

    /// Output is private to the person, so it goes to neither the log nor the
    /// console, unlike other git calls.
    fn run(&self, args: &[&str], stdin: &[u8]) -> io::Result<Output> {
        let (child, written) = self.spawn(args, stdin)?;
        let output = child.wait_with_output()?;
        if output.status.success() {
            written?;
        }
        Ok(output)
    }

    /// A call that talks to the remote and prints little.
    fn run_remote(&self, args: &[&str], limit: Duration) -> io::Result<Output> {
        let (mut child, _) = self.spawn(args, b"")?;
        let started = Instant::now();
        while child.try_wait()?.is_none() {
            if started.elapsed() >= limit {
                let _ = child.kill();
                let _ = child.wait();
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "the remote did not answer in time",
                ));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        child.wait_with_output()
    }

    fn spawn(&self, args: &[&str], stdin: &[u8]) -> io::Result<(Child, io::Result<()>)> {
        let mut command = crate::process::resolved_command(
            crate::process::ProcessPlanRequest::new("git")
                .args(["-c", "gc.auto=0", "-c", "core.hooksPath="])
                .args(args)
                .current_dir(self.repository()),
        )
        .map_err(io::Error::other)?;
        crate::process::scrub_git_env(&mut command);
        command
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GCM_INTERACTIVE", "never")
            .envs([
                ("GIT_AUTHOR_NAME", "gwt"),
                ("GIT_AUTHOR_EMAIL", "gwt@localhost"),
                ("GIT_COMMITTER_NAME", "gwt"),
                ("GIT_COMMITTER_EMAIL", "gwt@localhost"),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn()?;
        let written = child
            .stdin
            .take()
            .map_or(Ok(()), |mut pipe| pipe.write_all(stdin));
        Ok((child, written))
    }

    fn git(&self, args: &[&str], stdin: &[u8]) -> Result<String, LinkError> {
        let output = self.run(args, stdin).map_err(local)?;
        text(args, output).map_err(LinkError::Unusable)
    }

    fn remote_git(&self, args: &[&str]) -> Result<String, LinkError> {
        let output = self
            .run_remote(args, REMOTE_LIMIT)
            .map_err(|error| LinkError::Unreachable(error.to_string()))?;
        text(args, output).map_err(LinkError::Unreachable)
    }

    fn resolve(&self, reference: &str) -> Option<String> {
        self.git(&["rev-parse", "--verify", "--quiet", reference], b"")
            .ok()
    }

    /// One tree entry per project, so publishing one keeps the others.
    fn write_tree(&self) -> Result<String, LinkError> {
        let mut names: Vec<_> = fs::read_dir(self.outbox())
            .map_err(local)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(local)?
            .into_iter()
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter(|name| name.ends_with(".json"))
            .collect();
        names.sort();
        let mut tree = String::new();
        for name in names {
            let bytes = fs::read(self.outbox().join(&name)).map_err(local)?;
            let blob = self.git(&["hash-object", "-w", "--stdin"], &bytes)?;
            tree.push_str(&format!("100644 blob {blob}\t{name}\n"));
        }
        self.git(&["mktree"], tree.as_bytes())
    }

    fn push(&self) -> Result<(), LinkError> {
        let tree = self.write_tree()?;
        let subject = format!("{SUBJECT}{SCHEMA_VERSION}");
        let is_published = || {
            self.resolve(&format!("{PUBLISHED}^{{tree}}")).as_deref() == Some(&tree)
                && self.published_subject().as_ref() == Some(&subject)
        };
        if is_published() {
            return Ok(());
        }
        let branch = format!("{REMOTE_PREFIX}{}", self.me);
        // A push can succeed while its reply is lost. Ask before trying again.
        if let Some(attempted) = self.resolve(ATTEMPTED) {
            let listed = self.remote_git(&["ls-remote", &self.remote, &branch])?;
            if listed.split_whitespace().next() == Some(&attempted) {
                self.git(&["update-ref", PUBLISHED, &attempted], b"")?;
            }
            self.git(&["update-ref", "-d", ATTEMPTED], b"")?;
            if is_published() {
                return Ok(());
            }
        }
        let commit = self.git(&["commit-tree", &tree, "-m", &subject], b"")?;
        self.git(&["update-ref", ATTEMPTED, &commit], b"")?;
        let expected = self.resolve(PUBLISHED).unwrap_or_default();
        let lease = format!("--force-with-lease={branch}:{expected}");
        let target = format!("{commit}:{branch}");
        let output = self
            .run_remote(
                &["push", "--porcelain", &lease, &self.remote, &target],
                REMOTE_LIMIT,
            )
            .map_err(|error| LinkError::Unreachable(error.to_string()))?;
        if output.status.success() {
            self.git(&["update-ref", PUBLISHED, &commit], b"")?;
            self.git(&["update-ref", "-d", ATTEMPTED], b"")?;
            return Ok(());
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        if stdout.contains("stale info") {
            self.git(&["update-ref", "-d", ATTEMPTED], b"")?;
            return Err(LinkError::SameIdentity);
        }
        Err(LinkError::Unreachable(
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ))
    }

    fn published_subject(&self) -> Option<String> {
        let subject = ["for-each-ref", "--format=%(contents:subject)", PUBLISHED];
        self.git(&subject, b"")
            .ok()
            .filter(|subject| !subject.is_empty())
    }

    /// After an update of gwt nothing else may have changed for days, and the
    /// others still take this machine for one that has to be updated.
    fn tell_after_an_update(&self) -> Result<(), LinkError> {
        let current = format!("{SUBJECT}{SCHEMA_VERSION}");
        match self.published_subject() {
            Some(subject) if subject != current && self.outbox().is_dir() => self.push(),
            _ => Ok(()),
        }
    }

    fn fetched_marker(&self) -> PathBuf {
        self.root.join("fetched")
    }

    fn fetch(&self) -> Result<(), LinkError> {
        let last = fs::read_to_string(self.fetched_marker()).ok();
        let recent = last.as_ref() == Some(&self.remote)
            && fs::metadata(self.fetched_marker())
                .and_then(|metadata| metadata.modified())
                .is_ok_and(|at| {
                    SystemTime::now()
                        .duration_since(at)
                        .is_ok_and(|age| age < self.reuse_fetch)
                });
        if recent {
            return Ok(());
        }
        let refspec = format!("+{REMOTE_PREFIX}*:{COPY_PREFIX}*");
        self.remote_git(&[
            "fetch",
            "--quiet",
            "--prune",
            "--no-tags",
            "--no-write-fetch-head",
            &self.remote,
            &refspec,
        ])?;
        if last.is_some_and(|last| last != self.remote) {
            self.start_on_this_remote()?;
        }
        fs::write(self.fetched_marker(), &self.remote).map_err(local)
    }

    /// What was published belongs to the remote used until now. The branch this
    /// machine left on this one, if any, is the one to go on from.
    fn start_on_this_remote(&self) -> Result<(), LinkError> {
        self.git(&["update-ref", "-d", ATTEMPTED], b"")?;
        match self.resolve(&format!("{COPY_PREFIX}{}", self.me)) {
            Some(own) => self.git(&["update-ref", PUBLISHED, &own], b""),
            None => self.git(&["update-ref", "-d", PUBLISHED], b""),
        }
        .map(drop)
    }

    /// `file` of every machine, in one call. `None` where it does not exist.
    fn read_copies(
        &self,
        machines: &[MachineId],
        file: &str,
    ) -> Result<Vec<Option<Vec<u8>>>, LinkError> {
        if machines.is_empty() {
            return Ok(Vec::new());
        }
        let asked: String = machines
            .iter()
            .map(|machine| format!("{COPY_PREFIX}{machine}:{file}\n"))
            .collect();
        let output = self
            .run(&["cat-file", "--batch"], asked.as_bytes())
            .map_err(local)?;
        let mut rest = output.stdout.as_slice();
        let mut contents = Vec::new();
        for _ in machines {
            let unexpected = || LinkError::Unusable("git answered in an unknown form".into());
            let end = rest
                .iter()
                .position(|byte| *byte == b'\n')
                .ok_or_else(unexpected)?;
            let header = String::from_utf8_lossy(&rest[..end]).into_owned();
            rest = &rest[end + 1..];
            if header.ends_with(" missing") {
                contents.push(None);
                continue;
            }
            let size: usize = header
                .rsplit(' ')
                .next()
                .and_then(|size| size.parse().ok())
                .ok_or_else(unexpected)?;
            contents.push(Some(rest.get(..size).ok_or_else(unexpected)?.to_vec()));
            rest = rest.get(size + 1..).ok_or_else(unexpected)?;
        }
        Ok(contents)
    }
}

fn text(args: &[&str], output: Output) -> Result<String, String> {
    if !output.status.success() {
        return Err(format!(
            "git {}: {}",
            args.first().unwrap_or(&""),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .trim_end()
        .to_string())
}

fn decode(bytes: &[u8]) -> Result<Document, String> {
    if bytes.len() > MAX_DOCUMENT_BYTES {
        return Err("the document is too large".into());
    }
    serde_json::from_slice(bytes).map_err(|error| {
        #[derive(serde::Deserialize)]
        struct Head {
            schema_version: u32,
            machine_name: String,
        }
        match serde_json::from_slice::<Head>(bytes) {
            Ok(head) if head.schema_version > SCHEMA_VERSION => format!(
                "{} runs a newer gwt. Update gwt on this computer.",
                head.machine_name
            ),
            _ => format!("the document cannot be read: {error}"),
        }
    })
}

impl Link for GitMailbox {
    fn publish(&self, document: &Document) -> Result<(), LinkError> {
        let file = file_name(&document.project)?;
        let _lock = self.lock()?;
        fs::create_dir_all(self.outbox()).map_err(local)?;
        let body = serde_json::to_string(document).map_err(local)?;
        if body.len() > MAX_DOCUMENT_BYTES {
            return Err(LinkError::Unusable("the document is too large".into()));
        }
        gwt_config::atomic::write_atomic(&self.outbox().join(file), &body).map_err(local)?;
        self.push()
    }

    fn collect(&self, project: &str) -> Result<Collected, LinkError> {
        let file = file_name(project)?;
        let _lock = self.lock()?;
        self.fetch()?;
        self.tell_after_an_update()?;
        let listed = self.git(&["for-each-ref", "--format=%(refname)", COPY_PREFIX], b"")?;
        let machines: Vec<MachineId> = listed
            .lines()
            .filter_map(|name| {
                MachineId::try_from(name.strip_prefix(COPY_PREFIX)?.to_string()).ok()
            })
            .filter(|machine| *machine != self.me)
            .collect();
        let mut collected = Collected::default();
        let contents = self.read_copies(&machines, &file)?;
        for (from, content) in machines.into_iter().zip(contents) {
            match content.as_deref().map(decode) {
                Some(Ok(document)) => collected.documents.push(Received { from, document }),
                Some(Err(reason)) => collected.unreadable.push((from, reason)),
                None => {}
            }
        }
        Ok(collected)
    }
}

/// A project key is a directory name of gwt's own making. Anything that could
/// leave the outbox or the tree is refused.
fn file_name(project: &str) -> Result<String, LinkError> {
    let valid = (1..=128).contains(&project.len())
        && project
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'));
    valid
        .then(|| format!("{project}.json"))
        .ok_or_else(|| LinkError::Unusable("the project has no usable key".into()))
}

fn local(error: impl std::fmt::Display) -> LinkError {
    LinkError::Unusable(error.to_string())
}

/// This installation's identity, created on first use next to the mailbox.
/// Kept in one directory with it: a copy of one is a copy of both.
pub fn machine_id(root: &Path) -> io::Result<MachineId> {
    let path = root.join("machine-id");
    // It is written once and whole, so reading it needs no lock.
    if let Ok(text) = fs::read_to_string(&path) {
        return MachineId::try_from(text.trim().to_string()).map_err(io::Error::other);
    }
    fs::create_dir_all(root)?;
    let _lock = NamedFileLock::acquire(&root.join("machine-id.lock"), "sharing.machine_id")?;
    match fs::read_to_string(&path) {
        Ok(text) => MachineId::try_from(text.trim().to_string()).map_err(io::Error::other),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let id = MachineId::generate();
            gwt_config::atomic::write_atomic(&path, id.as_str()).map_err(io::Error::other)?;
            Ok(id)
        }
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{sharing::document::Purpose, timestamp::UtcTimestamp};

    struct Fixture {
        directory: tempfile::TempDir,
        remote: String,
    }

    impl Fixture {
        fn new() -> Self {
            let directory = tempfile::tempdir().unwrap();
            let remote = directory.path().join("remote.git");
            fs::create_dir_all(&remote).unwrap();
            assert!(crate::test_support::fixture_git_command(&remote)
                .args(["init", "--bare", "--quiet", "."])
                .status()
                .unwrap()
                .success());
            Self {
                remote: remote.to_string_lossy().into_owned(),
                directory,
            }
        }

        fn machine(&self, name: &str) -> GitMailbox {
            let root = self.directory.path().join(name);
            let id = machine_id(&root).unwrap();
            GitMailbox::new(root, &self.remote, id)
        }

        fn remote_git(&self, args: &[&str]) -> String {
            let output = crate::test_support::fixture_git_command(Path::new(&self.remote))
                .args(args)
                .output()
                .unwrap();
            String::from_utf8(output.stdout).unwrap().trim().to_string()
        }
    }

    fn document(mailbox: &GitMailbox, project: &str, name: &str) -> Document {
        Document::new(
            Purpose::OwnMachines,
            project,
            mailbox.me.clone(),
            name,
            UtcTimestamp::UNIX_EPOCH,
        )
    }

    fn names(collected: &Collected) -> Vec<&str> {
        collected
            .documents
            .iter()
            .map(|received| received.document.machine_name.as_str())
            .collect()
    }

    #[test]
    fn machines_see_each_others_latest_document_and_leave_no_history() {
        let fixture = Fixture::new();
        let (a, b) = (fixture.machine("a"), fixture.machine("b"));
        assert_eq!(a.collect("p").unwrap(), Collected::default());
        for name in ["a1", "a2", "a2", "a3"] {
            a.publish(&document(&a, "p", name)).unwrap();
        }
        a.publish(&document(&a, "other", "a-other")).unwrap();
        b.publish(&document(&b, "p", "b1")).unwrap();

        let seen = b.collect("p").unwrap();
        assert_eq!(names(&seen), ["a3"]);
        assert_eq!(seen.documents[0].from, a.me);
        assert_eq!(names(&b.collect("other").unwrap()), ["a-other"]);
        assert_eq!(names(&a.collect("p").unwrap()), ["b1"]);
        let branch = format!("machines/{}", a.me);
        assert_eq!(fixture.remote_git(&["rev-list", "--count", &branch]), "1");
        assert_eq!(machine_id(&a.root).unwrap(), a.me);

        // Projects of one machine share a fetch; a fresh look still sees all.
        let b = b.reuse_fetch(Duration::from_secs(3600));
        a.publish(&document(&a, "p", "a4")).unwrap();
        assert_eq!(names(&b.collect("p").unwrap()), ["a3"]);
        let b = b.reuse_fetch(Duration::ZERO);
        assert_eq!(names(&b.collect("p").unwrap()), ["a4"]);
    }

    #[test]
    fn a_second_machine_with_the_same_identity_is_refused() {
        let fixture = Fixture::new();
        let original = fixture.machine("a");
        let copy_root = fixture.directory.path().join("copy");
        fs::create_dir_all(&copy_root).unwrap();
        fs::copy(
            original.root.join("machine-id"),
            copy_root.join("machine-id"),
        )
        .unwrap();
        let copy = GitMailbox::new(&copy_root, &fixture.remote, machine_id(&copy_root).unwrap());
        original.publish(&document(&original, "p", "one")).unwrap();
        for _ in 0..2 {
            assert_eq!(
                copy.publish(&document(&copy, "p", "two")),
                Err(LinkError::SameIdentity)
            );
        }
        let other = fixture.machine("b");
        assert_eq!(names(&other.collect("p").unwrap()), ["one"]);
        original
            .publish(&document(&original, "p", "three"))
            .unwrap();
    }

    #[test]
    fn another_remote_starts_afresh_and_the_first_one_goes_on() {
        let fixture = Fixture::new();
        let elsewhere = Fixture::new();
        let a = fixture.machine("a");
        a.reach().unwrap();
        a.collect("p").unwrap();
        a.publish(&document(&a, "p", "one")).unwrap();
        let moved = GitMailbox::new(&a.root, &elsewhere.remote, a.me.clone());
        for (link, on, name) in [(&moved, &elsewhere, "two"), (&a, &fixture, "three")] {
            link.collect("p").unwrap();
            link.publish(&document(link, "p", name)).unwrap();
            assert_eq!(names(&on.machine("b").collect("p").unwrap()), [name]);
        }
        let gone = GitMailbox::new(&a.root, "/nowhere/shared.git", a.me.clone());
        assert!(matches!(gone.reach(), Err(LinkError::Unreachable(_))));
    }

    #[test]
    fn an_unseen_push_result_is_looked_up_instead_of_repeated() {
        let fixture = Fixture::new();
        let a = fixture.machine("a");
        a.publish(&document(&a, "p", "one")).unwrap();
        let first = a.resolve(PUBLISHED).unwrap();
        a.publish(&document(&a, "p", "two")).unwrap();
        let second = a.resolve(PUBLISHED).unwrap();
        // As if the process had died between the push and its record.
        a.git(&["update-ref", PUBLISHED, &first], b"").unwrap();
        a.git(&["update-ref", ATTEMPTED, &second], b"").unwrap();
        a.publish(&document(&a, "p", "two")).unwrap();
        assert_eq!(a.resolve(PUBLISHED).unwrap(), second);
        a.publish(&document(&a, "p", "three")).unwrap();
        assert_eq!(
            names(&fixture.machine("b").collect("p").unwrap()),
            ["three"]
        );
    }

    #[test]
    fn each_machine_says_what_it_reads_also_right_after_an_update() {
        let fixture = Fixture::new();
        let (a, b) = (fixture.machine("a"), fixture.machine("b"));
        a.publish(&document(&a, "p", "one")).unwrap();
        // As the versions before wrote it.
        let tree = format!("{PUBLISHED}^{{tree}}");
        let old = a
            .git(&["commit-tree", &tree, "-m", "gwt shared state"], b"")
            .unwrap();
        let branch = format!("{old}:{REMOTE_PREFIX}{}", a.me);
        a.remote_git(&["push", "--force", &a.remote, &branch])
            .unwrap();
        a.git(&["update-ref", PUBLISHED, &old], b"").unwrap();
        b.collect("p").unwrap();
        let reads = |version| BTreeMap::from([(a.me.clone(), version)]);
        assert_eq!(b.read_versions().unwrap(), reads(WITHOUT_LINES));
        // The updated gwt has nothing new to say, and says this once.
        a.collect("p").unwrap();
        let told = a.resolve(PUBLISHED);
        a.collect("p").unwrap();
        assert_eq!(a.resolve(PUBLISHED), told);
        assert_eq!(names(&b.collect("p").unwrap()), ["one"]);
        assert_eq!(b.read_versions().unwrap(), reads(SCHEMA_VERSION));
    }

    #[test]
    fn a_newer_gwt_is_named_with_what_to_do() {
        let mut document = serde_json::json!({
            "schema_version": SCHEMA_VERSION + 1, "machine_name": "mac-mini", "new": 1,
        });
        let read = |document: &serde_json::Value| decode(document.to_string().as_bytes());
        assert_eq!(
            read(&document).unwrap_err(),
            "mac-mini runs a newer gwt. Update gwt on this computer."
        );
        document["schema_version"] = SCHEMA_VERSION.into();
        assert!(read(&document).unwrap_err().contains("cannot be read"));
    }

    #[test]
    fn a_silent_remote_is_given_up() {
        let fixture = Fixture::new();
        let a = fixture.machine("a");
        a.collect("p").unwrap();
        let error = a
            .run_remote(
                &["-c", "alias.silent=!sleep 5", "silent"],
                Duration::from_millis(300),
            )
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(a.collect("p").unwrap().documents.is_empty());
    }

    #[test]
    fn a_remote_that_is_away_or_a_broken_document_does_not_hide_the_rest() {
        let fixture = Fixture::new();
        let (a, b, c) = (
            fixture.machine("a"),
            fixture.machine("b"),
            fixture.machine("c"),
        );
        a.publish(&document(&a, "p", "a")).unwrap();
        fs::create_dir_all(b.outbox()).unwrap();
        b.publish(&document(&b, "p", "b")).unwrap();
        fs::write(b.outbox().join("p.json"), "{").unwrap();
        b.push().unwrap();
        let seen = c.collect("p").unwrap();
        assert_eq!(names(&seen), ["a"]);
        assert_eq!(seen.unreadable.len(), 1);
        assert_eq!(seen.unreadable[0].0, b.me);

        let gone = GitMailbox::new(
            fixture.directory.path().join("gone"),
            &fixture.directory.path().join("nowhere").to_string_lossy(),
            MachineId::generate(),
        );
        assert!(matches!(gone.collect("p"), Err(LinkError::Unreachable(_))));
        assert!(matches!(
            gone.publish(&document(&gone, "p", "x")),
            Err(LinkError::Unreachable(_))
        ));
        let option = GitMailbox::new(&a.root, "--upload-pack=x", a.me.clone());
        assert!(matches!(option.collect("p"), Err(LinkError::Unusable(_))));
        for project in ["", "../p", "a/b", "a b"] {
            assert!(matches!(a.collect(project), Err(LinkError::Unusable(_))));
        }
    }
}
