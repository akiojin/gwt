//! What the person answered when gwt asked, once, whether the files of a new
//! project may run code on this computer (first-run-setup FR-052).
//!
//! Only a yes is kept, with the repository it was given for. The start of a
//! tool passes it on (agent-management FR-260), so no other project, folder or
//! account is named anywhere before it is used. What it wrote for that is kept
//! with the yes, so that taking the yes back takes it out again (FR-263).

use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex, PoisonError,
    },
};

use gwt_core::{
    operation_deadline::NamedFileLock,
    repo_hash::{linked_worktree_roots, repository_common_dir},
};
use serde::{Deserialize, Serialize};

use crate::account_homes::{
    claude_trusts, folder_before_the_layout_changed, forget_that_claude_trusts,
};

#[derive(Debug, Serialize, Deserialize)]
struct TrustedFiles {
    /// See [`place_of`].
    place: PathBuf,
    /// See [`MARK`]. Empty once the yes was taken back, so that an earlier gwt,
    /// which knows no more than this, does not count it either.
    mark: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mark_before: Option<String>,
    answered_at: String,
    /// The files of the tools that say so because of this yes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    told: Vec<Told>,
    /// The person took the yes back. It counts for nothing any more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    taken_back_at: Option<String>,
}

/// Where gwt passed a yes on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "tool", rename_all = "snake_case")]
pub(crate) enum Told {
    Claude { state: PathBuf, place: PathBuf },
    Codex { config: PathBuf, folder: PathBuf },
}

impl Told {
    fn take_out(&self) -> io::Result<()> {
        match self {
            Self::Claude { state, place } => forget_that_claude_trusts(state, place),
            Self::Codex { config, folder } => match config.exists() {
                true => gwt_skills::forget_codex_project_trust(folder, config),
                false => Ok(()),
            },
        }
    }

    fn file(&self) -> &Path {
        match self {
            Self::Claude { state, .. } => state,
            Self::Codex { config, .. } => config,
        }
    }
}

/// What the settings of a project say about its files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TrustView {
    /// Otherwise the person took their yes back.
    pub trusted: bool,
    /// When they said it, or took it back.
    pub at: String,
    /// The files that could not be changed when it was taken back.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub left: Vec<String>,
    /// The tools that still have a yes gwt did not write, once it was taken
    /// back.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub own_yes: Vec<&'static str>,
}

/// One file for each place, so that another copy of the same repository keeps
/// its own answer, and the answer is found from every worktree.
fn answer_path(place: &Path) -> PathBuf {
    let name = gwt_core::repo_hash::compute_path_hash(place);
    answers_folder().join(format!("{name}.json"))
}

fn answers_folder() -> PathBuf {
    gwt_core::paths::gwt_home().join("trusted-projects")
}

/// One place for a repository and all its worktrees: its main folder, or the
/// bare repository.
pub(crate) fn place_of(folder: &Path) -> Option<PathBuf> {
    let common = repository_common_dir(&dunce::canonicalize(folder).ok()?)?;
    match common.file_name().is_some_and(|name| name == ".git") {
        true => common.parent().map(Path::to_path_buf),
        false => Some(common),
    }
}

/// The place of the repository that Git itself says `folder` is a main folder
/// or a worktree of, or that a bare repository right below it is. What a file
/// in the folder names is not enough, and neither is a place that holds the
/// person's home: that would speak for much more than one project.
fn own_place(folder: &Path) -> Option<PathBuf> {
    let folder = dunce::canonicalize(folder).ok()?;
    // Another worktree may be on a disk that is away, so only one that has the
    // name of this folder, or one that Git wrote from another place on, is
    // looked at.
    let same = |known: &Path| {
        known
            .file_name()
            .is_none_or(|name| Some(name) == folder.file_name())
            && dunce::canonicalize(known).is_ok_and(|known| known == folder)
    };
    let common = repository_common_dir(&folder)?;
    if !common.parent().is_some_and(same)
        && !linked_worktree_roots(&common)
            .iter()
            .any(|known| same(known))
    {
        return None;
    }
    let place = place_of(&folder)?;
    let home = gwt_config::home::user_home().and_then(|home| dunce::canonicalize(home).ok());
    // The place speaks for every worktree, so the home may be none of them.
    let holds_home = home.is_some_and(|home| {
        let above = |known: &Path| {
            known.file_name().is_none_or(|name| {
                home.ancestors()
                    .any(|above| above.file_name() == Some(name))
            }) && dunce::canonicalize(known).is_ok_and(|known| home.starts_with(known))
        };
        above(&folder)
            || linked_worktree_roots(&common)
                .iter()
                .any(|known| above(known))
            || dunce::canonicalize(&place).map_or(true, |place| home.starts_with(place))
    });
    (!holds_home).then_some(place)
}

/// The mark that a yes leaves in the repository's own settings. No clone brings
/// it along, and gwt takes it over when it changes the layout, so another
/// repository that is put in the same place later is not taken for this one.
const MARK: &str = "gwt.trustmark";

fn git_config(folder: &Path, args: &[&str]) -> io::Result<std::process::Output> {
    let common = repository_common_dir(&dunce::canonicalize(folder)?)
        .ok_or_else(|| io::Error::other("this folder has no Git repository"))?;
    // Naming the file leaves out what it includes.
    gwt_core::process::hidden_command("git")
        .args(["config", "--file"])
        .arg(common.join("config"))
        .args(args)
        .output()
}

fn mark_of(folder: &Path) -> io::Result<Option<String>> {
    let read = git_config(folder, &["--get", MARK])?;
    let mark = String::from_utf8_lossy(&read.stdout).trim().to_string();
    Ok((read.status.success() && !mark.is_empty()).then_some(mark))
}

fn leave_mark(folder: &Path) -> io::Result<String> {
    let mark = uuid::Uuid::new_v4().simple().to_string();
    let written = git_config(folder, &["--replace-all", MARK, &mark])?;
    if !written.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&written.stderr).trim().to_string(),
        ));
    }
    Ok(mark)
}

/// How often the person said no since gwt started.
static NOES: AtomicU64 = AtomicU64::new(0);

/// Which of them was the last one for each place.
static LAST_NO: Mutex<BTreeMap<PathBuf, u64>> = Mutex::new(BTreeMap::new());

/// Held from reading an answer until what follows from it is written. Projects
/// start in a process of their own, and the person answers in another one.
pub(crate) struct Answers {
    _lock: NamedFileLock,
}

/// Only starts of the same project wait for each other: one can take a while,
/// when a tool holds its own file.
pub(crate) fn hold(folder: &Path) -> io::Result<Answers> {
    // The oldest place, which a change of the layout leaves as it was.
    let places = places_of(folder);
    let path = answer_path(places.last().map_or(folder, PathBuf::as_path)).with_extension("lock");
    gwt_config::home::assert_test_path(&path);
    fs::create_dir_all(answers_folder())?;
    NamedFileLock::acquire(&path, "trusted projects").map(|_lock| Answers { _lock })
}

/// What [`answer`] is given with a yes, taken when the person presses Start.
pub fn noes_so_far() -> u64 {
    NOES.load(Ordering::SeqCst)
}

/// Keep the person's answer for the repository in `project_root`. A no takes
/// an earlier yes away, also one that is still on its way: a yes counts only
/// while no other answer for the same place came after `noes`.
pub fn answer(project_root: &Path, trusted: bool, noes: u64) -> io::Result<()> {
    if !trusted && matches!(record_of(project_root), Ok(Some(_))) {
        // The settings of the project show what is left in the tools.
        if let Some(error) = withdraw(project_root)? {
            tracing::warn!(%error, "a tool still trusts a project");
        }
        return Ok(());
    }
    let _answers = hold(project_root)?;
    let mut last_no = LAST_NO.lock().unwrap_or_else(PoisonError::into_inner);
    // Also for a repository that was in the same place before: the tools know
    // a project only by its place.
    let told = places_of(project_root)
        .into_iter()
        .filter_map(|place| fs::read(answer_path(&place)).ok())
        .filter_map(|body| serde_json::from_slice::<TrustedFiles>(&body).ok())
        .flat_map(|kept| kept.told);
    if !trusted {
        let still_there = |told: &Told| {
            told.take_out()
                .inspect_err(|error| tracing::warn!(%error, "a tool still trusts a project"))
                .is_err()
        };
        let left: Vec<_> = told.filter(still_there).collect();
        let now = NOES.fetch_add(1, Ordering::SeqCst) + 1;
        for place in places_of(project_root) {
            let gone = fs::remove_file(answer_path(&place));
            last_no.insert(place, now);
            match gone {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
        }
        let place = own_place(project_root).filter(|_| !left.is_empty());
        // The settings of the project show it, and can try again.
        return place.map_or(Ok(()), |place| {
            keep(&TrustedFiles {
                place,
                mark: String::new(),
                mark_before: Some(leave_mark(project_root)?),
                answered_at: self::now(),
                told: left,
                taken_back_at: Some(self::now()),
            })
        });
    }
    let place = own_place(project_root)
        .ok_or_else(|| io::Error::other("this folder is not a Git repository of its own"))?;
    if last_no.get(&place).is_some_and(|no| *no > noes) {
        return Err(io::Error::other("it was answered again. Answer once more"));
    }
    // An earlier answer for it is still found when this one can't be kept. Any
    // other mark can be a copy's.
    let known = matches!(record_of(project_root), Ok(Some(_)));
    let mark = mark_of(project_root)?.filter(|_| known);
    let answer = TrustedFiles {
        place,
        mark: mark.map_or_else(|| leave_mark(project_root), Ok)?,
        mark_before: None,
        answered_at: now(),
        // One that could not be taken out before goes with the next one.
        told: told.collect(),
        taken_back_at: None,
    };
    keep(&answer)
}

fn now() -> String {
    gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds()
}

fn keep(answer: &TrustedFiles) -> io::Result<()> {
    let body = serde_json::to_vec_pretty(answer).map_err(io::Error::other)?;
    gwt_core::atomic_file::write_atomic(&answer_path(&answer.place), &body)
}

impl Answers {
    /// A tool says now that the repository `folder` is in may run code, because
    /// the person said so here. `false` when they took it back: then it is
    /// taken out again, as when no note of it can be kept.
    pub(crate) fn passed_on(&self, folder: &Path, told: Told) -> io::Result<bool> {
        let noted = self.note(folder, &told, true);
        if matches!(noted, Ok(true)) {
            return noted;
        }
        match told.take_out() {
            Ok(()) => noted,
            // It is shown with what else is left.
            Err(error) => self.note(folder, &told, false).and(Err(error)),
        }
    }

    /// Keep where a yes stands now, for one that counts (`trusted`) or one that
    /// was taken back.
    fn note(&self, folder: &Path, told: &Told, trusted: bool) -> io::Result<bool> {
        let kept = record_of(folder)?;
        let Some(mut kept) = kept.filter(|kept| kept.taken_back_at.is_none() == trusted) else {
            return Ok(false);
        };
        if !kept.told.contains(told) {
            kept.told.push(told.clone());
            keep(&kept)?;
        }
        Ok(true)
    }
}

/// Whether a yes that was taken back can still stand in a file of a tool.
/// Nothing is made from it then.
pub(crate) fn is_left_in_a_tool(folder: &Path) -> bool {
    record_of(folder).map_or(true, |kept| {
        kept.is_some_and(|kept| kept.taken_back_at.is_some() && !kept.told.is_empty())
    })
}

/// Whether gwt itself wrote the yes of this repository into `state`, a file of
/// Claude Code.
pub(crate) fn told_claude(folder: &Path, state: &Path) -> bool {
    record_of(folder).ok().flatten().is_some_and(|kept| {
        kept.told
            .iter()
            .any(|told| matches!(told, Told::Claude { state: known, .. } if known == state))
    })
}

/// The person takes their yes back. No start passes it on any more, and what
/// gwt wrote for it into the files of the tools goes. Asked again, it goes on
/// with what could not be taken out.
pub fn take_back(project_root: &Path) -> io::Result<()> {
    withdraw(project_root)?.map_or(Ok(()), Err)
}

/// An answer inside is about a file that still says yes; the yes itself is gone.
fn withdraw(project_root: &Path) -> io::Result<Option<io::Error>> {
    let kept = {
        let _answers = hold(project_root)?;
        let mut last_no = LAST_NO.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(mut kept) = record_of(project_root)? else {
            return Ok(None);
        };
        // One that is on its way was said before.
        let no = NOES.fetch_add(1, Ordering::SeqCst) + 1;
        last_no.extend(places_of(project_root).into_iter().map(|place| (place, no)));
        if kept.taken_back_at.is_none() {
            kept.taken_back_at = Some(now());
            kept.mark_before = Some(std::mem::take(&mut kept.mark));
            keep(&kept)?;
        }
        kept
    };
    // A file can be locked by its tool for a while, and other starts go on.
    let mut problem = None;
    let mut out = Vec::new();
    for told in &kept.told {
        match told.take_out() {
            Ok(()) => out.push(told),
            Err(error) => {
                let file = crate::home_path::shown(told.file());
                problem = Some(io::Error::new(
                    error.kind(),
                    format!("gwt no longer passes your yes on, but it could not take it out of {file}: {error}"),
                ));
            }
        }
    }
    let _answers = hold(project_root)?;
    // Unless they said yes again meanwhile.
    if let Some(mut now) =
        record_of(project_root)?.filter(|now| now.taken_back_at == kept.taken_back_at)
    {
        now.told.retain(|told| !out.contains(&told));
        keep(&now)?;
    }
    Ok(problem)
}

/// Unset where the person never said yes here.
pub fn view(project_root: &Path) -> io::Result<Option<TrustView>> {
    Ok(record_of(project_root)?.map(|kept| {
        let trusted = kept.taken_back_at.is_none();
        let left: BTreeSet<_> = kept.told.iter().map(Told::file).collect();
        TrustView {
            trusted,
            left: match trusted {
                true => Vec::new(),
                false => left.into_iter().map(crate::home_path::shown).collect(),
            },
            own_yes: match trusted {
                true => Vec::new(),
                false => tools_with_a_yes_of_their_own(&kept, project_root),
            },
            at: kept.taken_back_at.unwrap_or(kept.answered_at),
        }
    }))
}

/// The person, or an earlier gwt that kept no note of it, said yes there.
fn tools_with_a_yes_of_their_own(kept: &TrustedFiles, folder: &Path) -> Vec<&'static str> {
    let Some(home) = gwt_config::home::user_home() else {
        return Vec::new();
    };
    let is_ours = |file: &Path| kept.told.iter().any(|told| told.file() == file);
    let accounts = crate::execution_environments::load().map_or_else(
        |_| Vec::new(),
        |store| {
            let homes = store.accounts.into_iter();
            homes
                .filter(|account| account.tool == "claude")
                .filter_map(|account| account.credential_home)
                .map(|home| Path::new(&home).join(".claude.json"))
                .collect()
        },
    );
    let mut claude = std::iter::once(home.join(".claude.json")).chain(accounts);
    let codex = home.join(".codex/config.toml");
    // It can be under either name of the repository.
    let places = places_of(folder);
    let says_yes = |state: &Path| {
        let mut places = places.iter();
        places.any(|place| claude_trusts(state, place) == Some(true))
    };
    let mut tools = Vec::new();
    if claude.any(|state| !is_ours(&state) && says_yes(&state)) {
        tools.push("Claude Code");
    }
    if codex.exists()
        && !is_ours(&codex)
        && places
            .iter()
            .map(PathBuf::as_path)
            .chain([folder])
            .any(|folder| gwt_skills::codex_project_is_trusted(folder, &codex).unwrap_or(false))
    {
        tools.push("Codex");
    }
    tools
}

/// Whether gwt asks again when the person opens a project it knows: they took
/// their yes back, or what they said can't be read any more.
pub fn was_taken_back(folder: &Path) -> bool {
    record_of(folder).map_or(true, |kept| {
        kept.is_some_and(|kept| kept.taken_back_at.is_some())
    })
}

/// Whether the person said yes for the repository that `folder` is in, also
/// from before gwt changed its layout.
pub fn is_trusted(folder: &Path) -> io::Result<bool> {
    Ok(record_of(folder)?.is_some_and(|kept| kept.taken_back_at.is_none()))
}

/// The place of the repository `folder` is in, and the one it had before gwt
/// changed its layout.
fn places_of(folder: &Path) -> Vec<PathBuf> {
    let Some(place) = place_of(folder) else {
        return Vec::new();
    };
    let before = folder_before_the_layout_changed(&place);
    std::iter::once(place).chain(before).collect()
}

fn record_of(folder: &Path) -> io::Result<Option<TrustedFiles>> {
    // Most projects have no answer here, and those look at nothing else.
    let mut places = places_of(folder);
    places.retain(|place| answer_path(place).exists());
    if places.is_empty() || own_place(folder).is_none() {
        return Ok(None);
    }
    let mark = mark_of(folder)?;
    for place in places {
        match fs::read(answer_path(&place)) {
            Ok(body) => {
                let kept: TrustedFiles = serde_json::from_slice(&body)?;
                let its_mark = kept.mark_before.as_ref().unwrap_or(&kept.mark);
                if kept.place == place && mark.as_ref() == Some(its_mark) {
                    return Ok(Some(kept));
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(None)
}

/// Whether to ask about a project that gwt has no record of. Nothing is asked again when every tool
/// that keeps such an answer in `user_home` has a yes already.
pub fn asks(folder: &Path, user_home: &Path) -> bool {
    // Nothing could be kept for it, so the tools ask.
    let Some(place) = own_place(folder) else {
        return false;
    };
    match record_of(folder) {
        Ok(None) => {}
        // Then they are asked again, whatever a tool still says.
        _ => return was_taken_back(folder),
    }
    let codex = user_home.join(".codex/config.toml");
    let answers = [
        claude_trusts(&user_home.join(".claude.json"), &place),
        codex
            .exists()
            .then(|| gwt_skills::codex_project_is_trusted(&place, &codex).unwrap_or(false)),
    ];
    let mut answers = answers.into_iter().flatten().peekable();
    answers.peek().is_none() || !answers.all(|trusted| trusted)
}

#[cfg(test)]
mod tests {
    use super::{answer as answer_after, *};

    fn answer(project_root: &Path, trusted: bool) -> io::Result<()> {
        answer_after(project_root, trusted, noes_so_far())
    }

    fn git(args: &[&str], cwd: &Path) {
        let done = gwt_core::process::hidden_command("git")
            .args(["-c", "user.name=x", "-c", "user.email=x@example.invalid"])
            .args(args)
            .current_dir(cwd)
            .status();
        assert!(done.unwrap().success(), "{args:?}");
    }

    /// first-run-setup FR-052: the yes is for this repository, wherever its
    /// worktrees are, and goes on when gwt changes its layout.
    #[test]
    fn a_yes_is_for_one_repository_and_its_worktrees() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let root = dunce::canonicalize(temp.path()).unwrap();
        let project = root.join("project");
        for name in ["project", "other"] {
            fs::create_dir_all(root.join(name)).unwrap();
            git(&["init", "-q"], &root.join(name));
            git(
                &["commit", "-q", "--allow-empty", "-m", "x"],
                &root.join(name),
            );
        }
        let work = root.join("project-work");
        git(
            &["worktree", "add", "-q", "-b", "t", work.to_str().unwrap()],
            &project,
        );
        let nothing = root.join("nothing");
        fs::create_dir_all(&nothing).unwrap();

        assert!(!is_trusted(&project).unwrap());
        assert!(answer(&nothing, true).is_err());
        answer(&project, true).unwrap();
        answer(&project, false).unwrap();
        answer(&project, false).unwrap();
        assert!(!is_trusted(&project).unwrap());
        answer(&project, true).unwrap();
        assert!(is_trusted(&project).unwrap());
        assert!(is_trusted(&work).unwrap());
        // One that only says that it belongs there.
        fs::write(
            nothing.join(".git"),
            format!("gitdir: {}\n", project.join(".git").display()),
        )
        .unwrap();
        for folder in [&root.join("other"), &root, &nothing] {
            assert!(!is_trusted(folder).unwrap(), "{}", folder.display());
        }
        assert!(answer(&nothing, true).is_err());

        // What the change of the layout leaves behind.
        git(&["worktree", "remove", work.to_str().unwrap()], &project);
        fs::rename(project.join(".git"), project.join("project.git")).unwrap();
        let bare = project.join("project.git");
        git(&["config", "core.bare", "true"], &bare);
        let work = project.join("work");
        git(
            &["worktree", "add", "-q", "-b", "w", work.to_str().unwrap()],
            &bare,
        );
        assert!(!is_trusted(&work).unwrap(), "gwt did not do it");
        gwt_core::config::BareProjectConfig {
            bare_repo_name: "project.git".into(),
            remote_url: None,
            created_at: "2026-12-31T00:00:00Z".into(),
            migrated_from: Some("normal".into()),
        }
        .save(&project)
        .unwrap();
        assert!(is_trusted(&work).unwrap());

        answer(&project, false).unwrap();
        assert!(
            !is_trusted(&work).unwrap(),
            "from before the layout changed"
        );
        answer(&project, true).unwrap();
        assert!(is_trusted(&work).unwrap());
        // The way Git writes it with `worktree.useRelativePaths`.
        fs::write(bare.join("worktrees/work/gitdir"), "../../../work/.git\n").unwrap();
        assert!(is_trusted(&work).unwrap());
        // A yes that was on its way when another project got a no.
        let early = noes_so_far();
        answer(&root.join("other"), false).unwrap();
        answer_after(&project, true, early).unwrap();
        // Another repository that is put in the same place later.
        fs::rename(&project, root.join("gone")).unwrap();
        fs::create_dir_all(&project).unwrap();
        let other = root.join("other");
        git(
            &[
                "clone",
                "-q",
                "--bare",
                other.to_str().unwrap(),
                "project.git",
            ],
            &project,
        );
        assert!(!is_trusted(&project).unwrap());
        assert!(asks(&project, &root.join("nobody")));
        answer(&project, true).unwrap();

        fs::write(answer_path(&bare), "not json").unwrap();
        assert!(is_trusted(&project).is_err());
        assert!(is_left_in_a_tool(&project), "it can't be told");
        assert!(was_taken_back(&project) && asks(&project, &root.join("nobody")));
        answer(&project, true).unwrap();
        assert!(is_trusted(&project).unwrap());
    }

    /// agent-management FR-263: what gwt wrote for one repository goes with the
    /// next answer about the same place, and nobody answers during a start.
    #[test]
    fn what_a_tool_was_told_is_kept_with_every_later_answer_about_the_place() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let root = dunce::canonicalize(temp.path()).unwrap();
        let (project, state) = (root.join("project"), root.join(".claude.json"));
        let name = project.to_str().unwrap().replace('\\', "/");
        let yes = serde_json::json!({"projects": {name: {"hasTrustDialogAccepted": true}}});
        let told = || Told::Claude {
            state: state.clone(),
            place: project.clone(),
        };
        for next_answer in [true, false] {
            fs::create_dir_all(&project).unwrap();
            git(&["init", "-q"], &project);
            answer(&project, true).unwrap();
            fs::write(&state, yes.to_string()).unwrap();
            let start = hold(&project).unwrap();
            let person = std::thread::spawn({
                let (project, home) = (project.clone(), temp.path().join("home"));
                move || {
                    let _home = gwt_core::test_support::ScopedGwtHome::set(home);
                    take_back(&project)
                }
            });
            // Long enough to overtake the start, were it not kept waiting.
            std::thread::sleep(std::time::Duration::from_millis(100));
            assert!(start.passed_on(&project, told()).unwrap(), "it waits");
            drop(start);
            person.join().unwrap().unwrap();
            assert_ne!(claude_trusts(&state, &project), Some(true));

            answer(&project, true).unwrap();
            fs::write(&state, yes.to_string()).unwrap();
            assert!(hold(&project).unwrap().passed_on(&project, told()).unwrap());
            // Another repository in the same place.
            fs::remove_dir_all(&project).unwrap();
            fs::create_dir_all(&project).unwrap();
            git(&["init", "-q"], &project);
            assert!(!is_trusted(&project).unwrap());
            // Claude Code holds its file.
            let lock = root.join(".claude.json.lock");
            fs::create_dir(&lock).unwrap();
            answer(&project, next_answer).unwrap();
            assert_eq!(is_trusted(&project).unwrap(), next_answer);
            assert_eq!(is_left_in_a_tool(&project), !next_answer);
            fs::remove_dir(&lock).unwrap();
            assert_eq!(claude_trusts(&state, &project), Some(true));
            take_back(&project).unwrap();
            assert_ne!(claude_trusts(&state, &project), Some(true));
            fs::remove_dir_all(&project).unwrap();
        }
    }

    /// agent-management FR-260: a yes never speaks for the whole home folder.
    #[test]
    fn the_home_folder_is_never_a_trusted_project() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let home = root.join("home");
        fs::create_dir_all(&home).unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(&home);
        for folder in [&home, &root] {
            git(&["init", "-q"], folder);
            assert!(!asks(folder, &home), "the tools ask by themselves");
            assert!(answer(folder, true).is_err());
            assert!(!is_trusted(folder).unwrap());
            fs::remove_dir_all(folder.join(".git")).unwrap();
        }
        // Nor for a repository that has the home as one of its worktrees.
        let dotfiles = root.join("dotfiles");
        fs::create_dir_all(&dotfiles).unwrap();
        git(&["init", "-q"], &dotfiles);
        let entry = dotfiles.join(".git/worktrees/home");
        fs::create_dir_all(&entry).unwrap();
        fs::write(entry.join("gitdir"), "../../../../home/.git\n").unwrap();
        assert!(answer(&dotfiles, true).is_err());
        fs::write(entry.join("gitdir"), "../../../../else/.git\n").unwrap();
        answer(&dotfiles, true).unwrap();
        answer(&dotfiles, false).unwrap();
        let inside = home.join("dotfiles");
        fs::rename(&dotfiles, &inside).unwrap();
        fs::write(
            inside.join(".git/worktrees/home/gitdir"),
            "../../../../.git\n",
        )
        .unwrap();
        assert!(answer(&inside, true).is_err());
        // A yes that is overtaken by a no is not kept.
        fs::remove_dir_all(inside.join(".git/worktrees")).unwrap();
        let early = noes_so_far();
        answer(&inside, false).unwrap();
        assert!(answer_after(&inside, true, early).is_err());
        assert!(!is_trusted(&inside).unwrap());
        answer(&inside, true).unwrap();
    }

    /// first-run-setup FR-052: a person whose tools all have a yes is not asked.
    #[test]
    fn a_new_project_is_asked_about_unless_every_tool_was_told() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let root = dunce::canonicalize(temp.path()).unwrap();
        let (user, project) = (root.join("user"), root.join("project"));
        for folder in [&user.join(".codex"), &project] {
            fs::create_dir_all(folder).unwrap();
        }
        git(&["init", "-q"], &project);
        let name = project.to_str().unwrap().replace('\\', "/");
        let claude = |yes: bool| {
            let said = serde_json::json!({"projects": {&name: {"hasTrustDialogAccepted": yes}}});
            fs::write(user.join(".claude.json"), said.to_string()).unwrap();
        };
        let codex = |level: &str| {
            let name = toml::Value::from(project.to_str().unwrap());
            let said = format!("[projects.{name}]\ntrust_level = \"{level}\"\n");
            fs::write(user.join(".codex/config.toml"), said).unwrap();
        };
        assert!(asks(&project, &user));
        claude(true);
        assert!(!asks(&project, &user));
        codex("untrusted");
        assert!(asks(&project, &user));
        codex("trusted");
        assert!(!asks(&project, &user));
        claude(false);
        assert!(asks(&project, &user));
        answer(&project, true).unwrap();
        assert!(!asks(&project, &user));
    }
}
