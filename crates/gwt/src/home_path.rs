//! Folders as a person writes them (project-data-directory FR-032): `~/…` for
//! what is in their own folder, also when the folder there is a link to
//! another disk. gwt compares and records where a folder really is, because Git
//! does, so this is for the screen and for what a person types.

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::{mpsc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

/// How long the links of the person's folder are not read again.
const KNOWN_FOR: Duration = Duration::from_secs(60);
/// How long a link has to say where it leads. One to a shared folder may not
/// answer for minutes.
const ANSWERS_IN: Duration = Duration::from_secs(2);

/// A folder, and the way to write it on the screen.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PlaceName {
    pub path: PathBuf,
    pub shown: String,
}

/// What was read last, and since when.
struct Known {
    home: PathBuf,
    since: Instant,
    names: Vec<PlaceName>,
}

static KNOWN: Mutex<Option<Known>> = Mutex::new(None);

/// The place names of this computer. Only the first look waits for the links.
/// Later ones are read beside the caller, which goes on with the names it has.
pub fn names() -> Vec<PlaceName> {
    let Some(home) = gwt_config::home::user_home() else {
        return Vec::new();
    };
    let mut known = locked(&KNOWN);
    match known.as_mut() {
        Some(known) if known.home == home => {
            if known.since.elapsed() >= KNOWN_FOR {
                known.since = Instant::now();
                let before = known.names.clone();
                let reading = std::thread::Builder::new()
                    .name("gwt-place-names".into())
                    .spawn(move || {
                        let names = names_in(&home, &before);
                        if let Some(known) = locked(&KNOWN).as_mut().filter(|now| now.home == home)
                        {
                            known.names = names;
                        }
                    });
                if let Err(error) = reading {
                    tracing::warn!(%error, "the place names stay as they are");
                }
            }
            known.names.clone()
        }
        _ => {
            let names = names_in(&home, &[]);
            *known = Some(Known {
                home,
                since: Instant::now(),
                names: names.clone(),
            });
            names
        }
    }
}

/// The next look reads the links again.
#[cfg(test)]
pub(crate) fn forget_names() {
    *locked(&KNOWN) = None;
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// `path` as a person writes it.
pub fn shown(path: &Path) -> String {
    shown_with(&names(), path)
}

/// The folder a person named. One written from `~` is looked up where it really
/// is, also when its last part is not there. Everything else stays as it is.
pub fn read(text: &str) -> PathBuf {
    read_in(gwt_config::home::user_home().as_deref(), text)
}

/// Where `path` really is, as far as it exists.
pub fn physical(path: &Path) -> PathBuf {
    path.ancestors()
        .find_map(|part| {
            let real = dunce::canonicalize(part).ok()?;
            let rest = path.strip_prefix(part).ok()?;
            Some(match rest.as_os_str().is_empty() {
                true => real,
                false => real.join(rest),
            })
        })
        .unwrap_or_else(|| path.to_path_buf())
}

/// `~`, and `~/…` or `~\…`, with the person's folder in its place.
pub fn expanded(home: Option<&Path>, text: &str) -> Option<PathBuf> {
    match (text.strip_prefix('~')?, home?) {
        ("", home) => Some(home.to_path_buf()),
        (rest, home) => Some(home.join(rest.strip_prefix(['/', '\\'])?)),
    }
}

fn read_in(home: Option<&Path>, text: &str) -> PathBuf {
    match expanded(home, text.trim()) {
        Some(path) => physical(&path),
        None => PathBuf::from(text),
    }
}

/// The person's folder itself, and the folders linked directly in it. A link
/// back into it, or to a folder around it, would name the same place twice.
fn names_in(home: &Path, before: &[PlaceName]) -> Vec<PlaceName> {
    names_from(home, before, ANSWERS_IN, |link| {
        dunce::canonicalize(link).ok().filter(|path| path.is_dir())
    })
}

/// `leads_to` is asked for each link on a thread of its own, because nothing
/// can end a look that does not answer. Such a link keeps the name it had
/// `before`, and is not asked again until it has answered.
fn names_from(
    home: &Path,
    before: &[PlaceName],
    answers_in: Duration,
    leads_to: fn(&Path) -> Option<PathBuf>,
) -> Vec<PlaceName> {
    static ASKED: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

    let real_home = physical(home);
    let mut names = vec![PlaceName {
        path: real_home.clone(),
        shown: "~".into(),
    }];
    if real_home != home {
        names.push(PlaceName {
            path: home.to_path_buf(),
            shown: "~".into(),
        });
    }
    let mut silent: BTreeSet<String> = std::fs::read_dir(home)
        .into_iter()
        .flatten()
        .flatten()
        // A junction of Windows counts as a link too.
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_symlink()))
        .filter(|entry| !on_another_computer(&entry.path()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| !name.starts_with('.'))
        .collect();
    let (answer, answers) = mpsc::channel();
    for name in &silent {
        let (link, name, answer) = (home.join(name), name.clone(), answer.clone());
        if !locked(&ASKED).insert(link.clone()) {
            continue;
        }
        let asked = link.clone();
        let asking = std::thread::Builder::new()
            .name("gwt-place-name".into())
            .spawn(move || {
                let path = leads_to(&link);
                locked(&ASKED).remove(&link);
                let _ = answer.send((name, path));
            });
        if asking.is_err() {
            locked(&ASKED).remove(&asked);
        }
    }
    drop(answer);
    let asked_at = Instant::now();
    let mut links = Vec::new();
    while let Ok((name, path)) = answers.recv_timeout(answers_in.saturating_sub(asked_at.elapsed()))
    {
        silent.remove(&name);
        if let Some(path) =
            path.filter(|path| !path.starts_with(&real_home) && !real_home.starts_with(path))
        {
            links.push(PlaceName {
                path,
                shown: format!("~/{name}"),
            });
        }
    }
    links.extend(
        before
            .iter()
            .filter(|name| {
                name.shown
                    .strip_prefix("~/")
                    .is_some_and(|name| silent.contains(name))
            })
            .cloned(),
    );
    links.sort_by(|a, b| a.shown.cmp(&b.shown));
    names.extend(links);
    names
}

fn on_another_computer(link: &Path) -> bool {
    std::fs::read_link(link).is_ok_and(|target| {
        matches!(target.components().next(), Some(std::path::Component::Prefix(prefix))
            if matches!(prefix.kind(), std::path::Prefix::UNC(..) | std::path::Prefix::VerbatimUNC(..)))
    })
}

fn shown_with(names: &[PlaceName], path: &Path) -> String {
    let found = names
        .iter()
        .filter_map(|name| Some((name, path.strip_prefix(&name.path).ok()?)))
        // The first of the longest: `max_by_key` alone would take the last.
        .rev()
        .max_by_key(|(name, _)| name.path.components().count());
    match found {
        Some((name, rest)) => std::iter::once(name.shown.clone())
            .chain(
                rest.components()
                    .map(|part| part.as_os_str().to_string_lossy().into_owned()),
            )
            .collect::<Vec<_>>()
            .join("/"),
        None => path.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use gwt_core::test_support::link_folder as link;

    /// A person's folder, and another disk that `~/Workspace` leads to.
    fn computer() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let place = dunce::canonicalize(temp.path()).unwrap();
        // `mklink` takes a `/` for the start of a switch.
        let (home, disk) = (place.join("home"), place.join("disk").join("Workspace"));
        std::fs::create_dir_all(home.join("notes")).unwrap();
        std::fs::create_dir_all(disk.join("gwt")).unwrap();
        link(&disk, &home.join("Workspace"));
        (temp, home, disk)
    }

    #[test]
    fn a_folder_on_another_disk_is_shown_through_the_link_in_the_home_folder() {
        let (_temp, home, disk) = computer();
        let names = names_in(&home, &[]);
        let shown = |path: PathBuf| shown_with(&names, &path);
        assert_eq!(shown(disk.join("gwt")), "~/Workspace/gwt");
        assert_eq!(
            shown(disk.join("gwt/work/issue-9")),
            "~/Workspace/gwt/work/issue-9"
        );
        assert_eq!(shown(home.join("Workspace/gwt")), "~/Workspace/gwt");
        assert_eq!(shown(disk.clone()), "~/Workspace");
        assert_eq!(shown(home.join("notes")), "~/notes");
        assert_eq!(shown(home.clone()), "~");
        let beside = disk.with_file_name("Workspace-2");
        assert_eq!(shown(beside.clone()), beside.display().to_string());
    }

    #[test]
    fn what_the_screen_shows_is_read_as_the_real_folder_again() {
        let (_temp, home, disk) = computer();
        let names = names_in(&home, &[]);
        for path in [disk.join("gwt"), disk.join("gone/deep"), home.join("notes")] {
            let text = shown_with(&names, &path);
            assert!(text.starts_with("~/"), "{text}");
            assert_eq!(read_in(Some(&home), &text), path, "{text}");
            assert_eq!(read_in(Some(&home), &path.display().to_string()), path);
        }
        assert_eq!(read_in(Some(&home), " ~\\notes "), home.join("notes"));
        assert_eq!(read_in(Some(&home), "~"), home);
        // Another person's folder, a part of a name, and no home folder.
        for text in ["~someone/gwt", "gwt~", "relative/gwt"] {
            assert_eq!(read_in(Some(&home), text), PathBuf::from(text));
        }
        assert_eq!(read_in(None, "~/gwt"), PathBuf::from("~/gwt"));
    }

    #[test]
    fn a_link_that_names_no_other_place_is_not_used() {
        let (temp, home, disk) = computer();
        link(&home.join("notes"), &home.join("Old notes"));
        link(temp.path(), &home.join("everything"));
        link(&disk.join("gwt"), &home.join(".hidden"));
        link(&disk.join("gone"), &home.join("gone"));
        let shown: Vec<_> = names_in(&home, &[])
            .into_iter()
            .map(|name| name.shown)
            .collect();
        assert_eq!(shown, ["~", "~/Workspace"]);

        // The nearest one says the most.
        link(&disk.join("gwt"), &home.join("gwt"));
        assert_eq!(
            shown_with(&names_in(&home, &[]), &disk.join("gwt/src")),
            "~/gwt/src"
        );
        assert_eq!(
            shown_with(&names_in(&home, &[]), &disk.join("bt")),
            "~/Workspace/bt"
        );
    }

    #[test]
    fn a_link_that_does_not_answer_holds_nothing_up() {
        let (_temp, home, disk) = computer();
        link(&disk.join("gwt"), &home.join("Shared"));
        let known = names_in(&home, &[]);
        assert_eq!(known.len(), 3, "{known:?}");

        fn silent_share(link: &Path) -> Option<PathBuf> {
            while link.ends_with("Shared") {
                std::thread::park();
            }
            dunce::canonicalize(link).ok()
        }
        let look =
            |before: &[PlaceName]| names_from(&home, before, Duration::from_secs(2), silent_share);
        assert_eq!(look(&known), known, "it keeps the name it had");
        let shown: Vec<_> = look(&[]).into_iter().map(|name| name.shown).collect();
        assert_eq!(shown, ["~", "~/Workspace"], "the others still answer");
    }
}
