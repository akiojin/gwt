//! What a public place may learn about this computer and its person.
//!
//! An Issue, a PR and a tracked file are as public as their repository. A
//! claim there has to say which computer holds it, and nobody has to know the
//! computer's name, the name of its account or where the person's folders are.
//! So a computer goes by a random marker, and text loses its private parts.

use std::sync::{LazyLock, OnceLock, PoisonError, RwLock};

use regex::{Captures, Regex};
use sha2::{Digest, Sha256};

use crate::sharing::MachineId;

/// The second part of an owner. The account of the operating system stood here.
const APP: &str = "gwt";
const MARKER_START: &str = "pc-";
const MARKER_DIGITS: usize = 16;

/// The public marker of a computer. It comes from the random id the computer
/// made for itself, so without that id no name leads to it and it leads to no
/// name. The id stays private: it also names the computer in the person's own
/// repository. The name is in it because a copied home folder carries the id to
/// a second computer, which must not take the claims of the first for its own.
pub fn marker(id: &MachineId, computer: &str) -> String {
    let digest = hex::encode(Sha256::digest(format!(
        "gwt public marker\n{id}\n{computer}"
    )));
    format!("{MARKER_START}{}", &digest[..MARKER_DIGITS])
}

/// The owner of a claim. It keeps the three parts every version of gwt reads:
/// what stands before the last colon is the computer, the rest the process.
pub fn owner(marker: &str, pid: u32) -> String {
    format!("{marker}:{APP}:{pid}")
}

/// The computer an owner names, when it is a marker and not a name.
pub fn marker_of(owner: &str) -> Option<&str> {
    let mut parts = owner.trim().split(':');
    let marker = parts.next()?;
    let digits = marker.strip_prefix(MARKER_START)?;
    (parts.next() == Some(APP)
        && digits.len() == MARKER_DIGITS
        && digits
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
    .then_some(marker)
}

/// `computer:account` of an owner, without the process. `None` for one that
/// does not have the three parts, so nothing is made up for it.
pub fn computer_part(owner: &str) -> Option<&str> {
    let (computer, pid) = owner.trim().rsplit_once(':')?;
    (computer.contains(':') && !pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit()))
        .then_some(computer)
}

/// Every way this computer appears in an owner.
#[derive(Debug, Default)]
struct ThisComputer {
    /// `host:account`, as earlier versions of gwt wrote it.
    former: String,
    markers: Vec<String>,
}

static THIS_COMPUTER: LazyLock<RwLock<ThisComputer>> = LazyLock::new(RwLock::default);

/// Say that `marker` is this computer, and how earlier versions named it
/// (`host:account`), so that the claims they left are still its own.
pub fn remember_this_computer(former: String, marker: &str) {
    let mut this = THIS_COMPUTER
        .write()
        .unwrap_or_else(PoisonError::into_inner);
    let marker = format!("{marker}:{APP}");
    this.former = former;
    if !this.markers.contains(&marker) {
        this.markers.push(marker);
    }
}

/// `owner` for a public text that is written anew. One an earlier version made
/// on this computer gets its marker; any other stays.
pub fn without_former_name(owner: &str) -> String {
    let this = THIS_COMPUTER.read().unwrap_or_else(PoisonError::into_inner);
    match (computer_part(owner), this.markers.last()) {
        (Some(computer), Some(marker)) if computer == this.former => {
            format!("{marker}{}", &owner.trim()[computer.len()..])
        }
        _ => owner.to_string(),
    }
}

/// Whether two owners are the same computer, whatever process each names.
/// Owners without the three parts only match exactly.
pub fn same_computer(a: &str, b: &str) -> bool {
    let this = THIS_COMPUTER.read().unwrap_or_else(PoisonError::into_inner);
    same_computer_as(a, b, &this)
}

fn same_computer_as(a: &str, b: &str, this: &ThisComputer) -> bool {
    if a.trim() == b.trim() {
        return true;
    }
    let is_this =
        |computer: &str| computer == this.former || this.markers.iter().any(|it| it == computer);
    matches!(
        (computer_part(a), computer_part(b)),
        (Some(a), Some(b)) if a == b || is_this(a) && is_this(b)
    )
}

/// The names of the person's computers and of the account on this one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LocalNames {
    pub computer: Vec<String>,
    pub account: String,
}

static LOCAL_NAMES: LazyLock<RwLock<LocalNames>> = LazyLock::new(RwLock::default);

/// Say what this computer and its account are called, so that
/// [`hide_private_places`] finds them.
pub fn set_local_names(names: LocalNames) {
    *LOCAL_NAMES.write().unwrap_or_else(PoisonError::into_inner) = names;
}

/// `text` as it may go to a public place: the folders of a person become `~`,
/// and the names of this computer and its account go. Everything else stays
/// readable: relative paths, branches, Issue numbers and code.
pub fn hide_private_places(text: &str) -> String {
    let names = LOCAL_NAMES.read().unwrap_or_else(PoisonError::into_inner);
    let home = gwt_config::home::user_home().map(|home| home.to_string_lossy().into_owned());
    hide(text, home.as_deref(), &names)
}

fn hide(text: &str, home: Option<&str>, names: &LocalNames) -> String {
    let mut text = text.to_string();
    if let Some(home) = home.map(|home| home.trim_end_matches(['/', '\\'])) {
        // A folder at the top is no person's, and `/` is in every path.
        if home.matches(['/', '\\']).count() >= 2 {
            let mut spellings = vec![home.to_string()];
            if home.contains('\\') {
                spellings.push(home.replace('\\', "/"));
                spellings.push(home.replace('\\', "\\\\"));
            }
            for spelling in &spellings {
                text = replace_folder(&text, spelling);
            }
        }
    }
    let text = homes().replace_all(&text, |found: &Captures<'_>| {
        let end = found.name("sep").map_or("", |separator| separator.as_str());
        let person = found
            .name("inner")
            .or_else(|| found.name("last"))
            .map_or("", |person| person.as_str());
        if NOBODY.iter().any(|name| person.eq_ignore_ascii_case(name)) {
            found[0].to_string()
        } else {
            format!("{}~{end}", &found["before"])
        }
    });
    let mut text = text.into_owned();
    // `/home/x` is an address on many sites, so only this account is known.
    if !names.account.is_empty() {
        text = replace_folder(&text, &format!("/home/{}", names.account));
    }
    // Tools name a folder after a path, with a dash for every separator.
    if names.account.len() >= 6 || tells_apart(&names.account) {
        let dashed = names
            .account
            .replace(|c: char| !c.is_ascii_alphanumeric(), "-");
        for home in ["Users", "home"] {
            text = text.replace(&format!("-{home}-{dashed}-"), "-~-");
        }
    }
    for name in names.computer.iter().filter(|name| tells_apart(name)) {
        text = replace_word(&text, name, "[a computer]");
    }
    if tells_apart(&names.account) {
        text = replace_word(&text, &names.account, "[this account]");
    }
    text
}

/// Accounts of build machines and of examples. They are nobody's name.
const NOBODY: [&str; 14] = [
    "runner",
    "runneradmin",
    "shared",
    "public",
    "default",
    "me",
    "you",
    "user",
    "username",
    "name",
    "someone",
    "example",
    "alice",
    "bob",
];

/// What can stand before a folder: anything that does not make it the end of a
/// longer path or word. Japanese puts no space there, so only the letters that
/// addresses are made of count. An option as in `-I/…`, an escaped newline and
/// `file://` belong to the text around the folder.
const BEFORE_FOLDER: &str =
    r"(?P<before>^|[^A-Za-z0-9_./~\\-]|(?:^|[^A-Za-z0-9_-])-[A-Za-z]|\\[nrt]|file://)";

/// The folder of a person, in the ways macOS, Windows, WSL and Git Bash write
/// it. The spelling counts: `/users/42` is an address, `/Users/hana` is not.
fn homes() -> &'static Regex {
    static HOMES: OnceLock<Regex> = OnceLock::new();
    HOMES.get_or_init(|| {
        Regex::new(&format!(
            "{BEFORE_FOLDER}{}",
            concat!(
                r"(?:(?:/System/Volumes/Data|(?:/mnt)?/[A-Za-z])?/Users/",
                r"|(?:\\{2,4}|//)wsl(?:\.localhost|\$)(?:\\{1,2}|/)[^\\/\s]+(?:\\{1,2}|/)home(?:\\{1,2}|/)",
                r"|(?:\\\\[?.]\\)?[A-Za-z]:(?:\\{1,2}|/)(?i:Users)(?:\\{1,2}|/))",
                // Where the path goes on, its next separator ends the name.
                // Where it does not, a sentence can follow without a space.
                r"(?:(?P<inner>[\p{L}\p{N}_][\p{L}\p{N}_.@-]*)(?P<sep>[\\/])",
                r"|(?P<last>[A-Za-z0-9_](?:[A-Za-z0-9_.@-]*[A-Za-z0-9_-])?|[\p{L}\p{N}_-]+))",
            )
        ))
        .expect("home folders")
    })
}

/// `folder` as `~`, unless it is only the beginning of another name.
fn replace_folder(text: &str, folder: &str) -> String {
    let Ok(places) = Regex::new(&format!(
        "{BEFORE_FOLDER}(?P<folder>{})",
        regex::escape(folder)
    )) else {
        return text.to_string();
    };
    let mut result = String::with_capacity(text.len());
    let mut copied = 0;
    for found in places.captures_iter(text) {
        let place = found.name("folder").expect("the folder");
        let mut after = text[place.end()..].chars();
        let goes_on = match after.next() {
            Some('.') => after.next().is_some_and(|c| c.is_ascii_alphanumeric()),
            Some(c) => c.is_ascii_alphanumeric() || matches!(c, '_' | '-'),
            None => false,
        };
        if !goes_on {
            result.push_str(&text[copied..place.start()]);
            result.push('~');
            copied = place.end();
        }
    }
    result + &text[copied..]
}

/// Whether a name stands for this one computer or person. `macbook` or `dev`
/// is a word like any other, and to blank it would spoil the text.
fn tells_apart(name: &str) -> bool {
    let name = name.trim();
    name.chars().any(|c| c.is_alphabetic() && !c.is_ascii())
        || (name.len() >= 6
            && name.contains(['-', '.', '_', ' '])
            && !COMMON_NAMES
                .iter()
                .any(|common| name.eq_ignore_ascii_case(common)))
}

/// What a computer is called when nobody named it.
const COMMON_NAMES: [&str; 8] = [
    "mac-mini",
    "mac-pro",
    "mac-studio",
    "macbook-air",
    "macbook-pro",
    "raspberry-pi",
    "unknown-host",
    "localhost.localdomain",
];

/// `name` where it stands alone. In the path of an address or as a mention it
/// is an account on GitHub that happens to have the same name; as in
/// `someone@name` or `http://name:80` it is the computer.
fn replace_word(text: &str, name: &str, with: &str) -> String {
    let Ok(word) = Regex::new(&format!(
        r"(?i)(?P<before>^|[^A-Za-z0-9_@/.-]|[\p{{L}}\p{{N}}_]@|://){}(?P<after>[^A-Za-z0-9_/-]|$)",
        regex::escape(name.trim())
    )) else {
        return text.to_string();
    };
    // The character after one name can be the one before the next.
    let once = word.replace_all(text, format!("${{before}}{with}${{after}}"));
    word.replace_all(&once, format!("${{before}}{with}${{after}}"))
        .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(text: &str) -> MachineId {
        text.to_string().try_into().unwrap()
    }

    fn names() -> LocalNames {
        LocalNames {
            computer: vec!["desk-win-125".into(), "macbook".into()],
            account: "花子 Tester".into(),
        }
    }

    fn desk(id: &MachineId) -> String {
        marker(id, "desk")
    }

    #[test]
    fn a_marker_is_stable_and_shows_no_id() {
        let first = desk(&id("0b9f3c1e-aaaa"));
        assert_eq!(first, desk(&id("0b9f3c1e-aaaa")));
        assert_ne!(first, desk(&id("0b9f3c1e-aaab")));
        // A copy of the home folder on another computer is another computer.
        assert_ne!(first, marker(&id("0b9f3c1e-aaaa"), "laptop"));
        assert!(!first.contains("0b9f3c1e"));
        assert_eq!(marker_of(&owner(&first, 7)), Some(first.as_str()));
        for other in [
            "mac:gwt:7",
            "pc-12:gwt:7",
            "pc-0123456789abcdef:hana:7",
            "mac",
        ] {
            assert_eq!(marker_of(other), None, "{other}");
        }
    }

    #[test]
    fn claims_of_an_earlier_version_on_this_computer_stay_its_own() {
        let mine = desk(&id("mine"));
        // One that this process used while the id could not be read.
        let earlier = desk(&id("earlier"));
        let this = ThisComputer {
            former: "mac-7:hana".to_string(),
            markers: vec![format!("{earlier}:{APP}"), format!("{mine}:{APP}")],
        };
        let same = |a: &str, b: &str| same_computer_as(a, b, &this);
        assert!(same(&owner(&earlier, 1), "mac-7:hana:9"));
        let now = owner(&mine, 1);
        assert!(same(&now, &owner(&mine, 2)));
        assert!(same("mac-7:hana:9", &now));
        assert!(same(&now, "mac-7:hana:9"));
        for other in [
            "mac-8:hana:9",
            "mac-7:taro:9",
            "mac-7",
            &owner(&desk(&id("other")), 1),
        ] {
            assert!(!same(&now, other), "{other}");
        }
        // Nobody else can tell that the former name was this computer.
        assert!(!same_computer_as(
            "mac-7:hana:9",
            &now,
            &ThisComputer::default()
        ));
    }

    #[test]
    fn folders_of_a_person_become_the_tilde() {
        for (text, expected) in [
            ("see /Users/hanako/work/a.rs:3", "see ~/work/a.rs:3"),
            ("/home/hanako-t/x and `/home/hanako-t`", "~/x and `~`"),
            ("/c/Users/hanako/x", "~/x"),
            ("-I/Users/hanako/include", "-I~/include"),
            (r"a\n/Users/hanako/x", r"a\n~/x"),
            (r"\\wsl.localhost\Ubuntu\home\hanako\x", r"~\x"),
            (r"C:\Users\Hanako\x", r"~\x"),
            (r#""C:\\Users\\Hanako\\x""#, r#""~\\x""#),
            ("c:/Users/花子/x", "~/x"),
            ("/mnt/c/Users/hanako/x", "~/x"),
            ("/System/Volumes/Data/Users/hanako/x", "~/x"),
            ("(/Users/hanako/a,/Users/hanako/b)", "(~/a,~/b)"),
        ] {
            let names = LocalNames {
                account: "hanako-t".into(),
                ..LocalNames::default()
            };
            assert_eq!(hide(text, None, &names), expected);
        }
    }

    #[test]
    fn a_folder_inside_a_japanese_sentence_goes_and_the_sentence_stays() {
        let names = LocalNames {
            computer: vec!["desk-win-125".into()],
            account: "hanako-t".into(),
        };
        for (text, expected) in [
            ("場所は/Users/hanako/work/a.rsです", "場所は~/work/a.rsです"),
            ("/Users/hanakoで失敗した。", "~で失敗した。"),
            (r"場所はC:\Users\花子\x", r"場所は~\x"),
            ("場所は/home/hanako-t/xと/home/hanako-t。", "場所は~/xと~。"),
            ("端末desk-win-125で失敗", "端末[a computer]で失敗"),
        ] {
            assert_eq!(hide(text, None, &names), expected);
        }
    }

    #[test]
    fn folders_and_names_go_in_commands_and_addresses_too() {
        let names = LocalNames {
            computer: vec!["desk-win-125".into()],
            account: "hanako-t".into(),
        };
        for (text, expected) in [
            ("cc -I/home/hanako-t/include", "cc -I~/include"),
            (r#""a\n/home/hanako-t/x""#, r#""a\n~/x""#),
            ("It is in /home/hanako-t.", "It is in ~."),
            ("/home/hanako-t.old/x", "/home/hanako-t.old/x"),
            ("file:///Users/taro/x", "file://~/x"),
            ("//wsl.localhost/Ubuntu/home/taro/x", "~/x"),
            (r"\\\\wsl.localhost\\Ubuntu\\home\\taro\\x", r"~\\x"),
            ("taro@desk-win-125 ~ %", "taro@[a computer] ~ %"),
            ("http://desk-win-125:8080/", "http://[a computer]:8080/"),
            ("app-a/Users/list.md", "app-a/Users/list.md"),
        ] {
            assert_eq!(hide(text, None, &names), expected);
        }
    }

    #[test]
    fn what_names_nobody_stays() {
        for text in [
            "/Users/<name>/x and /home/runner/work and /Users/me/x",
            "src/home/panel.rs and docs/Users/list.md",
            "https://example.com/home/panel",
            "/home/ and ~/.gwt/config.toml",
            "`GET /users/login`, POST /users/42/posts and '/users/api.ts'",
            "[Home](/home/index.html) in my-home-dev-server",
            "https://example.com/Users/42",
            "Issue #12 on work/issue-12 (macbook)",
            "https://github.com/desk-win-125/tool and @desk-win-125",
        ] {
            assert_eq!(hide(text, None, &names()), text);
        }
    }

    #[test]
    fn a_home_folder_in_another_place_is_hidden_too() {
        let home = Some("/data/people/hanako");
        let none = LocalNames::default();
        assert_eq!(hide("/data/people/hanako/x", home, &none), "~/x");
        assert_eq!(
            hide("/data/people/hanako-2/x", home, &none),
            "/data/people/hanako-2/x"
        );
        assert_eq!(hide("/root/x", Some("/root"), &none), "/root/x");
    }

    #[test]
    fn names_of_this_computer_go_where_they_stand_alone() {
        let hidden = hide(
            "DESK-WIN-125 desk-win-125: 花子 Tester, -Users----Tester-gwt",
            None,
            &names(),
        );
        assert_eq!(hidden, "[a computer] [a computer]: [this account], -~-gwt");
        assert_eq!(hide(&hidden, None, &names()), hidden);
    }
}
