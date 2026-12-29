use std::{
    collections::{BTreeSet, HashMap, HashSet},
    ffi::OsString,
    fs,
    path::{Component, Path, PathBuf},
    sync::OnceLock,
};

#[cfg(windows)]
use std::os::windows::fs::MetadataExt;

use ignore::{
    gitignore::{Gitignore, GitignoreBuilder},
    Match,
};
use serde::Deserialize;

const INDEX_PATH_POLICY_SOURCE: &str = include_str!("../../runtime/index_path_policy.json");
/// Names what Git keeps but a search leaves out. ripgrep reads the same file.
const IGNORE_FILE: &str = ".ignore";
static INDEX_PATH_POLICY: OnceLock<IndexPathPolicy> = OnceLock::new();

#[cfg(test)]
thread_local! {
    static PATH_CANONICALIZE_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[derive(Debug, Clone, Deserialize)]
pub struct IndexPathPolicy {
    // Keep this required u32 in the deserialization contract even though path
    // matching does not inspect it; removing it would accept missing or non-u32 values.
    #[allow(dead_code)]
    pub schema_version: u32,
    pub max_file_size: u64,
    pub allow_paths: HashSet<String>,
    pub deny_root_prefixes: HashSet<String>,
    pub deny_directory_names: HashSet<String>,
    pub deny_file_extensions: HashSet<String>,
    pub binary_extensions: HashSet<String>,
}

/// What the project itself keeps out of the index: `info/exclude`, the
/// `.gitignore` files and the `.ignore` files.
#[derive(Debug, Clone)]
pub struct ProjectIgnoreMatcher {
    /// From the weakest to the strongest: the last scope that names a path decides.
    scopes: Vec<IgnoreScope>,
    /// How many of them, the weakest, are Git's own.
    of_git: usize,
}

/// The rules of one folder, named from the project root.
#[derive(Debug, Clone)]
struct IgnoreScope {
    base: PathBuf,
    rules: Gitignore,
}

impl ProjectIgnoreMatcher {
    fn is_ignored(&self, root: &Path, path: &Path) -> bool {
        self.hides(
            &relative_path(root, path),
            path.is_dir(),
            &mut HashMap::new(),
        )
    }

    /// Read the rules of a folder whose parents were read before.
    fn add_folder(&mut self, root: &Path, folder: &Path) {
        let file = |name: &str| root.join(folder).join(name);
        if let Some(scope) = ignore_scope(root, folder, &file(".gitignore")) {
            self.scopes.insert(self.of_git, scope);
            self.of_git += 1;
        }
        self.scopes
            .extend(ignore_scope(root, folder, &file(IGNORE_FILE)));
    }

    /// As in Git and ripgrep, nothing below an ignored folder comes back.
    /// `folders` keeps the answer for the folders already asked about.
    fn hides(&self, relative: &Path, is_dir: bool, folders: &mut HashMap<PathBuf, bool>) -> bool {
        if let Some(parent) = relative.parent().filter(|it| !it.as_os_str().is_empty()) {
            let hidden = match folders.get(parent) {
                Some(hidden) => *hidden,
                None => {
                    let hidden = self.hides(parent, true, folders);
                    folders.insert(parent.to_path_buf(), hidden);
                    hidden
                }
            };
            if hidden {
                return true;
            }
        }
        for scope in self.scopes.iter().rev() {
            // A folder's own rules are about what is in it, never about itself.
            let Some(inside) = relative
                .strip_prefix(&scope.base)
                .ok()
                .filter(|inside| !inside.as_os_str().is_empty())
            else {
                continue;
            };
            match scope.rules.matched(inside, is_dir) {
                Match::Ignore(_) => return true,
                Match::Whitelist(_) => return false,
                Match::None => {}
            }
        }
        false
    }
}

pub fn default_index_path_policy() -> IndexPathPolicy {
    INDEX_PATH_POLICY
        .get_or_init(|| {
            serde_json::from_str(INDEX_PATH_POLICY_SOURCE)
                .expect("bundled index_path_policy.json must be valid")
        })
        .clone()
}

pub fn build_project_ignore_matcher(root: &Path) -> ProjectIgnoreMatcher {
    let policy = default_index_path_policy();
    let root = dunce::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let mut folders = Vec::new();
    collect_folders(&policy, &root, &root, &mut folders);
    matcher_of_folders(&root, &folders)
}

/// `folders` are named from `root`, a folder before what is in it.
///
/// The order is ripgrep's: any `.ignore` is stronger than any `.gitignore`,
/// which is stronger than `info/exclude`, and a deeper file is stronger than
/// the same kind of file above it.
fn matcher_of_folders(root: &Path, folders: &[PathBuf]) -> ProjectIgnoreMatcher {
    let info_exclude =
        git_info_exclude_path(root).and_then(|file| ignore_scope(root, Path::new(""), &file));
    let scopes_of = |name: &'static str| {
        folders
            .iter()
            .filter_map(move |folder| ignore_scope(root, folder, &root.join(folder).join(name)))
    };
    let mut scopes: Vec<_> = info_exclude
        .into_iter()
        .chain(scopes_of(".gitignore"))
        .collect();
    let of_git = scopes.len();
    scopes.extend(scopes_of(IGNORE_FILE));
    ProjectIgnoreMatcher { scopes, of_git }
}

impl IndexPathPolicy {
    pub fn is_indexable_path(
        &self,
        matcher: &ProjectIgnoreMatcher,
        root: &Path,
        path: &Path,
    ) -> bool {
        if self.is_allowlisted(root, path) {
            return true;
        }
        if self.is_builtin_denied_path(root, path) {
            return false;
        }
        !matcher.is_ignored(root, path)
    }

    pub fn is_builtin_denied_path(&self, root: &Path, path: &Path) -> bool {
        let rel = relative_path(root, path);
        self.is_builtin_denied_relative_path(&rel, path)
    }

    /// Filter one inventory without reopening its root for every candidate.
    /// Resolve reparse targets afresh; metadata is shared only within this operation.
    pub fn filter_builtin_denied_paths(
        &self,
        root: &Path,
        mut paths: Vec<PathBuf>,
    ) -> Vec<PathBuf> {
        let canonical_root = dunce::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        let ordinary_root = fs::symlink_metadata(root).is_ok_and(|metadata| {
            #[cfg(windows)]
            if metadata.file_attributes() & 0x400 != 0 {
                return false;
            }
            metadata.is_dir()
        });
        let mut ordinary_directories = HashMap::new();
        paths.retain(|path| {
            // A path of ordinary directories and an ordinary file under an
            // ordinary root resolves to itself: its relative form is already
            // the canonical one, whether the policy keeps or denies it.
            if ordinary_root {
                if let Ok(relative) = path.strip_prefix(root) {
                    if ordinary_batch_path(root, relative, &mut ordinary_directories) {
                        return !self.is_builtin_denied_relative_path(relative, path);
                    }
                }
            }
            let rel = relative_path_with_canonical_root(root, &canonical_root, path);
            !self.is_builtin_denied_relative_path(&rel, path)
        });
        paths
    }

    /// Apply the project's `.ignore` files to an inventory that Git has already
    /// filtered, without reading anything more for a project that has none.
    ///
    /// `.ignore` can also bring back what `.gitignore` hides. `ignored_by_git`
    /// is asked for that, a wholly ignored folder as one path, only when a
    /// `.ignore` file has such a rule.
    pub fn apply_ignore_files<E>(
        &self,
        root: &Path,
        mut paths: Vec<PathBuf>,
        ignored_by_git: impl FnOnce() -> Result<Vec<PathBuf>, E>,
    ) -> Result<Vec<PathBuf>, E> {
        let mut folders = BTreeSet::from([PathBuf::new()]);
        for path in &paths {
            let mut relative = path.strip_prefix(root).unwrap_or(path);
            while let Some(parent) = relative.parent() {
                if !folders.insert(parent.to_path_buf()) {
                    break;
                }
                relative = parent;
            }
        }
        let folders: Vec<_> = folders.into_iter().collect();
        let ignore_files: Vec<_> = folders
            .iter()
            .filter_map(|folder| ignore_scope(root, folder, &root.join(folder).join(IGNORE_FILE)))
            .collect();
        if ignore_files.is_empty() {
            return Ok(paths);
        }
        let brings_back = ignore_files
            .iter()
            .any(|scope| scope.rules.num_whitelists() > 0);
        let mut matcher = if brings_back {
            matcher_of_folders(root, &folders)
        } else {
            ProjectIgnoreMatcher {
                scopes: ignore_files,
                of_git: 0,
            }
        };
        let mut known = HashMap::new();
        paths.retain(|path| {
            !matcher.hides(path.strip_prefix(root).unwrap_or(path), false, &mut known)
        });
        if brings_back {
            let mut looked_at: HashSet<_> = folders.into_iter().collect();
            let mut left = ignored_by_git()?;
            while let Some(path) = left.pop() {
                let Ok(kind) = fs::symlink_metadata(&path).map(|it| it.file_type()) else {
                    continue;
                };
                let relative = path.strip_prefix(root).unwrap_or(&path);
                // Git listed nothing else in such a folder, so its own rules are
                // still unread: a tool often keeps its folder out with a
                // `.gitignore` of `*`.
                let unread: Vec<_> = relative
                    .ancestors()
                    .skip(1)
                    .take_while(|folder| !looked_at.contains(*folder))
                    .map(Path::to_path_buf)
                    .collect();
                for folder in unread.into_iter().rev() {
                    matcher.add_folder(root, &folder);
                    looked_at.insert(folder);
                }
                if self.is_builtin_denied_relative_path(relative, &path)
                    || matcher.hides(relative, kind.is_dir(), &mut known)
                {
                    continue;
                }
                if kind.is_dir() {
                    left.extend(
                        fs::read_dir(&path)
                            .into_iter()
                            .flatten()
                            .flatten()
                            .map(|it| it.path()),
                    );
                } else if kind.is_file() {
                    paths.push(path);
                }
            }
            paths.sort();
            paths.dedup();
        }
        Ok(paths)
    }

    fn is_builtin_denied_relative_path(&self, rel: &Path, path: &Path) -> bool {
        let mut normal_components = rel.components().filter_map(|component| match component {
            Component::Normal(part) => part.to_str(),
            _ => None,
        });

        if let Some(first) = normal_components.next() {
            if self.deny_root_prefixes.contains(first) {
                return true;
            }
            if self.deny_directory_names.contains(first) {
                return true;
            }
        }

        for component in normal_components {
            if self.deny_directory_names.contains(component) {
                return true;
            }
        }

        path.extension()
            .and_then(|extension| extension.to_str())
            .map(|extension| format!(".{}", extension.to_ascii_lowercase()))
            .is_some_and(|extension| self.deny_file_extensions.contains(&extension))
    }

    pub fn is_allowlisted(&self, root: &Path, path: &Path) -> bool {
        self.allow_paths
            .contains(&normalize_rel_path(&relative_path(root, path)))
    }
}

fn ordinary_batch_path(
    root: &Path,
    relative: &Path,
    directories: &mut HashMap<PathBuf, HashSet<OsString>>,
) -> bool {
    let mut parent = root.to_path_buf();
    for component in relative.components() {
        let Component::Normal(name) = component else {
            return false;
        };
        let names = directories.entry(parent.clone()).or_insert_with(|| {
            let mut names = HashSet::new();
            if let Ok(entries) = fs::read_dir(&parent) {
                for entry in entries.flatten() {
                    #[cfg(windows)]
                    let ordinary = entry.metadata().is_ok_and(|metadata| {
                        (metadata.is_file() || metadata.is_dir())
                            && metadata.file_attributes() & 0x400 == 0
                    });
                    // Unix directory entries can report the type without opening the file.
                    #[cfg(not(windows))]
                    let ordinary = entry
                        .file_type()
                        .is_ok_and(|kind| kind.is_file() || kind.is_dir());
                    if ordinary {
                        names.insert(entry.file_name());
                    }
                }
            }
            names
        });
        if !names.contains(name) {
            return false;
        }
        parent.push(name);
    }
    true
}

fn collect_folders(
    policy: &IndexPathPolicy,
    root: &Path,
    folder: &Path,
    folders: &mut Vec<PathBuf>,
) {
    folders.push(folder.strip_prefix(root).unwrap_or(folder).to_path_buf());
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|kind| kind.is_dir())
            && !policy.is_builtin_denied_path(root, &path)
        {
            collect_folders(policy, root, &path, folders);
        }
    }
}

fn ignore_scope(root: &Path, base: &Path, file: &Path) -> Option<IgnoreScope> {
    if !file.is_file() {
        return None;
    }
    let mut builder = GitignoreBuilder::new(root.join(base));
    let _ = builder.add(file);
    let rules = builder.build().ok()?;
    Some(IgnoreScope {
        base: base.to_path_buf(),
        rules,
    })
}

fn git_info_exclude_path(root: &Path) -> Option<PathBuf> {
    let output = crate::process::hidden_command("git")
        .arg("-C")
        .arg(root)
        .arg("rev-parse")
        .arg("--git-path")
        .arg("info/exclude")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let path = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if path.is_empty() {
        return None;
    }
    let path = PathBuf::from(path);
    Some(if path.is_absolute() {
        path
    } else {
        root.join(path)
    })
}

fn relative_path(root: &Path, path: &Path) -> PathBuf {
    let canonical_root = dunce::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    relative_path_with_canonical_root(root, &canonical_root, path)
}

fn relative_path_with_canonical_root(root: &Path, canonical_root: &Path, path: &Path) -> PathBuf {
    #[cfg(test)]
    PATH_CANONICALIZE_CALLS.with(|calls| calls.set(calls.get() + 1));
    let canonical_path = dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    canonical_path
        .strip_prefix(canonical_root)
        .unwrap_or(path.strip_prefix(root).unwrap_or(path))
        .to_path_buf()
}

fn normalize_rel_path(path: &Path) -> String {
    path.components()
        .filter_map(|component| match component {
            Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_path_batch_skips_canonicalizing_ordinary_denied_files() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join(".gwt/work/events");
        fs::create_dir_all(&parent).unwrap();
        let paths = [parent.join("first.jsonl"), parent.join("second.jsonl")].to_vec();
        for path in &paths {
            fs::write(path, "event").unwrap();
        }
        let before = PATH_CANONICALIZE_CALLS.with(|calls| calls.get());
        assert!(default_index_path_policy()
            .filter_builtin_denied_paths(dir.path(), paths)
            .is_empty());
        let calls = PATH_CANONICALIZE_CALLS.with(|calls| calls.get() - before);
        assert_eq!(calls, 0, "ordinary denied files must not be canonicalized");
    }

    /// Issue #8121: the index poll filters every tracked file of every
    /// worktree. A path made of ordinary directories and an ordinary file is
    /// its own canonical form, kept or denied.
    #[test]
    fn builtin_path_batch_skips_canonicalizing_ordinary_kept_files() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("src/nested");
        fs::create_dir_all(&source).unwrap();
        let kept = [source.join("first.rs"), source.join("second.rs")].to_vec();
        for path in &kept {
            fs::write(path, "fn main() {}").unwrap();
        }
        let missing = source.join("deleted.rs");
        let mut paths = kept.clone();
        paths.push(missing.clone());
        let before = PATH_CANONICALIZE_CALLS.with(|calls| calls.get());
        let filtered = default_index_path_policy().filter_builtin_denied_paths(dir.path(), paths);
        let calls = PATH_CANONICALIZE_CALLS.with(|calls| calls.get() - before);
        assert_eq!(filtered, [kept, vec![missing]].concat());
        assert_eq!(calls, 1, "only the path that is not on disk is resolved");
    }
}
