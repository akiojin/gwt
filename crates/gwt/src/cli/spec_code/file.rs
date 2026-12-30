//! `spec.read`, `find`, `edit`, `new`, `format`, `merge` and `convert`: a
//! specification file by its rules, so that nobody writes the JSON by hand
//! (SPEC spec-management FR-061 to FR-064).

use std::{collections::BTreeMap, path::Path};

use gwt_core::timestamp::UtcTimestamp;
use gwt_github::{client::ApiError, SpecOpsError};
use gwt_spec_links::{
    format, id_of_path, is_json, spec_name, to_json, Change, Choice, HeaderChange, Note,
};
use serde_json::{json, Value};

use crate::cli::{hook::pm_source_guard::PM_SOURCE_EDIT_SUMMARY, CliEnv};

/// How many entries `spec.find` answers with.
const FOUND: usize = 40;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpecFileCommand {
    /// The outline, or the rules and the sections that are named.
    Read {
        spec: String,
        ids: Vec<String>,
        sections: Vec<String>,
    },
    Find {
        text: String,
        spec: Option<String>,
    },
    Edit {
        spec: String,
        header: HeaderChange,
        changes: Vec<Change>,
        note: String,
        editorial: bool,
    },
    New {
        path: String,
        header: HeaderChange,
        changes: Vec<Change>,
        note: String,
    },
    /// Every file when none is named.
    Format {
        specs: Vec<String>,
    },
    /// Every specification that both sides changed when none is named.
    Merge {
        spec: Option<String>,
        choices: BTreeMap<String, Choice>,
    },
    Convert {
        specs: Vec<String>,
    },
}

pub(in crate::cli) fn run<E: CliEnv>(
    env: &mut E,
    command: SpecFileCommand,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let root = gwt_core::paths::resolve_current_worktree_root(env.repo_path());
    let value = allowed(&command, crate::pm_registry::pm_session_active())
        .and_then(|()| answer(&root, command))
        .map_err(|error| SpecOpsError::from(ApiError::Unexpected(error)))?;
    out.push_str(&value.to_string());
    out.push('\n');
    Ok(0)
}

/// The PM reads a specification and leaves the change to an agent, as with any
/// file of the project (`pm_source_guard`).
fn allowed(command: &SpecFileCommand, pm: bool) -> Result<(), String> {
    let reads = matches!(
        command,
        SpecFileCommand::Read { .. } | SpecFileCommand::Find { .. }
    );
    match pm && !reads {
        true => Err(format!(
            "{PM_SOURCE_EDIT_SUMMARY}. Put what the specification should say into the Issue."
        )),
        false => Ok(()),
    }
}

fn answer(root: &Path, command: SpecFileCommand) -> Result<Value, String> {
    match command {
        SpecFileCommand::Read {
            spec,
            ids,
            sections,
        } => {
            let (path, spec) = open(root, &spec)?;
            if ids.is_empty() && sections.is_empty() {
                let mut found = gwt_spec_links::outline(&spec);
                found["path"] = json!(path);
                found["next"] = json!(
                    "Read the rules you need with `ids`, or a whole section with `sections`."
                );
                return Ok(found);
            }
            let entries = gwt_spec_links::read(&spec, &ids, &sections)
                .map_err(|error| format!("{path}: {error}"))?;
            Ok(json!({
                "path": path,
                "version": spec["version"],
                "revision": spec["revision"],
                "entries": entries,
            }))
        }
        SpecFileCommand::Find { text, spec } => find(root, &text, spec.as_deref()),
        SpecFileCommand::Edit {
            spec,
            header,
            changes,
            note,
            editorial,
        } => {
            let (path, before) = open(root, &spec)?;
            if !is_json(&path) {
                return Err(format!(
                    "{path} is Markdown: change it as text. `spec.convert` makes it JSON, when the person who owns the project wants that"
                ));
            }
            let note = Note {
                text: note,
                date: today(),
                editorial,
                shared: shared_version(root, &path),
            };
            let edited = gwt_spec_links::edit(&before, &header, &changes, &note)
                .map_err(|error| format!("{path}: {error}"))?;
            write(root, &path, &edited.text)?;
            Ok(json!({
                "path": path,
                "version": edited.version,
                "revision": edited.revision,
                "added": edited.added,
            }))
        }
        SpecFileCommand::New {
            path,
            header,
            changes,
            note,
        } => {
            let name = path.strip_prefix("specs/").unwrap_or(&path);
            let path = format!("specs/{}.json", spec_name(name));
            let plain = |c: char| c.is_ascii_alphanumeric() || "-_/".contains(c);
            let id = id_of_path(&path)
                .filter(|_| spec_name(name).chars().all(plain))
                .ok_or("give `spec` as `<area>/<id>`, in letters, digits and hyphens")?;
            if let Some(there) = locate(root, id)? {
                return Err(format!("{there} has the ID already"));
            }
            let area = path.split('/').nth(1).unwrap_or_default();
            let made = gwt_spec_links::create(area, id, &header, &changes, &today(), &note)?;
            write(root, &path, &made.text)?;
            Ok(json!({ "path": path, "added": made.added }))
        }
        SpecFileCommand::Format { specs } => {
            let paths = match specs.is_empty() {
                true => files(root)?
                    .into_iter()
                    .filter(|path| is_json(path))
                    .collect(),
                false => specs
                    .iter()
                    .map(|spec| found(root, spec))
                    .collect::<Result<Vec<_>, _>>()?,
            };
            let mut changed = Vec::new();
            for path in paths {
                if !is_json(&path) {
                    return Err(format!("{path} is Markdown and has no one form"));
                }
                let text = text_of(root, &path)?;
                let whole =
                    format(&value(&path, &text)?).map_err(|error| format!("{path}: {error}"))?;
                if whole != text {
                    write(root, &path, &whole)?;
                    changed.push(path);
                }
            }
            Ok(json!({ "changed": changed }))
        }
        SpecFileCommand::Merge { spec, choices } => merge(root, spec.as_deref(), &choices),
        SpecFileCommand::Convert { specs } => convert(root, &specs),
    }
}

fn today() -> String {
    UtcTimestamp::now().local_datetime().date().to_string()
}

fn text_of(root: &Path, path: &str) -> Result<String, String> {
    std::fs::read_to_string(root.join(path))
        .map_err(|error| format!("{path} could not be read: {error}"))
}

fn write(root: &Path, path: &str, text: &str) -> Result<(), String> {
    let to = root.join(path);
    let folder = to.parent().map_or(Ok(()), std::fs::create_dir_all);
    folder
        .and_then(|()| gwt_core::atomic_file::write_atomic(&to, text.as_bytes()))
        .map_err(|error| format!("{path} could not be written: {error}"))
}

/// A specification file as JSON, whichever form it has.
fn value(path: &str, text: &str) -> Result<Value, String> {
    let json = match is_json(path) {
        true => {
            gwt_spec_links::read_json(text).map_err(|error| format!("{path}: {error}"))?;
            text.to_string()
        }
        false => to_json(path, text).map_err(|error| format!("{path}: {error}"))?,
    };
    serde_json::from_str(&json).map_err(|error| format!("{path}: {error}"))
}

/// The file beside a Markdown specification that binds its rules to files.
fn binding_path(path: &str) -> String {
    format!("{}.bind.yaml", spec_name(path))
}

/// A specification with what its binding file says in its rules. The error
/// names a rule that is bound and not there.
fn bound(mut spec: Value, path: &str, bindings: &str) -> Result<Value, String> {
    let wrong = |reason: String| format!("{}: {reason}", binding_path(path));
    let bindings: Value =
        serde_yaml::from_str(bindings).map_err(|error| wrong(error.to_string()))?;
    let sections = spec["sections"].as_array_mut();
    let mut rules: BTreeMap<String, &mut Value> = sections
        .into_iter()
        .flatten()
        .filter_map(|section| section.get_mut("entries")?.as_array_mut())
        .flatten()
        .filter_map(|entry| Some((entry.get("id")?.as_str()?.to_string(), entry)))
        .collect();
    for kind in ["criteria", "invariants"] {
        for (id, files) in bindings[kind].as_object().into_iter().flatten() {
            let rule = rules
                .get_mut(id)
                .ok_or_else(|| wrong(format!("the specification has no {id}")))?;
            for (key, value) in files.as_object().into_iter().flatten() {
                rule[key] = value.clone();
            }
        }
    }
    Ok(spec)
}

/// The paths of the specifications in the working copy.
fn files(root: &Path) -> Result<Vec<String>, String> {
    crate::spec_code::paths(root)
        .map_err(|error| format!("the specifications could not be read: {error}"))
}

/// The file of a specification that is named by its ID or its path. JSON
/// counts where both forms are there.
fn locate(root: &Path, spec: &str) -> Result<Option<String>, String> {
    let id = id_of_path(spec).unwrap_or(spec);
    let mut own: Vec<String> = files(root)?
        .into_iter()
        .filter(|path| id_of_path(path) == Some(id))
        .collect();
    own.sort_by_key(|path| !is_json(path));
    Ok(own.into_iter().next())
}

fn found(root: &Path, spec: &str) -> Result<String, String> {
    locate(root, spec)?.ok_or_else(|| format!("this project has no specification `{spec}`"))
}

fn open(root: &Path, spec: &str) -> Result<(String, Value), String> {
    let path = found(root, spec)?;
    let spec = value(&path, &text_of(root, &path)?)?;
    Ok((path, spec))
}

fn find(root: &Path, text: &str, spec: Option<&str>) -> Result<Value, String> {
    let words: Vec<String> = text.split_whitespace().map(str::to_string).collect();
    if words.is_empty() {
        return Err("`text` needs a word".to_string());
    }
    let paths = match spec {
        Some(spec) => vec![found(root, spec)?],
        None => files(root)?,
    };
    let mut hits = Vec::new();
    let mut unreadable = Vec::new();
    for path in paths {
        match value(&path, &text_of(root, &path)?) {
            Ok(spec) => {
                for mut hit in gwt_spec_links::find(&spec, &words) {
                    hit["path"] = json!(path);
                    hits.push(hit);
                }
            }
            Err(reason) => unreadable.push(reason),
        }
    }
    let count = hits.len();
    hits.truncate(FOUND);
    let mut out = json!({ "count": count, "entries": hits });
    if !unreadable.is_empty() {
        out["unreadable"] = json!(unreadable);
    }
    Ok(out)
}

fn git(root: &Path, arguments: &[&str]) -> Option<String> {
    crate::spec_code::git(root, arguments)
}

/// A specification as a commit has it, in either form.
fn at_commit(root: &Path, commit: &str, name: &str) -> Result<Option<(String, Value)>, String> {
    for path in [format!("{name}.json"), format!("{name}.md")] {
        let show = |path: &str| git(root, &["show", &format!("{commit}:{path}")]);
        if let Some(text) = show(&path) {
            let spec = value(&path, &text)?;
            let bindings = match is_json(&path) {
                true => None,
                false => show(&binding_path(&path)),
            };
            let spec = match bindings {
                Some(bindings) => bound(spec, &path, &bindings)?,
                None => spec,
            };
            return Ok(Some((path, spec)));
        }
    }
    Ok(None)
}

/// The version and the revision of a file where the branch left the shared
/// one; of the last commit when no shared branch is known.
fn shared_version(root: &Path, path: &str) -> Option<(u64, u64)> {
    let commit = crate::spec_code::merge_base(root).unwrap_or_else(|| "HEAD".to_string());
    let (_, spec) = at_commit(root, &commit, spec_name(path)).ok()??;
    Some((spec["version"].as_u64()?, spec["revision"].as_u64()?))
}

/// What is being brought together: where both began, the work of the branch,
/// and the branch it goes to.
struct Sides {
    base: String,
    ours: String,
    shared: String,
    /// What Git calls the last two.
    names: [&'static str; 2],
}

fn sides(root: &Path) -> Result<Sides, String> {
    let commit = |name: &str| {
        let found = git(root, &["rev-parse", "--verify", "--quiet", name])?;
        Some(found.trim().to_string())
    };
    let head = commit("HEAD").ok_or("this working copy has no commit")?;
    if let Some(shared) = commit("MERGE_HEAD") {
        let base = git(root, &["merge-base", &head, &shared])
            .ok_or("the two branches have no commit in common")?;
        // A branch that others are brought into may have what landed, and the
        // one that comes in not: the numbers of that one move then.
        let (ours, shared, names) = match has_more_that_landed(root, &head, &shared) {
            true => (shared, head, ["MERGE_HEAD", "HEAD"]),
            false => (head, shared, ["HEAD", "MERGE_HEAD"]),
        };
        return Ok(Sides {
            base: base.trim().to_string(),
            ours,
            shared,
            names,
        });
    }
    // A commit that is put onto the shared branch.
    for name in ["REBASE_HEAD", "CHERRY_PICK_HEAD"] {
        if let Some((ours, base)) = commit(name).zip(commit(&format!("{name}^"))) {
            return Ok(Sides {
                base,
                ours,
                shared: head,
                names: [name, "HEAD"],
            });
        }
    }
    Err("no merge, rebase or cherry-pick is under way here".to_string())
}

/// Whether `one` has commits of the shared branch that `other` does not have,
/// and `other` none that `one` lacks.
fn has_more_that_landed(root: &Path, one: &str, other: &str) -> bool {
    let Some(branch) = gwt_git::known_integration_base_branch(root) else {
        return false;
    };
    let landed = |side: &str| {
        let found = git(root, &["merge-base", side, &format!("origin/{branch}")])?;
        Some(found.trim().to_string())
    };
    landed(one).zip(landed(other)).is_some_and(|(one, other)| {
        one != other && git(root, &["merge-base", "--is-ancestor", &other, &one]).is_some()
    })
}

/// The names of the specifications a side changed since the base, also where
/// it changed only the binding file of one.
fn changed(root: &Path, base: &str, side: &str) -> Result<Vec<String>, String> {
    let listed = git(
        root,
        &[
            "diff",
            "--name-only",
            "--no-renames",
            "-z",
            base,
            side,
            "--",
            "specs",
        ],
    )
    .ok_or("git could not compare the two branches")?;
    let mut names: Vec<String> = listed
        .split('\0')
        .filter_map(|path| match path.strip_suffix(".bind.yaml") {
            Some(name) => Some(name.to_string()),
            None => id_of_path(path).map(|_| spec_name(path).to_string()),
        })
        .collect();
    names.dedup();
    Ok(names)
}

fn merge(
    root: &Path,
    spec: Option<&str>,
    choices: &BTreeMap<String, Choice>,
) -> Result<Value, String> {
    let sides = sides(root)?;
    let theirs = changed(root, &sides.base, &sides.shared)?;
    let mut names = changed(root, &sides.base, &sides.ours)?;
    names.retain(|name| theirs.contains(name));
    if let Some(spec) = spec {
        let id = id_of_path(spec).unwrap_or(spec);
        names.retain(|name| name.rsplit('/').next() == Some(id));
        if names.is_empty() {
            return Err(format!("not both sides changed `{spec}`"));
        }
    } else if !choices.is_empty() {
        return Err("`choices` needs the `spec` they are for".to_string());
    }
    let mut merged = Vec::new();
    let mut by_hand = Vec::new();
    let mut refused = Vec::new();
    let one = |name: &str| {
        let read = |commit: &str| at_commit(root, commit, name);
        match (read(&sides.base)?, read(&sides.ours)?, read(&sides.shared)?) {
            (Some(base), Some(ours), Some(shared)) if is_json(&ours.0) || is_json(&shared.0) => {
                merge_one(root, &sides, name, [base, ours, shared], choices).map(Some)
            }
            _ => Ok(None),
        }
    };
    for name in names {
        match one(&name) {
            Ok(Some(done)) => merged.push(done),
            Ok(None) => by_hand.push(name),
            // The others are written, and what is told of them is not lost.
            Err(why) if spec.is_none() => refused.push(json!({ "spec": name, "why": why })),
            Err(why) => return Err(why),
        }
    }
    let [ours, shared] = sides.names;
    let mut out = json!({
        "sides": { "ours": ours, "shared": shared },
        "specs": merged,
        "next": "Where `left` is not empty, nothing is written: read both sides, and run this again with `spec` and `choices`, as in {\"FR-001\": \"ours\"}, \"shared\", or {\"text\": \"…\"} for a text that keeps what both mean. Where `renumbered` is not empty, change the number in the places of `named_in` that mean the rule of `ours`. What is in `refused` is not written: bring it together by hand. Then `git add -A` the files.",
    });
    if !refused.is_empty() {
        out["refused"] = json!(refused);
    }
    if !by_hand.is_empty() {
        out["by_hand"] = json!({
            "specs": by_hand,
            "why": "Markdown on both sides, or not there on one: bring these together as text.",
        });
    }
    Ok(out)
}

fn merge_one(
    root: &Path,
    sides: &Sides,
    name: &str,
    [base, ours, shared]: [(String, Value); 3],
    choices: &BTreeMap<String, Choice>,
) -> Result<Value, String> {
    let path = format!("{name}.json");
    let result = gwt_spec_links::merge(&base.1, &ours.1, &shared.1, choices)
        .map_err(|error| format!("{path}: {error}"))?;
    let mut out = json!({ "path": path });
    if let Some(text) = &result.text {
        write(root, &path, text)?;
        remove_markdown(root, &format!("{name}.md"))?;
        out["version"] = json!(result.version);
        out["revision"] = json!(result.revision);
    } else {
        let left: Vec<Value> = result
            .left
            .iter()
            .map(|left| {
                json!({
                    "key": left.key,
                    "heading": left.heading,
                    "base": left.base,
                    "ours": left.ours,
                    "shared": left.shared,
                })
            })
            .collect();
        out["left"] = json!(left);
    }
    if !result.renumbered.is_empty() {
        out["renumbered"] = json!(result.renumbered);
        let mut places = named_in(root, sides, &path, result.renumbered.keys());
        let own = result.doubtful.iter();
        places.extend(own.map(|place| format!("{path}: {place}")));
        out["named_in"] = json!(places);
    }
    Ok(out)
}

/// Takes a Markdown specification away, with its binding file, once the JSON
/// file has what both say.
fn remove_markdown(root: &Path, path: &str) -> Result<(), String> {
    for path in [path.to_string(), binding_path(path)] {
        let file = root.join(&path);
        if file.is_file() {
            std::fs::remove_file(&file).map_err(|error| format!("{path}: {error}"))?;
        }
    }
    Ok(())
}

/// The lines of the files the branch changed that name one of `ids`.
fn named_in<'a>(
    root: &Path,
    sides: &Sides,
    own: &str,
    ids: impl Iterator<Item = &'a String>,
) -> Vec<String> {
    let changed = git(
        root,
        &[
            "diff",
            "--name-only",
            "--diff-filter=d",
            "-z",
            &sides.base,
            &sides.ours,
        ],
    );
    let mut arguments = vec!["grep", "-n", "-w", "-F", "-I"];
    for id in ids {
        arguments.extend(["-e", id]);
    }
    arguments.extend([sides.ours.as_str(), "--"]);
    let changed = changed.unwrap_or_default();
    let paths: Vec<String> = changed
        .split('\0')
        .filter(|path| !path.is_empty() && spec_name(path) != spec_name(own))
        .map(|path| format!(":(literal){path}"))
        .collect();
    if paths.is_empty() {
        return Vec::new();
    }
    arguments.extend(paths.iter().map(String::as_str));
    let found = git(root, &arguments).unwrap_or_default();
    found
        .lines()
        .filter_map(|line| line.split_once(':'))
        .map(|(_, line)| line.chars().take(200).collect())
        .collect()
}

/// Makes Markdown specifications JSON, with their binding files. Only what is named, and only when git
/// has the text it replaces.
fn convert(root: &Path, specs: &[String]) -> Result<Value, String> {
    let mut ready = Vec::new();
    for spec in specs {
        let path = found(root, spec)?;
        if is_json(&path) {
            return Err(format!("{path} is JSON already"));
        }
        let bindings = Some(binding_path(&path)).filter(|path| root.join(path).is_file());
        for path in std::iter::once(&path).chain(&bindings) {
            let kept = git(root, &["ls-files", "--error-unmatch", "--", path]).is_some()
                && git(root, &["diff", "--quiet", "HEAD", "--", path]).is_some();
            if !kept {
                return Err(format!(
                    "commit {path} first, so that its text stays in the history"
                ));
            }
        }
        let mut spec = value(&path, &text_of(root, &path)?)?;
        if let Some(bindings) = bindings {
            spec = bound(spec, &path, &text_of(root, &bindings)?)?;
        }
        let json = format(&spec).map_err(|error| format!("{path}: {error}"))?;
        ready.push((path, json));
    }
    let mut written = Vec::new();
    for (path, json) in ready {
        let to = format!("{}.json", spec_name(&path));
        write(root, &to, &json)?;
        remove_markdown(root, &path)?;
        written.push(to);
    }
    Ok(json!({
        "written": written,
        "next": "Links to the Markdown file from elsewhere point to nothing now: search for its path.",
    }))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::cli::hook::pm_source_guard::tests::git;

    fn changes(list: Value) -> Vec<Change> {
        serde_json::from_value(list).unwrap()
    }

    fn change(root: &Path, spec: &str, list: Value) -> Value {
        let command = SpecFileCommand::Edit {
            spec: spec.to_string(),
            header: HeaderChange::default(),
            note: list.to_string(),
            changes: changes(list),
            editorial: false,
        };
        answer(root, command).expect("an edit")
    }

    fn commit(root: &Path, name: &str) {
        git(root, &["add", "-A"]);
        git(root, &["commit", "-qm", name]);
    }

    /// A project with one specification, `seat`, that has two rules.
    fn project(folder: &Path) -> PathBuf {
        let root = folder.join("project");
        std::fs::create_dir_all(&root).unwrap();
        git(&root, &["init", "-q", "-b", "develop"]);
        git(&root, &["config", "user.email", "a@example.com"]);
        git(&root, &["config", "user.name", "a"]);
        let command = SpecFileCommand::New {
            path: "core/seat".to_string(),
            header: HeaderChange {
                title: Some("席".to_string()),
                ..HeaderChange::default()
            },
            changes: changes(json!([
                { "section": "機能要件", "text": "席は1つ。" },
                { "section": "機能要件", "text": "席は残る。" },
            ])),
            note: "根拠は #1。".to_string(),
        };
        let made = answer(&root, command).expect("a new one");
        assert_eq!(
            made,
            json!({ "path": "specs/core/seat.json", "added": ["FR-001", "FR-002"] })
        );
        commit(&root, "a specification");
        root
    }

    fn rule(root: &Path, id: &str) -> Value {
        let command = SpecFileCommand::Read {
            spec: "seat".to_string(),
            ids: vec![id.to_string()],
            sections: Vec::new(),
        };
        answer(root, command).expect("the rule")["entries"][0]["text"].clone()
    }

    /// AC-048: written, found and read by its rules, and above the version of
    /// the last commit once.
    #[test]
    fn a_specification_is_written_by_its_rules() {
        let folder = tempfile::tempdir().unwrap();
        let root = project(folder.path());
        let list = json!([{ "section": "機能要件", "text": "席に名前が付く。" }]);
        let done = change(&root, "seat", list);
        assert_eq!(
            (&done["added"], &done["version"]),
            (&json!(["FR-003"]), &json!(2))
        );
        let list = json!([{ "id": "FR-003", "find": "名前", "replace": "番号" }]);
        assert_eq!(change(&root, "specs/core/seat.md", list)["version"], 2);
        assert_eq!(rule(&root, "FR-003"), "席に番号が付く。");

        let command = SpecFileCommand::Find {
            text: "席 番号".to_string(),
            spec: None,
        };
        let found = answer(&root, command).unwrap();
        assert_eq!(
            (&found["count"], &found["entries"][0]["id"]),
            (&json!(1), &json!("FR-003"))
        );
        let format = SpecFileCommand::Format { specs: Vec::new() };
        assert_eq!(answer(&root, format).unwrap()["changed"], json!([]));
        for path in ["seat", "../seat", "core/a/b", "core/a b"] {
            let command = SpecFileCommand::New {
                path: path.to_string(),
                header: HeaderChange::default(),
                changes: Vec::new(),
                note: "一。".to_string(),
            };
            assert!(answer(&root, command).unwrap_err().contains("<area>/<id>"));
        }
        let missing = SpecFileCommand::Format {
            specs: vec!["nothing".to_string()],
        };
        assert!(answer(&root, missing).is_err());
    }

    /// The PM reads and does not write.
    #[test]
    fn the_pm_leaves_the_change_to_an_agent() {
        let format = SpecFileCommand::Format { specs: Vec::new() };
        let find = SpecFileCommand::Find {
            text: "席".to_string(),
            spec: None,
        };
        assert!(allowed(&format, true).is_err());
        assert!(allowed(&format, false).is_ok());
        assert!(allowed(&find, true).is_ok());
    }

    /// AC-049, AC-050, AC-051: both branches change one file. What only one
    /// changed comes together, a number that was taken moves on with the
    /// places that name it, and what both changed waits.
    #[test]
    fn two_branches_come_together() {
        let folder = tempfile::tempdir().unwrap();
        let root = project(folder.path());
        git(&root, &["checkout", "-qb", "work"]);
        let new = json!({ "section": "機能要件", "text": "枝の三つ目の決まり。" });
        change(
            &root,
            "seat",
            json!([{ "id": "FR-001", "text": "席は2つ。" }, new]),
        );
        std::fs::write(root.join("seat.rs"), "// seat FR-003\n").unwrap();
        commit(&root, "work");
        git(&root, &["checkout", "-q", "develop"]);
        let new = json!({ "section": "機能要件", "text": "先に入った三つ目。" });
        change(
            &root,
            "seat",
            json!([{ "id": "FR-001", "text": "席は3つ。" }, new]),
        );
        commit(&root, "landed first");
        git(&root, &["checkout", "-q", "work"]);
        assert!(
            answer(&root, bring(None, &[])).is_err(),
            "nothing is under way"
        );
        begin_merge(&root);

        let left = answer(&root, bring(None, &[])).unwrap();
        let spec = &left["specs"][0];
        assert_eq!(spec["left"][0]["key"], "FR-001");
        assert_eq!(spec["left"][0]["shared"]["text"], "席は3つ。");
        assert_eq!(spec.get("version"), None);

        let choice = ("FR-001", Choice::Ours);
        let done = answer(&root, bring(Some("seat"), &[choice])).unwrap();
        let spec = &done["specs"][0];
        assert_eq!(spec["renumbered"], json!({ "FR-003": "FR-004" }));
        assert_eq!(spec["named_in"], json!(["seat.rs:1:// seat FR-003"]));
        assert_eq!(spec["version"], 3);
        assert_eq!(rule(&root, "FR-001"), "席は2つ。");
        assert_eq!(rule(&root, "FR-003"), "先に入った三つ目。");
        assert_eq!(rule(&root, "FR-004"), "枝の三つ目の決まり。");
    }

    /// AC-049, AC-052: the shared branch became JSON while the work went on in
    /// Markdown. The work is in the JSON file, and the Markdown is gone.
    #[test]
    fn work_in_markdown_goes_into_the_json() {
        let folder = tempfile::tempdir().unwrap();
        let root = project(folder.path());
        let markdown = "---\nid: old\ntitle: 前の形\narea: core\nversion: 1\nrevision: 1\nstatus: current\ndepends_on: []\nissues: []\nsupersedes_issues: []\n---\n\n## 機能要件\n\n- **FR-001**: 一。\n- **FR-002**: 二。\n\n## 変更履歴\n\n- v1 r1（2026-12-01）：初版。\n";
        let old = root.join("specs/core/old.md");
        std::fs::write(&old, markdown).unwrap();
        let bindings = root.join("specs/core/old.bind.yaml");
        let bind = "spec: old\ncriteria:\n  FR-001:\n    impl:\n      - src/old.rs\n";
        std::fs::write(&bindings, bind).unwrap();
        let convert = SpecFileCommand::Convert {
            specs: vec!["old".to_string()],
        };
        let error = answer(&root, convert.clone()).unwrap_err();
        assert!(error.contains("commit"), "{error}");
        commit(&root, "markdown");
        git(&root, &["checkout", "-qb", "work"]);
        let changed = markdown
            .replace("二。", "二を直す。")
            .replace("version: 1", "version: 2")
            .replace("- v1", "- v2 r1（2026-12-02）：直す。\n- v1");
        std::fs::write(&old, changed).unwrap();
        commit(&root, "work");
        git(&root, &["checkout", "-q", "develop"]);
        let done = answer(&root, convert).unwrap();
        assert_eq!(done["written"], json!(["specs/core/old.json"]));
        assert!(!old.exists());
        commit(&root, "json");
        git(&root, &["checkout", "-q", "work"]);
        begin_merge(&root);

        let done = answer(&root, bring(None, &[])).unwrap();
        assert_eq!(done["specs"][0]["version"], 2);
        assert!(!old.exists() && !bindings.exists());
        let (path, spec) = open(&root, "old").unwrap();
        assert_eq!(path, "specs/core/old.json");
        let rules = &spec["sections"][0]["entries"];
        assert_eq!(rules[0]["impl"], json!(["src/old.rs"]));
        assert_eq!(rules[1]["text"], "二を直す。");
    }

    /// A number that has landed keeps its rule, whichever side is checked out:
    /// the branch that others are brought into may have it already.
    #[test]
    fn a_number_that_landed_stays_whichever_side_is_checked_out() {
        let folder = tempfile::tempdir().unwrap();
        let root = project(folder.path());
        git(&root, &["branch", "work"]);
        let new = json!([{ "section": "機能要件", "text": "先に入った三つ目。" }]);
        change(&root, "seat", new);
        commit(&root, "landed first");
        git(&root, &["remote", "add", "origin", "."]);
        git(&root, &["fetch", "-q", "origin", "develop"]);
        git(&root, &["checkout", "-q", "work"]);
        let new = json!([{ "section": "機能要件", "text": "枝の決まりはこれ。" }]);
        change(&root, "seat", new);
        commit(&root, "work");
        // Several branches are brought together on one that has develop.
        git(&root, &["checkout", "-qb", "together", "develop"]);
        std::fs::write(root.join("other.rs"), "\n").unwrap();
        commit(&root, "another branch");
        merge_of(&root, "work");

        let done = answer(&root, bring(None, &[])).unwrap();
        assert_eq!(
            done["specs"][0]["renumbered"],
            json!({ "FR-003": "FR-004" })
        );
        assert_eq!(
            done["sides"],
            json!({ "ours": "MERGE_HEAD", "shared": "HEAD" })
        );
        assert_eq!(rule(&root, "FR-003"), "先に入った三つ目。");
        assert_eq!(rule(&root, "FR-004"), "枝の決まりはこれ。");
    }

    /// The binding file is a part of a Markdown specification: a branch that
    /// changed only that is not left out once the other side is JSON.
    #[test]
    fn a_binding_alone_goes_into_the_json() {
        let folder = tempfile::tempdir().unwrap();
        let root = project(folder.path());
        let markdown = "---\nid: old\ntitle: 前の形\narea: core\nversion: 1\nrevision: 1\nstatus: current\ndepends_on: []\nissues: []\nsupersedes_issues: []\n---\n\n## 機能要件\n\n- **FR-001**: 一。\n\n## 変更履歴\n\n- v1 r1（2026-12-01）：初版。\n";
        std::fs::write(root.join("specs/core/old.md"), markdown).unwrap();
        let bindings = root.join("specs/core/old.bind.yaml");
        let bind = "spec: old\ncriteria:\n  FR-001:\n    impl:\n      - src/old.rs\n";
        std::fs::write(&bindings, bind).unwrap();
        commit(&root, "markdown");
        git(&root, &["checkout", "-qb", "work"]);
        std::fs::write(&bindings, format!("{bind}      - src/new.rs\n")).unwrap();
        commit(&root, "work");
        git(&root, &["checkout", "-q", "develop"]);
        let specs = vec!["old".to_string()];
        answer(&root, SpecFileCommand::Convert { specs }).unwrap();
        commit(&root, "json");
        git(&root, &["checkout", "-q", "work"]);
        begin_merge(&root);

        let done = answer(&root, bring(None, &[])).unwrap();
        assert_eq!(done["specs"][0]["path"], "specs/core/old.json");
        assert!(!bindings.exists());
        let (_, spec) = open(&root, "old").unwrap();
        let rules = &spec["sections"][0]["entries"];
        assert_eq!(rules[0]["impl"], json!(["src/old.rs", "src/new.rs"]));
    }

    /// One specification that cannot be brought together does not hide what is
    /// told of the others, which are written.
    #[test]
    fn a_refused_specification_does_not_hide_the_others() {
        let folder = tempfile::tempdir().unwrap();
        let root = project(folder.path());
        let twice = root.join("specs/core/alone.json");
        let seat = std::fs::read_to_string(root.join("specs/core/seat.json")).unwrap();
        let mut alone: Value = serde_json::from_str(&seat).unwrap();
        alone["id"] = json!("alone");
        let first = alone["sections"][0].clone();
        alone["sections"].as_array_mut().unwrap().push(first);
        let write = |title: &str| {
            let mut spec = alone.clone();
            spec["title"] = json!(title);
            std::fs::write(&twice, format(&spec).unwrap()).unwrap();
        };
        write("一");
        commit(&root, "two specifications");
        git(&root, &["checkout", "-qb", "work"]);
        write("二");
        let new = json!([{ "section": "機能要件", "text": "枝の三つ目の決まり。" }]);
        change(&root, "seat", new);
        commit(&root, "work");
        git(&root, &["checkout", "-q", "develop"]);
        write("三");
        let new = json!([{ "section": "機能要件", "text": "先に入った三つ目。" }]);
        change(&root, "seat", new);
        commit(&root, "landed first");
        git(&root, &["checkout", "-q", "work"]);
        begin_merge(&root);

        let done = answer(&root, bring(None, &[])).unwrap();
        assert_eq!(
            done["specs"][0]["renumbered"],
            json!({ "FR-003": "FR-004" })
        );
        assert_eq!(done["refused"][0]["spec"], "specs/core/alone");
        let why = done["refused"][0]["why"].as_str().unwrap();
        assert!(why.contains("twice"), "{why}");
        assert!(answer(&root, bring(Some("alone"), &[])).is_err());
    }

    fn bring(spec: Option<&str>, choices: &[(&str, Choice)]) -> SpecFileCommand {
        SpecFileCommand::Merge {
            spec: spec.map(str::to_string),
            choices: choices
                .iter()
                .map(|(key, choice)| (key.to_string(), choice.clone()))
                .collect(),
        }
    }

    /// Leaves the merge open, as a conflict does.
    fn begin_merge(root: &Path) {
        merge_of(root, "develop");
    }

    fn merge_of(root: &Path, branch: &str) {
        gwt_core::process::hidden_command("git")
            .args(["merge", "--no-commit", "--no-ff", branch])
            .current_dir(root)
            .output()
            .expect("git runs");
    }
}
