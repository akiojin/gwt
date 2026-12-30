//! Short sealed letters between computers, in refs of a repository both can
//! write to.
//!
//! A letter stands in the message of a commit without files or parents, under
//! a ref that is neither a branch nor a tag: it starts no workflow and shows
//! up in no list, and its ref is removed once it was read. Whoever can write
//! to the repository can put one there or take one away, so a letter counts
//! only for what its seal proves.

use std::path::PathBuf;

use base64::{engine::general_purpose::STANDARD, Engine as _};

use super::{GitMailbox, LinkError};
use crate::sharing::MachineId;

const PREFIX: &str = "refs/gwt/direct/";
const FETCHED: &str = "refs/copies/letter";

pub struct LetterBox(GitMailbox);

/// A letter that is there and was not read yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Waiting {
    pub name: String,
    commit: String,
}

impl LetterBox {
    /// `root` belongs to the box alone. Nothing is created before use.
    pub fn new(root: impl Into<PathBuf>, remote: &str) -> Self {
        // Refs name both computers here, so the mailbox needs no identity.
        Self(GitMailbox::new(root, remote, MachineId::generate()))
    }

    /// Forget everything that was read or written here. Letters that wait in
    /// the repository stay there.
    pub fn empty(&self) -> Result<(), LinkError> {
        let _lock = self.0.lock()?;
        std::fs::remove_dir_all(self.0.repository()).map_err(super::local)
    }

    /// Put a letter there, in place of the one before.
    pub fn put(&self, name: &str, letter: &[u8]) -> Result<(), LinkError> {
        let target = reference(name)?;
        let _lock = self.0.lock()?;
        let nothing = self.0.git(&["mktree"], b"")?;
        let text = STANDARD.encode(letter);
        let commit = self
            .0
            .git(&["commit-tree", &nothing, "-F", "-"], text.as_bytes())?;
        self.push(&format!("+{commit}:{target}"))
    }

    pub fn remove(&self, name: &str) -> Result<(), LinkError> {
        let target = reference(name)?;
        let _lock = self.0.lock()?;
        self.push(&format!(":{target}"))
    }

    fn push(&self, change: &str) -> Result<(), LinkError> {
        let remote = &self.0.remote;
        self.0
            .remote_git(&["push", "--quiet", "--no-verify", remote, change])
            .map(drop)
    }

    /// Which of `names` are there. Nothing else is asked for.
    pub fn look(&self, names: &[String]) -> Result<Vec<Waiting>, LinkError> {
        if names.is_empty() {
            return Ok(Vec::new());
        }
        let references = names
            .iter()
            .map(|name| reference(name))
            .collect::<Result<Vec<_>, _>>()?;
        let mut args = vec!["ls-remote", "--quiet", &self.0.remote];
        args.extend(references.iter().map(String::as_str));
        let _lock = self.0.lock()?;
        let listed = self.0.remote_git(&args)?;
        Ok(listed
            .lines()
            .filter_map(|line| {
                let (commit, found) = line.split_once('\t')?;
                let name = found.strip_prefix(PREFIX)?;
                names.iter().any(|known| known == name).then(|| Waiting {
                    name: name.into(),
                    commit: commit.into(),
                })
            })
            .collect())
    }

    /// Read a letter of exactly `bytes`. `None` for anything else, of which
    /// only the first object is ever asked for.
    pub fn read(&self, waiting: &Waiting, bytes: usize) -> Result<Option<Vec<u8>>, LinkError> {
        let source = reference(&waiting.name)?;
        let _lock = self.0.lock()?;
        self.0.remote_git(&[
            "fetch",
            "--quiet",
            "--no-tags",
            "--no-write-fetch-head",
            "--no-recurse-submodules",
            "--depth=1",
            "--filter=tree:0",
            &self.0.remote,
            &format!("+{source}:{FETCHED}"),
        ])?;
        let kind = self.0.git(&["cat-file", "-t", FETCHED], b"")?;
        let length = self.0.git(&["cat-file", "-s", FETCHED], b"")?;
        let encoded = bytes.div_ceil(3) * 4;
        // What git itself writes into a commit is far shorter than this.
        let fits = length
            .parse()
            .is_ok_and(|length: usize| (encoded..encoded + 1024).contains(&length));
        let letter = if kind == "commit" && fits {
            let object = self.0.git(&["cat-file", "commit", FETCHED], b"")?;
            object
                .split_once("\n\n")
                .and_then(|(_, text)| STANDARD.decode(text.trim_end()).ok())
                .filter(|letter| letter.len() == bytes)
        } else {
            None
        };
        self.0.git(&["update-ref", "-d", FETCHED], b"")?;
        Ok(letter)
    }
}

/// Names are made of the numbers of two keys and a word.
fn reference(name: &str) -> Result<String, LinkError> {
    let is_part = |part: &str| {
        !part.is_empty()
            && part.len() <= 64
            && part
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
    };
    if name.split('/').count() == 3 && name.split('/').all(is_part) {
        Ok(format!("{PREFIX}{name}"))
    } else {
        Err(LinkError::Unusable("not the name of a letter".into()))
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::test_support::fixture_git_command;

    struct Fixture {
        directory: tempfile::TempDir,
        remote: String,
    }

    impl Fixture {
        fn new() -> Self {
            let directory = tempfile::tempdir().unwrap();
            let remote = directory.path().join("remote.git");
            std::fs::create_dir_all(&remote).unwrap();
            let fixture = Self {
                remote: remote.to_string_lossy().into_owned(),
                directory,
            };
            fixture.git(&["init", "--bare", "--quiet", "."]);
            // As GitHub does.
            fixture.git(&["config", "uploadpack.allowFilter", "true"]);
            fixture
        }

        fn git(&self, args: &[&str]) -> String {
            let output = fixture_git_command(Path::new(&self.remote))
                .args(["-c", "user.name=x", "-c", "user.email=x@example.com"])
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            String::from_utf8(output.stdout).unwrap().trim().to_string()
        }

        fn computer(&self, name: &str) -> LetterBox {
            LetterBox::new(self.directory.path().join(name), &self.remote)
        }
    }

    fn name(to: &str) -> String {
        format!("{}/{}/call", to.repeat(64), "f".repeat(64))
    }

    #[test]
    fn a_letter_goes_to_the_other_computer_and_leaves_no_ref() {
        let fixture = Fixture::new();
        let (here, there) = (fixture.computer("here"), fixture.computer("there"));
        let names = [name("a"), name("b")];
        assert_eq!(there.look(&names).unwrap(), []);

        here.put(&names[0], b"first").unwrap();
        let first = there.look(&names).unwrap();
        here.put(&names[0], b"other").unwrap();
        let [waiting] = &there.look(&names).unwrap()[..] else {
            panic!("one letter");
        };
        assert_eq!(waiting.name, names[0]);
        assert_ne!(*waiting, first[0], "a new letter looks new");
        assert_eq!(there.read(waiting, 5).unwrap().unwrap(), b"other");
        assert_eq!(fixture.git(&["branch", "--list"]), "");

        there.remove(&names[0]).unwrap();
        assert_eq!(there.look(&names).unwrap(), []);
        assert_eq!(fixture.git(&["for-each-ref"]), "");
    }

    #[test]
    fn what_is_no_letter_of_this_length_is_not_read() {
        let fixture = Fixture::new();
        let (here, there) = (fixture.computer("here"), fixture.computer("there"));
        let names = [name("a")];
        let read = || {
            let waiting = there.look(&names).unwrap();
            there.read(&waiting[0], 60).unwrap()
        };
        for length in [0, 59, 61, 5_000] {
            here.put(&names[0], &vec![7; length]).unwrap();
            assert_eq!(read(), None, "{length}");
        }
        // A file and a message that is no letter, put there by hand.
        let target = format!("{PREFIX}{}", names[0]);
        let nothing = fixture.git(&["mktree"]);
        let commit = |text: &str| fixture.git(&["commit-tree", &nothing, "-m", text]);
        fixture.git(&["update-ref", &target, &commit(&"!".repeat(80))]);
        assert_eq!(read(), None);
        let blob = fixture.git(&["hash-object", "-w", "HEAD"]);
        fixture.git(&["update-ref", &target, &blob]);
        assert_eq!(read(), None);

        here.put(&names[0], &[7; 60]).unwrap();
        assert_eq!(read(), Some(vec![7; 60]));
    }

    #[test]
    fn a_name_is_two_numbers_and_a_word() {
        let fixture = Fixture::new();
        let here = fixture.computer("here");
        for wrong in [
            "",
            "a",
            "a/b",
            "a/b/c/d",
            "../b/c",
            "a/*/c",
            "a//c",
            "a/b/C",
            "-a/b/c",
            &format!("{}/b/c", "a".repeat(65)),
        ] {
            assert!(here.put(wrong, b"x").is_err(), "{wrong}");
            assert!(here.remove(wrong).is_err(), "{wrong}");
            assert!(here.look(&[wrong.to_string()]).is_err(), "{wrong}");
        }
    }
}
