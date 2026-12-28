//! A project's task record that something other than gwt changed.
//!
//! gwt keeps the record twice: the generation it committed (inside
//! `agents.json`) and the copy other readers use (`issue-monitor.json`). A copy
//! gwt did not write is refused, so nothing in the project starts. The usual
//! cause is a person who moved the project's folder and replaced its path in
//! gwt's files: the committed generation is a string inside `agents.json`, where
//! every `\` is doubled, so the replacement misses it.
//!
//! Neither side is ever dropped. Whichever one steps back stays beside the
//! record as a quarantine file.
use super::*;
use serde_json::Value;

/// What a person is told about a record gwt cannot use, and may repair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RecordRepairView {
    /// Names the exact bytes this offer was made for.
    pub id: String,
    /// The two sides differ only in where the project's folder is, so the
    /// person says which one it is. `None` offers gwt's own record alone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folders: Option<RecordFolders>,
    /// Where gwt's own record has the project, when that is the only offer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recorded: Option<RecordFolder>,
    /// When the copy was last written.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changed_at: Option<String>,
}

/// The project's folder in gwt's own record, and in the changed copy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RecordFolders {
    pub recorded: RecordFolder,
    pub changed: RecordFolder,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RecordFolder {
    pub path: String,
    /// This project's repository is there now.
    pub found: bool,
}

/// Which side of a refused record a person keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordSide {
    /// The generation gwt committed.
    Recorded,
    /// The changed copy. Only when nothing but the folder differs.
    Changed,
}

/// The folder as gwt committed it, and as the changed copy names it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Move {
    from: String,
    to: String,
}

fn is_separator(character: char) -> bool {
    matches!(character, '/' | '\\')
}

fn is_absolute(path: &str) -> bool {
    let mut characters = path.chars();
    match characters.next() {
        Some('/' | '\\') => true,
        Some(drive) if drive.is_ascii_alphabetic() => {
            characters.next() == Some(':') && characters.next().is_some_and(is_separator)
        }
        _ => false,
    }
}

/// Both values name an absolute place, longest first: the places themselves,
/// then their parents for as long as both end in the same folder name.
fn moves_between(from: &str, to: &str) -> Vec<Move> {
    let (mut from, mut to) = (from, to);
    let mut moves = Vec::new();
    while is_absolute(from) && is_absolute(to) && from != to {
        moves.push(Move {
            from: from.into(),
            to: to.into(),
        });
        let parent = |path: &str| path.rfind(is_separator);
        let (Some(from_end), Some(to_end)) = (parent(from), parent(to)) else {
            break;
        };
        let any_case = is_on_a_drive(from) && is_on_a_drive(to);
        if without_name(&from[from_end + 1..], &to[to_end + 1..], any_case) != Some("") {
            break;
        }
        (from, to) = (&from[..from_end], &to[..to_end]);
    }
    moves
}

/// A folder's names, however the text around it separates them: a record holds
/// `E:\gwt`, `E:/gwt`, and `E:\\gwt` inside a quoted text. A drive letter says
/// that the case of the names does not matter.
struct Place<'a> {
    names: Vec<&'a str>,
    any_case: bool,
}

impl<'a> Place<'a> {
    fn new(path: &'a str) -> Self {
        let mut names: Vec<_> = path.split(is_separator).collect();
        let mut first = true;
        // The empty name in front is the root of a path without a drive.
        names.retain(|name| std::mem::take(&mut first) || !name.is_empty());
        Self {
            any_case: is_on_a_drive(path),
            names,
        }
    }

    /// How much of `text` names this folder, when it starts with it.
    fn at_start(&self, text: &str) -> Option<usize> {
        let mut rest = text;
        for (at, name) in self.names.iter().enumerate() {
            if at > 0 {
                let after = rest.trim_start_matches(is_separator);
                if after.len() == rest.len() {
                    return None;
                }
                rest = after;
            }
            rest = without_name(rest, name, self.any_case)?;
        }
        Some(text.len() - rest.len())
    }
}

fn is_on_a_drive(path: &str) -> bool {
    path.as_bytes().get(1) == Some(&b':')
}

/// `text` after `name`, when it starts with it.
fn without_name<'a>(text: &'a str, name: &str, any_case: bool) -> Option<&'a str> {
    if !any_case {
        return text.strip_prefix(name);
    }
    let mut rest = text.chars();
    for expected in name.chars() {
        let found = rest.next()?;
        if found != expected && !found.to_lowercase().eq(expected.to_lowercase()) {
            return None;
        }
    }
    Some(rest.as_str())
}

/// A longer name goes on here, so what stands before it is another folder.
fn name_goes_on(text: &str) -> bool {
    let mut next = text.chars();
    match next.next() {
        Some('.') => next.next().is_some_and(char::is_alphanumeric),
        Some(character) => character.is_alphanumeric() || matches!(character, '-' | '_'),
        None => false,
    }
}

impl Move {
    /// `copy` is `committed` with this folder renamed wherever it is named,
    /// and with nothing else changed.
    fn explains(&self, committed: &str, copy: &str) -> bool {
        let (from, to) = (Place::new(&self.from), Place::new(&self.to));
        // Where the folder is named, it may also have been left as it was.
        let mut left = vec![(committed, copy)];
        while let Some((mut committed, mut copy)) = left.pop() {
            loop {
                let named = from
                    .at_start(committed)
                    .filter(|length| !name_goes_on(&committed[*length..]))
                    .zip(to.at_start(copy));
                let (Some(expected), Some(found)) = (committed.chars().next(), copy.chars().next())
                else {
                    if committed.len() == copy.len() {
                        return true;
                    }
                    break;
                };
                if let Some((from, to)) = named {
                    if expected == found {
                        left.push((&committed[expected.len_utf8()..], &copy[found.len_utf8()..]));
                    }
                    (committed, copy) = (&committed[from..], &copy[to..]);
                } else if expected == found {
                    (committed, copy) =
                        (&committed[expected.len_utf8()..], &copy[found.len_utf8()..]);
                } else {
                    break;
                }
            }
        }
        false
    }
}

/// Collect the texts that differ. `None` when anything else does.
fn differing_texts<'a>(
    committed: &'a Value,
    copy: &'a Value,
    texts: &mut BTreeSet<(&'a str, &'a str)>,
) -> Option<()> {
    match (committed, copy) {
        (Value::String(committed), Value::String(copy)) => {
            if committed != copy {
                texts.insert((committed, copy));
            }
        }
        (Value::Array(committed), Value::Array(copy)) if committed.len() == copy.len() => {
            for (committed, copy) in committed.iter().zip(copy) {
                differing_texts(committed, copy, texts)?;
            }
        }
        (Value::Object(committed), Value::Object(copy)) if committed.len() == copy.len() => {
            for (key, committed) in committed {
                differing_texts(committed, copy.get(key)?, texts)?;
            }
        }
        _ if committed == copy => {}
        _ => return None,
    }
    Some(())
}

/// The one move that explains every difference between the two sides.
fn move_between(committed: &str, copy: &str) -> Option<Move> {
    let committed: Value = serde_json::from_str(committed).ok()?;
    let copy: Value = serde_json::from_str(copy).ok()?;
    let mut texts = BTreeSet::new();
    differing_texts(&committed, &copy, &mut texts)?;
    texts
        .iter()
        .flat_map(|(committed, copy)| moves_between(committed, copy))
        .find(|moved| {
            texts
                .iter()
                .all(|(committed, copy)| moved.explains(committed, copy))
        })
}

/// The repository at `place` is this project's.
fn holds_project(key: &str, place: &str) -> bool {
    let scope = gwt_core::paths::resolve_project_scope(Path::new(place));
    scope.source.identity_resolved() && scope.hash.as_str() == key
}

/// The project's folder on both sides. Where neither has its repository now,
/// the shortest place that explains the difference stands for it.
fn folders(key: &str, moved: &Move) -> RecordFolders {
    let mut folders = None;
    for place in moves_between(&moved.from, &moved.to) {
        let folder = |path: String| RecordFolder {
            found: holds_project(key, &path),
            path: crate::home_path::shown(Path::new(&path)),
        };
        let found = RecordFolders {
            recorded: folder(place.from),
            changed: folder(place.to),
        };
        let here = found.recorded.found || found.changed.found;
        folders = Some(found);
        if here {
            break;
        }
    }
    folders.expect("a move names two places")
}

/// The folder the committed generation named last as the project's.
fn recorded_place(source: &Source) -> Option<String> {
    fn last_in(value: &Value) -> Option<&str> {
        match value {
            Value::Object(fields) => fields
                .get("project_state_root")
                .and_then(Value::as_str)
                .or_else(|| fields.values().filter_map(last_in).next_back()),
            Value::Array(values) => values.iter().filter_map(last_in).next_back(),
            _ => None,
        }
    }
    let committed: Value = serde_json::from_str(&source.after_json).ok()?;
    last_in(&committed).map(str::to_owned)
}

/// Both files of one project's copy, and what they hash to.
struct Copy {
    path: PathBuf,
    mirror: Option<String>,
    floor: Option<String>,
}

impl Copy {
    fn read(key: &str) -> io::Result<Self> {
        let path = prefs_path(key)?;
        Ok(Self {
            mirror: raw(&path)?,
            floor: raw(&path.with_extension("committed.json"))?,
            path,
        })
    }

    /// Whether every reader and writer refuses this copy.
    fn is_refused(&self, source: &Source) -> bool {
        let unknown = |contents: &Option<String>, before: &str| {
            contents.as_deref() != Some(source.after_json.as_str()) && {
                let hash = raw_hash(contents.as_deref());
                hash != before && hash != source.after_sha256
            }
        };
        unknown(&self.mirror, &source.before_sha256)
            || unknown(&self.floor, &source.floor_before_sha256)
    }

    /// The move that explains this copy. Its two files have to agree.
    fn moved(&self, source: &Source) -> Option<Move> {
        let mirror = self.mirror.as_deref()?;
        (self.floor.as_deref() == Some(mirror))
            .then(|| move_between(&source.after_json, mirror))
            .flatten()
    }

    fn changed_at(&self) -> Option<String> {
        let written = fs::metadata(&self.path)
            .and_then(|file| file.modified())
            .ok()?;
        let since = written.duration_since(std::time::UNIX_EPOCH).ok()?;
        gwt_core::timestamp::UtcTimestamp::from_unix_seconds(since.as_secs() as i64)
            .map(|at| at.to_rfc3339())
    }

    fn id(&self, source: &Source) -> String {
        fingerprint(&format!(
            "{}\n{}\n{}",
            source.transaction_id,
            raw_hash(self.mirror.as_deref()),
            raw_hash(self.floor.as_deref())
        ))
    }
}

/// The action `agent.registry.status` offers for a refused copy.
pub(super) fn moved_by_hand(key: &str, source: &Source) -> io::Result<bool> {
    Ok(Copy::read(key)?.moved(source).is_some())
}

/// Commit the copy as this project's generation. The generation it replaces
/// stays beside it. The caller holds the source and the registry lock.
pub(super) fn adopt(registry: &mut Registry, key: &str) -> io::Result<()> {
    let copy = Copy::read(key)?;
    let source = registry
        .sources
        .get_mut(key)
        .ok_or_else(|| invalid("Agent source is not enrolled"))?;
    let (Some(_), Some(mirror)) = (copy.moved(source), copy.mirror) else {
        return Err(invalid(
            "adopt_moved_mirror requires a mirror that differs only in where the project's folder is",
        ));
    };
    quarantine(&copy.path, &source.after_json)?;
    let hash = fingerprint(&mirror);
    source.transaction_id = uuid::Uuid::new_v4().to_string();
    source.before_sha256.clone_from(&hash);
    source.before_json = Some(mirror.clone());
    source.floor_before_sha256.clone_from(&hash);
    source.floor_before_json = Some(mirror.clone());
    source.after_sha256 = hash;
    source.after_json = mirror;
    save(registry)
}

fn refused_copy(key: &str) -> io::Result<Option<(Source, Copy)>> {
    let Some(source) = load_proving(Mirrors::Only(key))?
        .filter(|registry| registry.phase == RegistryPhase::Active)
        .and_then(|mut registry| registry.sources.remove(key))
    else {
        return Ok(None);
    };
    let copy = Copy::read(key)?;
    Ok(copy.is_refused(&source).then_some((source, copy)))
}

/// Follow a project whose folder a person moved, without asking.
///
/// Only when nothing but the folder differs, the project is in the folder the
/// copy names, and it is not in the recorded one. A repository in both waits
/// for a person, like anything else ([`record_repair`]). Returns whether it
/// changed the record.
pub(crate) fn follow_moved_project(key: &str) -> io::Result<bool> {
    let Some((source, copy)) = refused_copy(key)? else {
        return Ok(false);
    };
    let Some(folders) = copy.moved(&source).map(|moved| folders(key, &moved)) else {
        return Ok(false);
    };
    if folders.recorded.found || !folders.changed.found {
        return Ok(false);
    }
    if let Err(error) = repair_record(key, &copy.id(&source), RecordSide::Changed) {
        // The window and a daemon start at once: another one may just have
        // followed it too.
        return match refused_copy(key)? {
            None => Ok(true),
            Some(_) => Err(error),
        };
    }
    tracing::info!(
        target: "gwt::storage",
        project = key,
        "the project's folder was moved; its record now names the new folder, and the earlier record stays beside it"
    );
    Ok(true)
}

/// [`follow_moved_project`] for the project an Issues preferences path is of.
pub(crate) fn follow_moved_project_at(path: &Path) {
    let Some(key) = source_key(path) else {
        return;
    };
    if let Err(error) = follow_moved_project(&key) {
        tracing::warn!(target: "gwt::storage", project = key, %error, "the record of a moved project was not updated");
    }
}

/// What a person can repair, when gwt refuses this project's record.
pub fn record_repair(key: &str) -> io::Result<Option<RecordRepairView>> {
    Ok(refused_copy(key)?.map(|(source, copy)| {
        let folders = copy.moved(&source).map(|moved| folders(key, &moved));
        let recorded = match folders {
            Some(_) => None,
            None => recorded_place(&source).map(|path| RecordFolder {
                found: holds_project(key, &path),
                path: crate::home_path::shown(Path::new(&path)),
            }),
        };
        RecordRepairView {
            id: copy.id(&source),
            folders,
            recorded,
            changed_at: copy.changed_at(),
        }
    }))
}

/// Make the record usable again with the side the person keeps. `id` comes from
/// [`record_repair`], so a record that changed since they looked is refused.
///
/// Returns the folder that side names, when it holds the project's repository.
/// Neither folder is touched.
pub fn repair_record(key: &str, id: &str, side: RecordSide) -> io::Result<Option<PathBuf>> {
    ProjectKey::parse(key).map_err(|error| invalid(error.to_string()))?;
    let _sources = source_locks(&BTreeSet::from([key.to_string()]))?;
    let _registry = lock()?;
    let changed = || invalid("The record changed since it was shown. Look at it again.");
    let mut registry = load()?.ok_or_else(changed)?;
    let source = registry.sources.get(key).ok_or_else(changed)?.clone();
    let copy = Copy::read(key)?;
    if registry.phase != RegistryPhase::Active
        || !copy.is_refused(&source)
        || copy.id(&source) != id
    {
        return Err(changed());
    }
    let folder = copy.moved(&source).map(|moved| {
        let RecordFolders { recorded, changed } = folders(key, &moved);
        match side {
            RecordSide::Recorded => recorded,
            RecordSide::Changed => changed,
        }
    });
    confirm_durable()?;
    match side {
        RecordSide::Recorded => replay(&source, &copy.path, &copy.mirror, &copy.floor)?,
        RecordSide::Changed => adopt(&mut registry, key)?,
    }
    Ok(folder
        .filter(|folder| folder.found)
        .map(|folder| crate::home_path::read(&folder.path)))
}

/// Put the committed generation back in both files. What they held and gwt
/// does not know stays beside them.
pub(super) fn replay(
    source: &Source,
    path: &Path,
    mirror: &Option<String>,
    floor: &Option<String>,
) -> io::Result<()> {
    for (file, contents, before) in [
        (path.to_path_buf(), mirror, &source.before_sha256),
        (
            path.with_extension("committed.json"),
            floor,
            &source.floor_before_sha256,
        ),
    ] {
        let hash = raw_hash(contents.as_deref());
        if let Some(contents) = contents
            .as_ref()
            .filter(|_| hash != *before && hash != source.after_sha256)
        {
            quarantine(&file, contents)?;
        }
    }
    publish_verified(source, path)
}

#[cfg(test)]
#[path = "outside_change_tests.rs"]
mod tests;
