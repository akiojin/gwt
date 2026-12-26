//! Bootstrap and repair the shared project-index runtime under `~/.gwt/runtime`.

use std::{
    cmp::Reverse,
    ffi::{OsStr, OsString},
    fs,
    path::{Component, Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use crate::{GwtError, Result};
use sha2::{Digest, Sha256};

const RUNNER_SOURCE: &str = include_str!("../runtime/chroma_index_runner.py");
const INDEX_PATH_POLICY_SOURCE: &str = include_str!("../runtime/index_path_policy.json");
const REQUIREMENTS_SOURCE: &str = include_str!("../runtime/project_index_requirements.txt");
const INDEX_PATH_POLICY_FILE: &str = "index_path_policy.json";
const REQUIREMENTS_FILE: &str = "project_index_requirements.txt";
const RUNTIME_MANIFEST_FILE: &str = "project_index_runtime_manifest.json";
/// Exists from the start of an install until it succeeded, and holds why the
/// last try failed.
const INSTALL_MARKER_FILE: &str = "search_tools_installing";
const DOWNLOADS_DIR: &str = "search_tools_downloads";
/// Free space an install needs to start: what it took on the computer that
/// was measured (Linux: 6.4 GB of tools and 3.2 GB of downloads), rounded up.
/// Elsewhere there are no GPU libraries for other computers in it.
const INSTALL_FREE_BYTES: u64 = if cfg!(target_os = "linux") {
    12_000_000_000
} else {
    5_000_000_000
};
const VERSIONED_RUNNER_DIR: &str = "runners";
const VERSIONED_VENV_DIR: &str = "venvs";
/// Reports the version, then the executable that is really running.
const PYTHON_VERSION_SNIPPET: &str =
    "import sys; print(f'{sys.version_info.major}.{sys.version_info.minor}'); print(sys.executable)";
/// Python minors that `project_index_requirements.txt` can be installed on.
///
/// Issue #8954: the newest interpreter on PATH may have no onnxruntime wheel
/// yet, and a venv made with it can never become usable. Raise the upper bound
/// only after every pinned requirement resolves on that Python version.
const SUPPORTED_PYTHON_MINORS: std::ops::RangeInclusive<u32> = 10..=14;
/// What the search needs, as a person reads it.
pub const SUPPORTED_PYTHON_VERSIONS: &str = "Python 3.10 to 3.14";
const PROJECT_INDEX_RUNTIME_ERROR_PREFIX: &str = "[gwt-project-index-runtime]";
const PROJECT_INDEX_PYTHON_INSTALL_REQUIRED_PREFIX: &str = "[gwt-project-index-python-install]";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct BootstrapPython {
    program: PathBuf,
    prefix_args: &'static [&'static str],
}

#[derive(Debug, Clone)]
struct PythonCandidate {
    executable: String,
    prefix_args: &'static [&'static str],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectIndexRuntimeErrorKind {
    RuntimeUnavailable,
    PythonInstallRequired,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectIndexRuntimeReport {
    pub runner_updated: bool,
    pub policy_updated: bool,
    pub requirements_updated: bool,
    pub manifest_updated: bool,
    pub venv_created: bool,
    pub venv_rebuilt: bool,
    pub dependencies_installed: bool,
    pub runner_smoke_tested: bool,
    pub runner_hash: String,
    pub policy_hash: String,
    pub requirements_hash: String,
}

pub fn ensure_project_index_runtime() -> Result<ProjectIndexRuntimeReport> {
    ensure_project_index_runtime_with(&crate::paths::gwt_home(), &RealProvisioner)
        .map_err(wrap_project_index_runtime_error)
}

/// Return the content-addressed runner path for this binary's bundled runtime.
///
/// Older gwt processes may still rewrite the legacy shared runner path under
/// `~/.gwt/runtime/chroma_index_runner.py`. Newer code executes this versioned
/// copy after `ensure_project_index_runtime`, so concurrent older processes
/// cannot downgrade the runner underneath an in-flight search.
/// The tools that search needs are not in place on this computer yet. The
/// first install is large and takes minutes, so a screen says so meanwhile.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MissingSearchTools {
    /// Why the last try failed; `None` before it and while one runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<String>,
}

pub fn missing_search_tools() -> Option<MissingSearchTools> {
    missing_search_tools_in(&crate::paths::gwt_home())
}

fn missing_search_tools_in(gwt_home: &Path) -> Option<MissingSearchTools> {
    let marker = crate::paths::gwt_runtime_dir_from(gwt_home).join(INSTALL_MARKER_FILE);
    let told = std::fs::read_to_string(marker).ok();
    if told.is_none() && venv_python_path(&project_index_venv_dir_from(gwt_home)).exists() {
        return None;
    }
    Some(MissingSearchTools {
        failure: told.filter(|reason| !reason.is_empty()),
    })
}

pub fn project_index_runner_path() -> PathBuf {
    project_index_runner_path_from(&crate::paths::gwt_home())
}

/// Return this binary's bundled project-index runner content hash without
/// mutating the shared runtime directory.
pub fn bundled_project_index_runner_hash() -> String {
    content_hash(RUNNER_SOURCE)
}

/// Return the shared project-index runtime manifest path.
pub fn project_index_runtime_manifest_path() -> PathBuf {
    crate::paths::gwt_runtime_dir().join(RUNTIME_MANIFEST_FILE)
}

/// Return the Python executable for this binary's content-addressed index venv.
pub fn project_index_python_path() -> PathBuf {
    project_index_python_path_from(&crate::paths::gwt_home())
}

trait RuntimeProvisioner {
    fn find_python(&self) -> Result<BootstrapPython>;
    fn create_venv(&self, python: &BootstrapPython, venv_dir: &Path) -> Result<()>;
    fn install_requirements(&self, venv_python: &Path, requirements: &Path) -> Result<()>;
    /// `None` when the free space is not known.
    fn free_bytes(&self, dir: &Path) -> Option<u64>;
    fn probe_chromadb(&self, venv_python: &Path) -> Result<()>;
    fn probe_runner(&self, venv_python: &Path, runner_script: &Path) -> Result<()>;
}

struct RealProvisioner;

impl RuntimeProvisioner for RealProvisioner {
    fn find_python(&self) -> Result<BootstrapPython> {
        find_bootstrap_python().map_err(GwtError::Other)
    }

    fn create_venv(&self, python: &BootstrapPython, venv_dir: &Path) -> Result<()> {
        let mut args = os_args(python.prefix_args);
        args.extend([
            OsString::from("-m"),
            OsString::from("venv"),
            venv_dir.as_os_str().to_os_string(),
        ]);
        run_checked(&python.program, &args, "python -m venv")
    }

    fn install_requirements(&self, venv_python: &Path, requirements: &Path) -> Result<()> {
        // The downloads are as large as half of what they install. They stay
        // for another try after a failure, and go once the tools are in.
        let downloads = requirements.with_file_name(DOWNLOADS_DIR);
        run_checked(
            venv_python,
            &[
                OsString::from("-m"),
                OsString::from("pip"),
                OsString::from("install"),
                OsString::from("--disable-pip-version-check"),
                OsString::from("--cache-dir"),
                downloads.as_os_str().to_os_string(),
                OsString::from("-r"),
                requirements.as_os_str().to_os_string(),
            ],
            "pip install -r",
        )?;
        let _ = std::fs::remove_dir_all(&downloads);
        Ok(())
    }

    fn free_bytes(&self, dir: &Path) -> Option<u64> {
        fs2::available_space(dir).ok()
    }

    fn probe_chromadb(&self, venv_python: &Path) -> Result<()> {
        run_checked(
            venv_python,
            &[OsString::from("-c"), OsString::from("import chromadb")],
            "python -c import chromadb",
        )
    }

    fn probe_runner(&self, venv_python: &Path, runner_script: &Path) -> Result<()> {
        run_checked(
            venv_python,
            &[
                runner_script.as_os_str().to_os_string(),
                OsString::from("--action"),
                OsString::from("probe"),
            ],
            "project index runner probe",
        )
    }
}

fn ensure_project_index_runtime_with(
    gwt_home: &Path,
    provisioner: &impl RuntimeProvisioner,
) -> Result<ProjectIndexRuntimeReport> {
    crate::operation_deadline::ensure_remaining("project index runtime ensure")?;
    let mut report = ProjectIndexRuntimeReport::default();
    let runtime_dir = crate::paths::gwt_runtime_dir_from(gwt_home);
    let legacy_runner_path = crate::paths::gwt_runtime_runner_path_from(gwt_home);
    let runner_path = project_index_runner_path_from(gwt_home);
    let legacy_policy_path = runtime_dir.join(INDEX_PATH_POLICY_FILE);
    let versioned_policy_path = runner_path.with_file_name(INDEX_PATH_POLICY_FILE);
    let requirements_path = runtime_dir.join(REQUIREMENTS_FILE);
    let venv_dir = project_index_venv_dir_from(gwt_home);

    crate::paths::ensure_dir(&runtime_dir)?;
    let legacy_runner_updated = write_if_changed(&legacy_runner_path, RUNNER_SOURCE)?;
    let versioned_runner_updated = write_if_changed(&runner_path, RUNNER_SOURCE)?;
    report.runner_updated = legacy_runner_updated || versioned_runner_updated;
    let legacy_policy_updated = write_if_changed(&legacy_policy_path, INDEX_PATH_POLICY_SOURCE)?;
    let versioned_policy_updated =
        write_if_changed(&versioned_policy_path, INDEX_PATH_POLICY_SOURCE)?;
    report.policy_updated = legacy_policy_updated || versioned_policy_updated;
    report.requirements_updated = write_if_changed(&requirements_path, REQUIREMENTS_SOURCE)?;
    report.runner_hash = content_hash(RUNNER_SOURCE);
    report.policy_hash = content_hash(INDEX_PATH_POLICY_SOURCE);
    report.requirements_hash = content_hash(REQUIREMENTS_SOURCE);
    report.manifest_updated = write_if_changed(
        &runtime_dir.join(RUNTIME_MANIFEST_FILE),
        &runtime_manifest_contents(&report),
    )?;

    let venv_python = venv_python_path(&venv_dir);

    // Phase 70 FR-393 (Issue #3264): successful probes are cached for 24h
    // keyed by runner hash / requirements hash / venv python identity, so
    // every status / bootstrap / search stops paying two cold Python starts.
    let probe_cache = runtime_dir.join(PROBE_CACHE_FILE);
    if !report.requirements_updated && probe_cache_is_valid(&probe_cache, &report, &venv_python) {
        report.runner_smoke_tested = true;
        return Ok(report);
    }
    // Cross-process single-flight: hold the kernel probe lock while creating,
    // installing, probing, and rebuilding, so that no other process finds a
    // half-made venv and deletes it. Revalidate the cache after acquiring it —
    // another process may have finished the same work while we waited.
    let _probe_lock = acquire_probe_lock(&runtime_dir)?;
    if probe_cache_is_valid(&probe_cache, &report, &venv_python) {
        report.runner_smoke_tested = true;
        return Ok(report);
    }
    let _ = std::fs::remove_file(&probe_cache);
    if missing_search_tools_in(gwt_home).is_some() {
        std::fs::write(runtime_dir.join(INSTALL_MARKER_FILE), "")?;
    }
    let provisioned = provision_search_tools(
        gwt_home,
        provisioner,
        &runtime_dir,
        &requirements_path,
        &runner_path,
        &mut report,
    );
    if let Err(error) = &provisioned {
        if missing_search_tools_in(gwt_home).is_some() {
            let reason = short_reason(&project_index_runtime_error_text(error));
            let _ = std::fs::write(runtime_dir.join(INSTALL_MARKER_FILE), reason);
        }
    }
    let venv_python = provisioned?;
    report.runner_smoke_tested = true;
    write_probe_cache(&probe_cache, &report, &venv_python);

    Ok(report)
}

/// Make the tools whole: create, install, probe, and rebuild once what does
/// not answer. The caller holds the probe lock.
fn provision_search_tools(
    gwt_home: &Path,
    provisioner: &impl RuntimeProvisioner,
    runtime_dir: &Path,
    requirements_path: &Path,
    runner_path: &Path,
    report: &mut ProjectIndexRuntimeReport,
) -> Result<PathBuf> {
    let venv_dir = project_index_venv_dir_from(gwt_home);
    let mut venv_python = venv_python_path(&venv_dir);
    // An install that was cut off left its marker, and tools that are not whole.
    let marker = runtime_dir.join(INSTALL_MARKER_FILE);
    let mut needs_install = report.requirements_updated || marker.exists();
    let install = |venv_python: &Path| -> Result<()> {
        std::fs::write(&marker, "")?;
        ensure_install_space(provisioner.free_bytes(runtime_dir))?;
        provisioner.install_requirements(venv_python, requirements_path)?;
        std::fs::remove_file(&marker)?;
        Ok(())
    };
    if !venv_python.exists() {
        let python = provisioner.find_python()?;
        provisioner.create_venv(&python, &venv_dir)?;
        report.venv_created = true;
        needs_install = true;
        venv_python = venv_python_path(&venv_dir);
    }
    if needs_install {
        install(&venv_python)?;
        report.dependencies_installed = true;
    }

    if let Err(first_probe_error) = provisioner.probe_chromadb(&venv_python) {
        if probe_ran_out_of_time(&first_probe_error) {
            return Err(first_probe_error);
        }
        if venv_dir.exists() {
            remove_runtime_dir_for_rebuild(&venv_dir)?;
        }
        let python = provisioner.find_python()?;
        provisioner.create_venv(&python, &venv_dir)?;
        venv_python = venv_python_path(&venv_dir);
        install(&venv_python)?;
        report.venv_rebuilt = true;
        report.dependencies_installed = true;
        provisioner
            .probe_chromadb(&venv_python)
            .map_err(|_| first_probe_error)?;
    }

    if let Err(first_probe_error) = provisioner.probe_runner(&venv_python, runner_path) {
        if probe_ran_out_of_time(&first_probe_error) {
            return Err(first_probe_error);
        }
        if venv_dir.exists() {
            remove_runtime_dir_for_rebuild(&venv_dir)?;
        }
        let python = provisioner.find_python()?;
        provisioner.create_venv(&python, &venv_dir)?;
        venv_python = venv_python_path(&venv_dir);
        install(&venv_python)?;
        report.venv_rebuilt = true;
        report.dependencies_installed = true;
        if provisioner.probe_chromadb(&venv_python).is_err() {
            return Err(first_probe_error);
        }
        if provisioner.probe_runner(&venv_python, runner_path).is_err() {
            return Err(first_probe_error);
        }
    }
    Ok(venv_python)
}

/// An expired caller deadline says nothing about the venv, which other
/// processes may be using, so it must never trigger a rebuild.
/// An installer repeats everything it did; what went wrong is its last line.
fn short_reason(text: &str) -> String {
    const LONGEST: usize = 400;
    let text = text.trim();
    if text.chars().count() <= LONGEST {
        return text.to_string();
    }
    let last = text.lines().rev().find(|line| !line.trim().is_empty());
    last.unwrap_or(text).trim().chars().take(LONGEST).collect()
}

fn ensure_install_space(free: Option<u64>) -> Result<()> {
    match free {
        Some(free) if free < INSTALL_FREE_BYTES => Err(GwtError::Other(format!(
            "The search tools need {} GB of free disk space to install, and {:.1} GB is free. Free some space; gwt tries again by itself.",
            INSTALL_FREE_BYTES / 1_000_000_000,
            free as f64 / 1_000_000_000.0,
        ))),
        _ => Ok(()),
    }
}

fn probe_ran_out_of_time(error: &GwtError) -> bool {
    matches!(error, GwtError::Io(error) if crate::operation_deadline::is_deadline_expired(error))
}

const PROBE_CACHE_FILE: &str = "probe_cache.json";
const PROBE_LOCK_FILE: &str = "probe.lock";
const PROBE_CACHE_TTL_SECS: u64 = 24 * 3600;

/// Drop the positive probe cache so the next runtime ensure re-probes.
/// Callers invoke this when an actual runner invocation failed (FR-393:
/// invalidate on failure).
pub fn invalidate_project_index_probe_cache() {
    let cache = crate::paths::gwt_runtime_dir().join(PROBE_CACHE_FILE);
    let _ = std::fs::remove_file(cache);
}

fn acquire_probe_lock(runtime_dir: &Path) -> Result<crate::operation_deadline::NamedFileLock> {
    let lock_path = runtime_dir.join(PROBE_LOCK_FILE);
    // Issue #4686 AC-5: the runtime probe runs on hook and launch paths that
    // fail closed, so name the holder rather than reporting a bare deadline.
    crate::operation_deadline::NamedFileLock::acquire(&lock_path, "runtime_probe")
        .map_err(|err| GwtError::Other(format!("acquire probe lock: {err}")))
}

fn venv_python_identity(venv_python: &Path) -> String {
    let modified_ms = std::fs::metadata(venv_python)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0);
    format!("{}:{modified_ms}", venv_python.display())
}

fn probe_cache_is_valid(
    cache_path: &Path,
    report: &ProjectIndexRuntimeReport,
    venv_python: &Path,
) -> bool {
    if !venv_python.exists() {
        return false;
    }
    let Ok(raw) = std::fs::read(cache_path) else {
        return false;
    };
    let Ok(payload) = serde_json::from_slice::<serde_json::Value>(&raw) else {
        return false;
    };
    let field = |key: &str| payload.get(key).and_then(serde_json::Value::as_str);
    if field("runner_hash") != Some(report.runner_hash.as_str())
        || field("requirements_hash") != Some(report.requirements_hash.as_str())
        || field("venv_python_identity") != Some(venv_python_identity(venv_python).as_str())
    {
        return false;
    }
    let verified_at_ms = payload
        .get("verified_at_ms")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0);
    now_ms.saturating_sub(verified_at_ms) < PROBE_CACHE_TTL_SECS * 1000
}

fn write_probe_cache(cache_path: &Path, report: &ProjectIndexRuntimeReport, venv_python: &Path) {
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0);
    let payload = serde_json::json!({
        "schema_version": 1,
        "runner_hash": report.runner_hash,
        "requirements_hash": report.requirements_hash,
        "venv_python_identity": venv_python_identity(venv_python),
        "verified_at_ms": now_ms,
    });
    let _ = std::fs::write(cache_path, payload.to_string());
}

fn content_hash(contents: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(contents.as_bytes());
    hex::encode(hasher.finalize())[..16].to_string()
}

fn runtime_manifest_contents(report: &ProjectIndexRuntimeReport) -> String {
    serde_json::json!({
        "schema_version": 1,
        "runner": {
            "path": format!("{VERSIONED_RUNNER_DIR}/chroma_index_runner-{}.py", report.runner_hash),
            "sha256_16": report.runner_hash,
        },
        "requirements": {
            "path": REQUIREMENTS_FILE,
            "sha256_16": report.requirements_hash,
        },
        "index_path_policy": {
            "path": INDEX_PATH_POLICY_FILE,
            "versioned_path": format!("{VERSIONED_RUNNER_DIR}/{INDEX_PATH_POLICY_FILE}"),
            "sha256_16": report.policy_hash,
        },
        "venv": {
            "path": format!("{VERSIONED_VENV_DIR}/chroma-venv-{}", report.requirements_hash),
        },
    })
    .to_string()
}

fn project_index_runner_path_from(gwt_home: &Path) -> PathBuf {
    let hash = content_hash(RUNNER_SOURCE);
    crate::paths::gwt_runtime_dir_from(gwt_home)
        .join(VERSIONED_RUNNER_DIR)
        .join(format!("chroma_index_runner-{hash}.py"))
}

fn project_index_venv_dir_from(gwt_home: &Path) -> PathBuf {
    let hash = content_hash(REQUIREMENTS_SOURCE);
    crate::paths::gwt_runtime_dir_from(gwt_home)
        .join(VERSIONED_VENV_DIR)
        .join(format!("chroma-venv-{hash}"))
}

fn project_index_python_path_from(gwt_home: &Path) -> PathBuf {
    venv_python_path(&project_index_venv_dir_from(gwt_home))
}

fn remove_runtime_dir_for_rebuild(path: &Path) -> Result<()> {
    match fs::remove_dir_all(path) {
        Ok(()) => return Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(first_error) => {
            let quarantine = runtime_rebuild_quarantine_path(path);
            fs::rename(path, &quarantine).map_err(|rename_error| {
                GwtError::Other(format!(
                    "remove {} failed with {first_error}; rename to {} failed with {rename_error}",
                    path.display(),
                    quarantine.display()
                ))
            })?;
            let _ = fs::remove_dir_all(&quarantine);
        }
    }
    Ok(())
}

fn runtime_rebuild_quarantine_path(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("runtime-dir");
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    path.with_file_name(format!("{name}.rebuild-{}-{millis}", std::process::id()))
}

fn venv_python_path(venv_dir: &Path) -> PathBuf {
    if cfg!(windows) {
        venv_dir.join("Scripts").join("python.exe")
    } else {
        venv_dir.join("bin").join("python3")
    }
}

fn base_python_candidates() -> Vec<PythonCandidate> {
    #[cfg(windows)]
    {
        vec![
            PythonCandidate {
                executable: "python3.13".into(),
                prefix_args: &[],
            },
            PythonCandidate {
                executable: "python3.12".into(),
                prefix_args: &[],
            },
            PythonCandidate {
                executable: "python3.11".into(),
                prefix_args: &[],
            },
            PythonCandidate {
                executable: "python3.10".into(),
                prefix_args: &[],
            },
            PythonCandidate {
                executable: "python3".into(),
                prefix_args: &[],
            },
            PythonCandidate {
                executable: "py".into(),
                prefix_args: &["-3"],
            },
            PythonCandidate {
                executable: "python".into(),
                prefix_args: &[],
            },
        ]
    }

    #[cfg(not(windows))]
    {
        vec![
            PythonCandidate {
                executable: "python3.13".into(),
                prefix_args: &[],
            },
            PythonCandidate {
                executable: "python3.12".into(),
                prefix_args: &[],
            },
            PythonCandidate {
                executable: "python3.11".into(),
                prefix_args: &[],
            },
            PythonCandidate {
                executable: "python3.10".into(),
                prefix_args: &[],
            },
            PythonCandidate {
                executable: "python3".into(),
                prefix_args: &[],
            },
            PythonCandidate {
                executable: "python".into(),
                prefix_args: &[],
            },
        ]
    }
}

fn system_python_candidates() -> Vec<PythonCandidate> {
    let mut candidates = versioned_python_candidates_from_path_env();
    let mut seen: Vec<String> = candidates
        .iter()
        .map(|candidate| candidate.executable.clone())
        .collect();

    for candidate in base_python_candidates() {
        if seen.contains(&candidate.executable) {
            continue;
        }
        seen.push(candidate.executable.clone());
        candidates.push(candidate);
    }

    candidates
}

fn versioned_python_candidates_from_path_env() -> Vec<PythonCandidate> {
    std::env::var_os("PATH")
        .as_ref()
        .map(|path| versioned_python_candidates_from_paths(std::env::split_paths(path)))
        .unwrap_or_default()
}

fn versioned_python_candidates_from_paths<I>(paths: I) -> Vec<PythonCandidate>
where
    I: IntoIterator<Item = PathBuf>,
{
    let mut discovered: Vec<(u32, String)> = Vec::new();

    for dir in paths {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };

        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let file_name = file_name.to_string_lossy();
            let Some(minor) = parse_versioned_python_candidate_name(&file_name) else {
                continue;
            };

            discovered.push((minor, format!("python3.{minor}")));
        }
    }

    discovered.sort_by_key(|item| Reverse(item.0));
    discovered.dedup_by(|left, right| left.1 == right.1);

    discovered
        .into_iter()
        .map(|(_, executable)| PythonCandidate {
            executable,
            prefix_args: &[],
        })
        .collect()
}

fn parse_versioned_python_candidate_name(name: &str) -> Option<u32> {
    let normalized = name.to_ascii_lowercase();
    let normalized = normalized.strip_suffix(".exe").unwrap_or(&normalized);
    let suffix = normalized.strip_prefix("python3.")?;
    if suffix.is_empty() || !suffix.chars().all(|ch| ch.is_ascii_digit()) {
        return None;
    }
    suffix.parse::<u32>().ok()
}

fn parse_python_version(version_str: &str) -> std::result::Result<(u32, u32), String> {
    let parts: Vec<&str> = version_str.trim().split('.').collect();
    if parts.len() < 2 {
        return Err(format!("Unexpected Python version format: {version_str}"));
    }

    let major = parts[0]
        .parse::<u32>()
        .map_err(|_| format!("Invalid Python major version: {}", parts[0]))?;
    let minor = parts[1]
        .parse::<u32>()
        .map_err(|_| format!("Invalid Python minor version: {}", parts[1]))?;
    Ok((major, minor))
}

fn supported_project_index_python_version(major: u32, minor: u32) -> bool {
    major == 3 && SUPPORTED_PYTHON_MINORS.contains(&minor)
}

/// Read the probe output: the version, and the interpreter that printed it.
///
/// A launcher or version-manager shim may be a script, but the interpreter
/// behind it is a program. A script there means that something replaced it.
fn parse_python_probe(stdout: &str) -> std::result::Result<(u32, u32, String), String> {
    let mut lines = stdout.lines().map(str::trim);
    let version = lines.next().unwrap_or_default().to_string();
    let (major, minor) = parse_python_version(&version)?;
    let executable = lines
        .next()
        .filter(|line| !line.is_empty())
        .ok_or_else(|| "the version probe did not name the running interpreter".to_string())?;
    let mut head = [0_u8; 2];
    // Windows Store entries cannot be opened as files, so only a script is refused.
    let is_script = fs::File::open(executable)
        .and_then(|mut file| std::io::Read::read_exact(&mut file, &mut head))
        .is_ok()
        && head == *b"#!";
    if is_script {
        return Err(format!(
            "the version probe named {executable}, which is a script and not Python itself"
        ));
    }
    Ok((major, minor, version))
}

fn is_windows_store_python_alias(path: &Path) -> bool {
    path.components().any(|component| match component {
        Component::Normal(part) => part.to_string_lossy().eq_ignore_ascii_case("WindowsApps"),
        _ => false,
    })
}

fn python_version(
    path: &Path,
    prefix_args: &[&str],
) -> std::result::Result<(u32, u32, String), PythonProbeError> {
    let mut args = os_args(prefix_args);
    args.extend([OsString::from("-c"), OsString::from(PYTHON_VERSION_SNIPPET)]);
    let output = run_silent(path, &args, "python version probe").map_err(|error| {
        PythonProbeError::NotAsked(format!("failed to execute version probe: {error}"))
    })?;

    if !output.success() {
        let stderr = output.stderr.trim().to_string();
        let stdout = output.stdout.trim().to_string();
        let detail = match (stderr.is_empty(), stdout.is_empty()) {
            (true, true) => String::new(),
            (false, true) => stderr,
            (true, false) => stdout,
            (false, false) => format!("{stderr}; stdout: {stdout}"),
        };

        if detail.is_empty() {
            return Err(PythonProbeError::Unusable(format!(
                "version probe exited with {}",
                display_exit_code(output.exit_code)
            )));
        }

        return Err(PythonProbeError::Unusable(format!(
            "version probe exited with {}: {detail}",
            display_exit_code(output.exit_code)
        )));
    }

    parse_python_probe(&output.stdout).map_err(PythonProbeError::Unusable)
}

/// How a person installs a Python the search can use, in a terminal. Linux
/// distributions differ, so there is no one command there. The version is
/// named: a package manager's newest one may be past the supported range.
pub fn python_install_command(os: &str) -> Option<&'static str> {
    match os {
        "macos" => Some("brew install python@3.13"),
        "windows" => Some("winget install --id Python.Python.3.13"),
        _ => None,
    }
}

/// What to say when this machine has no Python for the search
/// (setup-prerequisites-discoverability FR-005): what is needed, how to get it
/// and what comes next. `found` lists what is there and cannot be used.
fn project_index_python_install_guidance(os: &str, found: &[String]) -> String {
    let install = match python_install_command(os) {
        Some(command) => format!("Install it with `{command}`"),
        None => "Install one of them with your system's package manager".to_string(),
    };
    let found = if found.is_empty() {
        String::new()
    } else {
        format!(" Found, but not usable: {}.", found.join("; "))
    };
    format!(
        "Search needs {SUPPORTED_PYTHON_VERSIONS}. {install}, then search again. If gwt still does not find it, quit gwt and open it again.{found}"
    )
}

/// Why a Python on PATH was passed over.
enum PythonProbeError {
    /// It ran and cannot be used.
    Unusable(String),
    /// It could not be asked, for instance because the time was up. This says
    /// nothing about what is installed.
    NotAsked(String),
}

fn find_bootstrap_python() -> std::result::Result<BootstrapPython, String> {
    find_bootstrap_python_with(|name| which::which(name).ok(), python_version)
}

/// The versions of Python on PATH that the search cannot use, when it can use
/// none and has no runtime of its own yet. `None` while nothing is missing, and
/// when one of them could not be asked: that says nothing about what is
/// installed.
pub fn project_index_python_missing() -> Option<Vec<String>> {
    if project_index_python_path().is_file() {
        return None;
    }
    probe_bootstrap_python(|name| which::which(name).ok(), python_version)
        .err()
        .filter(|passed_over| passed_over.all_asked)
        .map(|passed_over| passed_over.issues)
}

/// Every Python on PATH, when the search can use none of them.
struct PassedOverPythons {
    all_asked: bool,
    issues: Vec<String>,
}

fn find_bootstrap_python_with<Resolve, Probe>(
    resolve: Resolve,
    probe: Probe,
) -> std::result::Result<BootstrapPython, String>
where
    Resolve: Fn(&str) -> Option<PathBuf>,
    Probe: Fn(&Path, &[&str]) -> std::result::Result<(u32, u32, String), PythonProbeError>,
{
    let PassedOverPythons { all_asked, issues } = match probe_bootstrap_python(resolve, probe) {
        Ok(python) => return Ok(python),
        Err(passed_over) => passed_over,
    };
    if all_asked {
        return Err(tag_project_index_runtime_error(
            ProjectIndexRuntimeErrorKind::PythonInstallRequired,
            project_index_python_install_guidance(std::env::consts::OS, &issues),
        ));
    }

    let detail = format!(
        "No supported Python bootstrap candidate was usable ({SUPPORTED_PYTHON_VERSIONS}). {}",
        issues.join("; ")
    );
    Err(tag_project_index_runtime_error(
        ProjectIndexRuntimeErrorKind::RuntimeUnavailable,
        detail,
    ))
}

fn probe_bootstrap_python<Resolve, Probe>(
    resolve: Resolve,
    probe: Probe,
) -> std::result::Result<BootstrapPython, PassedOverPythons>
where
    Resolve: Fn(&str) -> Option<PathBuf>,
    Probe: Fn(&Path, &[&str]) -> std::result::Result<(u32, u32, String), PythonProbeError>,
{
    let mut all_asked = true;
    let mut issues: Vec<String> = Vec::new();

    for candidate in system_python_candidates() {
        let Some(path) = resolve(candidate.executable.as_str()) else {
            continue;
        };
        let (major, minor, version) = match probe(&path, candidate.prefix_args) {
            Ok(version) => version,
            Err(error) => {
                let error = match error {
                    PythonProbeError::Unusable(error) => error,
                    PythonProbeError::NotAsked(error) => {
                        all_asked = false;
                        error
                    }
                };
                let alias_note = if is_windows_store_python_alias(&path) {
                    " (launcher entrypoint)"
                } else {
                    ""
                };
                issues.push(format!(
                    "{}{} could not report a usable Python version: {error}",
                    path.display(),
                    alias_note
                ));
                continue;
            }
        };
        if supported_project_index_python_version(major, minor) {
            for issue in &issues {
                tracing::warn!(%issue, "skipped a Python that cannot run the project index");
            }
            return Ok(BootstrapPython {
                program: path,
                prefix_args: candidate.prefix_args,
            });
        }
        issues.push(format!("{} is Python {version}", path.display()));
    }

    Err(PassedOverPythons { all_asked, issues })
}

pub fn project_index_runtime_error_kind(detail: &str) -> Option<ProjectIndexRuntimeErrorKind> {
    if detail.starts_with(PROJECT_INDEX_PYTHON_INSTALL_REQUIRED_PREFIX) {
        return Some(ProjectIndexRuntimeErrorKind::PythonInstallRequired);
    }
    if detail.starts_with(PROJECT_INDEX_RUNTIME_ERROR_PREFIX) {
        return Some(ProjectIndexRuntimeErrorKind::RuntimeUnavailable);
    }
    None
}

pub fn project_index_runtime_error_detail(detail: &str) -> &str {
    detail
        .strip_prefix(PROJECT_INDEX_PYTHON_INSTALL_REQUIRED_PREFIX)
        .or_else(|| detail.strip_prefix(PROJECT_INDEX_RUNTIME_ERROR_PREFIX))
        .unwrap_or(detail)
        .trim_start()
}

/// What a person or an agent reads of a runtime error: without the marker that
/// [`project_index_runtime_error_kind`] goes by.
pub fn project_index_runtime_error_text(error: &GwtError) -> String {
    project_index_runtime_error_detail(&error.to_string()).to_owned()
}

fn tag_project_index_runtime_error(
    kind: ProjectIndexRuntimeErrorKind,
    detail: impl AsRef<str>,
) -> String {
    let prefix = match kind {
        ProjectIndexRuntimeErrorKind::RuntimeUnavailable => PROJECT_INDEX_RUNTIME_ERROR_PREFIX,
        ProjectIndexRuntimeErrorKind::PythonInstallRequired => {
            PROJECT_INDEX_PYTHON_INSTALL_REQUIRED_PREFIX
        }
    };
    format!("{prefix} {}", detail.as_ref())
}

fn wrap_project_index_runtime_error(err: GwtError) -> GwtError {
    let detail = err.to_string();
    if project_index_runtime_error_kind(&detail).is_some() {
        return GwtError::Other(detail);
    }
    GwtError::Other(tag_project_index_runtime_error(
        ProjectIndexRuntimeErrorKind::RuntimeUnavailable,
        detail,
    ))
}

fn write_if_changed(path: &Path, contents: &str) -> Result<bool> {
    match fs::read_to_string(path) {
        Ok(existing) if existing == contents => Ok(false),
        Ok(_) | Err(_) => {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(path, contents)?;
            Ok(true)
        }
    }
}

fn os_args(values: &[&str]) -> Vec<OsString> {
    values.iter().map(OsString::from).collect()
}

fn run_silent(
    program: impl AsRef<OsStr>,
    args: &[OsString],
    label: &str,
) -> std::io::Result<crate::process_console::SpawnOutput> {
    crate::operation_deadline::ensure_remaining(label)?;
    crate::process_console::spawn_logged_blocking(
        &crate::process_console::ProcessConsoleHub::new(),
        crate::process_console::ProcessKind::IndexRunner,
        program.as_ref().to_os_string(),
        args,
        crate::process_console::SpawnOptions::new(label).forward_output(false),
    )
}

fn run_checked(program: impl AsRef<OsStr>, args: &[OsString], label: &str) -> Result<()> {
    let output = run_silent(program, args, label).map_err(GwtError::Io)?;
    if output.success() {
        return Ok(());
    }

    let stderr = output.stderr.trim().to_string();
    let stdout = output.stdout.trim().to_string();
    let detail = if stderr.is_empty() { stdout } else { stderr };
    Err(GwtError::Other(format!(
        "{label} failed with {}: {detail}",
        display_exit_code(output.exit_code)
    )))
}

fn display_exit_code(exit_code: Option<i32>) -> String {
    exit_code.map_or_else(|| "unknown status".to_string(), |code| code.to_string())
}

#[cfg(test)]
mod tests {
    use std::{
        cell::{Cell, RefCell},
        fs,
    };

    use super::*;
    use crate::paths::gwt_runtime_runner_path_from;

    #[derive(Default)]
    struct FakeProvisioner {
        calls: RefCell<Vec<&'static str>>,
        create_venv_prefix_args: RefCell<Vec<&'static str>>,
        fail_probe_once: Cell<bool>,
        fail_runner_probe_once: Cell<bool>,
        time_out_probe: Cell<Option<&'static str>>,
        fail_install_once: Cell<bool>,
        free_bytes: Cell<Option<u64>>,
        python: BootstrapPython,
    }

    impl FakeProvisioner {
        fn new(root: &Path) -> Self {
            let python = root.join("python3");
            fs::write(&python, "#!/bin/sh\n").unwrap();
            Self {
                calls: RefCell::new(Vec::new()),
                create_venv_prefix_args: RefCell::new(Vec::new()),
                fail_probe_once: Cell::new(false),
                fail_runner_probe_once: Cell::new(false),
                time_out_probe: Cell::new(None),
                fail_install_once: Cell::new(false),
                free_bytes: Cell::new(None),
                python: BootstrapPython {
                    program: python,
                    prefix_args: &[],
                },
            }
        }

        fn calls(&self) -> Vec<&'static str> {
            self.calls.borrow().clone()
        }

        /// Another process must not find a half-made venv and rebuild it.
        fn assert_provisioning_is_exclusive(&self) {
            let gwt_home = self.python.program.with_file_name(".gwt");
            let lock = fs::File::open(gwt_home.join("runtime").join(PROBE_LOCK_FILE))
                .expect("provisioning lock");
            assert!(fs2::FileExt::try_lock_exclusive(&lock).is_err());
        }

        fn time_out(&self, probe: &'static str) -> Result<()> {
            if self.time_out_probe.get() == Some(probe) {
                return Err(GwtError::Io(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "process deadline expired",
                )));
            }
            Ok(())
        }
    }

    impl RuntimeProvisioner for FakeProvisioner {
        fn find_python(&self) -> Result<BootstrapPython> {
            self.calls.borrow_mut().push("find_python");
            Ok(self.python.clone())
        }

        fn create_venv(&self, _python: &BootstrapPython, venv_dir: &Path) -> Result<()> {
            self.calls.borrow_mut().push("create_venv");
            *self.create_venv_prefix_args.borrow_mut() = _python.prefix_args.to_vec();
            self.assert_provisioning_is_exclusive();
            let venv_python = venv_python_path(venv_dir);
            fs::create_dir_all(venv_python.parent().unwrap()).unwrap();
            fs::write(venv_python, "#!/bin/sh\n").unwrap();
            Ok(())
        }

        fn install_requirements(&self, _venv_python: &Path, requirements: &Path) -> Result<()> {
            self.calls.borrow_mut().push("install_requirements");
            self.assert_provisioning_is_exclusive();
            assert!(requirements.exists());
            if self.fail_install_once.replace(false) {
                let log = "Collecting a part\n".repeat(50);
                return Err(GwtError::Other(format!("{log}the network went away\n")));
            }
            Ok(())
        }

        fn free_bytes(&self, _dir: &Path) -> Option<u64> {
            self.free_bytes.get()
        }

        fn probe_chromadb(&self, _venv_python: &Path) -> Result<()> {
            self.calls.borrow_mut().push("probe_chromadb");
            self.time_out("probe_chromadb")?;
            if self.fail_probe_once.replace(false) {
                return Err(GwtError::Other("probe failed".into()));
            }
            Ok(())
        }

        fn probe_runner(&self, _venv_python: &Path, runner_script: &Path) -> Result<()> {
            self.calls.borrow_mut().push("probe_runner");
            self.time_out("probe_runner")?;
            assert!(runner_script.exists());
            if self.fail_runner_probe_once.replace(false) {
                return Err(GwtError::Other("runner probe failed".into()));
            }
            Ok(())
        }
    }

    /// semantic-search-infrastructure FR-450: tools whose install did not end
    /// are missing, with the reason, and the next try installs them again.
    #[test]
    fn search_tools_are_missing_until_a_whole_install() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join(".gwt");
        let provisioner = FakeProvisioner::new(temp.path());
        let failure = || missing_search_tools_in(&home).expect("missing").failure;
        assert_eq!(failure(), None, "nothing was tried yet");
        provisioner.fail_install_once.set(true);
        assert!(ensure_project_index_runtime_with(&home, &provisioner).is_err());
        assert_eq!(failure().as_deref(), Some("the network went away"));
        let report = ensure_project_index_runtime_with(&home, &provisioner).unwrap();
        assert!(report.dependencies_installed && !report.venv_created);
        assert_eq!(missing_search_tools_in(&home), None);
    }

    /// FR-451
    #[test]
    fn search_tools_are_not_downloaded_onto_a_nearly_full_disk() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join(".gwt");
        let provisioner = FakeProvisioner::new(temp.path());
        provisioner.free_bytes.set(Some(INSTALL_FREE_BYTES - 1));
        let error = ensure_project_index_runtime_with(&home, &provisioner).unwrap_err();
        assert!(error.to_string().contains("free disk space"), "{error}");
        assert!(!provisioner.calls().contains(&"install_requirements"));
        provisioner.free_bytes.set(Some(INSTALL_FREE_BYTES));
        ensure_project_index_runtime_with(&home, &provisioner).unwrap();
        assert_eq!(missing_search_tools_in(&home), None);
    }

    #[test]
    fn ensure_project_index_runtime_writes_assets_and_creates_venv() {
        let root = tempfile::tempdir().unwrap();
        let gwt_home = root.path().join(".gwt");
        let provisioner = FakeProvisioner::new(root.path());

        let report = ensure_project_index_runtime_with(&gwt_home, &provisioner).unwrap();

        assert!(report.runner_updated);
        assert!(report.policy_updated);
        assert!(report.requirements_updated);
        assert!(report.manifest_updated);
        assert!(report.venv_created);
        assert!(report.dependencies_installed);
        assert!(report.runner_smoke_tested);
        assert_eq!(report.runner_hash.len(), 16);
        assert_eq!(report.policy_hash.len(), 16);
        assert_eq!(report.requirements_hash.len(), 16);
        assert!(gwt_runtime_runner_path_from(&gwt_home).exists());
        assert!(project_index_runner_path_from(&gwt_home).exists());
        assert!(gwt_home
            .join("runtime")
            .join(INDEX_PATH_POLICY_FILE)
            .exists());
        assert!(project_index_runner_path_from(&gwt_home)
            .with_file_name(INDEX_PATH_POLICY_FILE)
            .exists());
        assert!(gwt_home
            .join("runtime")
            .join(RUNTIME_MANIFEST_FILE)
            .exists());
        assert!(project_index_python_path_from(&gwt_home).exists());
        assert_eq!(
            provisioner.calls(),
            vec![
                "find_python",
                "create_venv",
                "install_requirements",
                "probe_chromadb",
                "probe_runner"
            ]
        );
    }

    #[test]
    fn ensure_project_index_runtime_skips_reinstall_when_current() {
        let root = tempfile::tempdir().unwrap();
        let gwt_home = root.path().join(".gwt");
        let provisioner = FakeProvisioner::new(root.path());

        let first = ensure_project_index_runtime_with(&gwt_home, &provisioner).unwrap();
        assert!(first.dependencies_installed);

        provisioner.calls.borrow_mut().clear();

        let second = ensure_project_index_runtime_with(&gwt_home, &provisioner).unwrap();
        assert!(!second.runner_updated);
        assert!(!second.policy_updated);
        assert!(!second.requirements_updated);
        assert!(!second.manifest_updated);
        assert!(!second.venv_created);
        assert!(!second.venv_rebuilt);
        assert!(!second.dependencies_installed);
        assert!(second.runner_smoke_tested);
        // Phase 70 FR-393: the positive probe cache is still valid, so no
        // probe Python is spawned at all on the second ensure.
        assert_eq!(provisioner.calls(), Vec::<&'static str>::new());
    }

    #[test]
    fn expired_probe_cache_reprobes_and_refreshes() {
        let root = tempfile::tempdir().unwrap();
        let gwt_home = root.path().join(".gwt");
        let provisioner = FakeProvisioner::new(root.path());

        ensure_project_index_runtime_with(&gwt_home, &provisioner).unwrap();
        provisioner.calls.borrow_mut().clear();

        // Age the cache past its 24h TTL.
        let cache_path = gwt_home.join("runtime").join(PROBE_CACHE_FILE);
        let mut payload: serde_json::Value =
            serde_json::from_slice(&fs::read(&cache_path).unwrap()).unwrap();
        payload["verified_at_ms"] = serde_json::json!(0);
        fs::write(&cache_path, payload.to_string()).unwrap();

        let report = ensure_project_index_runtime_with(&gwt_home, &provisioner).unwrap();
        assert!(report.runner_smoke_tested);
        assert_eq!(provisioner.calls(), vec!["probe_chromadb", "probe_runner"]);

        // A fresh cache was written back: the third ensure skips again.
        provisioner.calls.borrow_mut().clear();
        ensure_project_index_runtime_with(&gwt_home, &provisioner).unwrap();
        assert_eq!(provisioner.calls(), Vec::<&'static str>::new());
    }

    #[test]
    fn mismatched_probe_cache_identity_reprobes() {
        let root = tempfile::tempdir().unwrap();
        let gwt_home = root.path().join(".gwt");
        let provisioner = FakeProvisioner::new(root.path());

        ensure_project_index_runtime_with(&gwt_home, &provisioner).unwrap();
        provisioner.calls.borrow_mut().clear();

        let cache_path = gwt_home.join("runtime").join(PROBE_CACHE_FILE);
        let mut payload: serde_json::Value =
            serde_json::from_slice(&fs::read(&cache_path).unwrap()).unwrap();
        payload["venv_python_identity"] = serde_json::json!("another-python:123");
        fs::write(&cache_path, payload.to_string()).unwrap();

        ensure_project_index_runtime_with(&gwt_home, &provisioner).unwrap();
        assert_eq!(provisioner.calls(), vec!["probe_chromadb", "probe_runner"]);
    }

    #[test]
    fn project_index_runner_path_is_content_addressed() {
        let root = tempfile::tempdir().unwrap();
        let gwt_home = root.path().join(".gwt");

        let runner = project_index_runner_path_from(&gwt_home);

        assert!(runner.ends_with(format!(
            "runtime/runners/chroma_index_runner-{}.py",
            content_hash(RUNNER_SOURCE)
        )));
    }

    #[test]
    fn project_index_python_path_is_content_addressed() {
        let root = tempfile::tempdir().unwrap();
        let gwt_home = root.path().join(".gwt");

        let python = project_index_python_path_from(&gwt_home);

        let suffix = if cfg!(windows) {
            PathBuf::from("runtime")
                .join("venvs")
                .join(format!("chroma-venv-{}", content_hash(REQUIREMENTS_SOURCE)))
                .join("Scripts")
                .join("python.exe")
        } else {
            PathBuf::from("runtime")
                .join("venvs")
                .join(format!("chroma-venv-{}", content_hash(REQUIREMENTS_SOURCE)))
                .join("bin")
                .join("python3")
        };
        assert!(python.ends_with(suffix));
    }

    #[test]
    fn remove_runtime_dir_for_rebuild_removes_non_empty_dir() {
        let root = tempfile::tempdir().unwrap();
        let runtime_dir = root.path().join("runtime-dir");
        fs::create_dir_all(runtime_dir.join("nested")).unwrap();
        fs::write(runtime_dir.join("nested/file.txt"), "stale").unwrap();

        remove_runtime_dir_for_rebuild(&runtime_dir).unwrap();

        assert!(!runtime_dir.exists());
    }

    #[test]
    fn ensure_project_index_runtime_rebuilds_broken_venv() {
        let root = tempfile::tempdir().unwrap();
        let gwt_home = root.path().join(".gwt");
        let provisioner = FakeProvisioner::new(root.path());

        let _ = ensure_project_index_runtime_with(&gwt_home, &provisioner).unwrap();
        provisioner.calls.borrow_mut().clear();
        provisioner.fail_probe_once.set(true);
        // A failed runner invocation invalidates the positive probe cache
        // (FR-393), which is what lets the rebuild path run again.
        fs::remove_file(gwt_home.join("runtime").join(PROBE_CACHE_FILE)).unwrap();

        let report = ensure_project_index_runtime_with(&gwt_home, &provisioner).unwrap();
        assert!(report.venv_rebuilt);
        assert!(report.dependencies_installed);
        assert_eq!(
            provisioner.calls(),
            vec![
                "probe_chromadb",
                "find_python",
                "create_venv",
                "install_requirements",
                "probe_chromadb",
                "probe_runner"
            ]
        );
    }

    #[test]
    fn ensure_project_index_runtime_rebuilds_venv_when_runner_probe_fails() {
        let root = tempfile::tempdir().unwrap();
        let gwt_home = root.path().join(".gwt");
        let provisioner = FakeProvisioner::new(root.path());

        let _ = ensure_project_index_runtime_with(&gwt_home, &provisioner).unwrap();
        provisioner.calls.borrow_mut().clear();
        provisioner.fail_runner_probe_once.set(true);
        // A failed runner invocation invalidates the positive probe cache
        // (FR-393), which is what lets the rebuild path run again.
        fs::remove_file(gwt_home.join("runtime").join(PROBE_CACHE_FILE)).unwrap();

        let report = ensure_project_index_runtime_with(&gwt_home, &provisioner).unwrap();
        assert!(report.venv_rebuilt);
        assert!(report.dependencies_installed);
        assert!(report.runner_smoke_tested);
        assert_eq!(
            provisioner.calls(),
            vec![
                "probe_chromadb",
                "probe_runner",
                "find_python",
                "create_venv",
                "install_requirements",
                "probe_chromadb",
                "probe_runner"
            ]
        );
    }

    #[test]
    fn a_probe_that_runs_out_of_time_keeps_the_venv() {
        for (probe, expected_calls) in [
            ("probe_chromadb", vec!["probe_chromadb"]),
            ("probe_runner", vec!["probe_chromadb", "probe_runner"]),
        ] {
            let root = tempfile::tempdir().unwrap();
            let gwt_home = root.path().join(".gwt");
            let provisioner = FakeProvisioner::new(root.path());

            let _ = ensure_project_index_runtime_with(&gwt_home, &provisioner).unwrap();
            provisioner.calls.borrow_mut().clear();
            provisioner.time_out_probe.set(Some(probe));
            fs::remove_file(gwt_home.join("runtime").join(PROBE_CACHE_FILE)).unwrap();

            let error = ensure_project_index_runtime_with(&gwt_home, &provisioner)
                .expect_err("an expired probe is not a verified runtime");

            assert!(probe_ran_out_of_time(&error), "{error}");
            assert_eq!(provisioner.calls(), expected_calls);
            assert!(project_index_python_path_from(&gwt_home).exists());

            // The next caller with enough time verifies the same venv.
            provisioner.time_out_probe.set(None);
            let report = ensure_project_index_runtime_with(&gwt_home, &provisioner).unwrap();
            assert!(!report.venv_rebuilt);
            assert!(report.runner_smoke_tested);
        }
    }

    #[test]
    fn find_bootstrap_python_with_uses_next_candidate_after_launcher_probe_failure() {
        let windows_store_alias =
            PathBuf::from(r"C:\Users\akiojin\AppData\Local\Microsoft\WindowsApps\python.exe");
        let real_python = PathBuf::from(r"C:\Python313\python.exe");

        let selected = find_bootstrap_python_with(
            |name| match name {
                "python3.13" => Some(windows_store_alias.clone()),
                "python3.12" => Some(real_python.clone()),
                _ => None,
            },
            |path, _| {
                if path == windows_store_alias.as_path() {
                    Err(PythonProbeError::Unusable("windows store alias".into()))
                } else {
                    Ok((3, 12, "3.12".into()))
                }
            },
        )
        .expect("bootstrap python");

        assert_eq!(selected.program, real_python);
    }

    #[test]
    fn find_bootstrap_python_with_accepts_working_windows_store_python() {
        let windows_store_python =
            PathBuf::from(r"C:\Users\akiojin\AppData\Local\Microsoft\WindowsApps\python.exe");

        let selected = find_bootstrap_python_with(
            |name| match name {
                "python3" => Some(windows_store_python.clone()),
                _ => None,
            },
            |_path, _| Ok((3, 13, "3.13".into())),
        )
        .expect("bootstrap python");

        assert_eq!(selected.program, windows_store_python);
    }

    #[test]
    fn find_bootstrap_python_with_falls_back_from_python_39_to_python_310() {
        let unsupported_python = PathBuf::from("/tmp/python3.9");
        let supported_python = PathBuf::from("/tmp/python3.10");

        let selected = find_bootstrap_python_with(
            |name| match name {
                "python3.13" => Some(unsupported_python.clone()),
                "python3.12" => Some(supported_python.clone()),
                _ => None,
            },
            |path, _| {
                if path == unsupported_python.as_path() {
                    Ok((3, 9, "3.9".into()))
                } else {
                    Ok((3, 10, "3.10".into()))
                }
            },
        )
        .expect("bootstrap python");

        assert_eq!(selected.program, supported_python);
    }

    /// Issue #8954 AC-3: a Python newer than the pinned requirements support is
    /// skipped, and the reason stays visible when nothing else is usable.
    #[test]
    fn a_python_newer_than_the_requirements_support_is_skipped() {
        let newest = PathBuf::from("/tmp/python3.15");
        let supported = PathBuf::from("/tmp/python3.11");
        let probe = |path: &Path, _: &[&str]| {
            if path == Path::new("/tmp/python3.15") {
                Ok((3, 15, "3.15".to_string()))
            } else {
                Ok((3, 11, "3.11".to_string()))
            }
        };
        let selected = find_bootstrap_python_with(
            |name| match name {
                "python3.13" => Some(newest.clone()),
                "python3.12" => Some(supported.clone()),
                _ => None,
            },
            probe,
        )
        .expect("bootstrap python");
        assert_eq!(selected.program, supported);

        let error = find_bootstrap_python_with(
            |name| (name == "python3.13").then(|| newest.clone()),
            probe,
        )
        .expect_err("an unsupported Python must not make a venv");
        let detail = project_index_runtime_error_detail(&error);
        assert!(detail.contains("is Python 3.15"), "{detail}");
        assert!(detail.contains("Python 3.10 to 3.14"), "{detail}");
    }

    /// Issue #8954 AC-4: every refused candidate is named, not only the last.
    #[test]
    fn every_refused_python_is_named_in_the_diagnostic() {
        let error = find_bootstrap_python_with(
            |name| match name {
                "python3.13" => Some(PathBuf::from("/tmp/replaced-python")),
                "python3.12" => Some(PathBuf::from("/tmp/python3.9")),
                _ => None,
            },
            |path, _| {
                if path == Path::new("/tmp/replaced-python") {
                    parse_python_probe("").map_err(PythonProbeError::Unusable)
                } else {
                    Ok((3, 9, "3.9".into()))
                }
            },
        )
        .expect_err("no usable candidate");
        assert!(error.contains("/tmp/replaced-python"), "{error}");
        assert!(error.contains("/tmp/python3.9"), "{error}");
    }

    /// Issue #8954 AC-4: a script that claims to be Python is not Python.
    #[test]
    fn a_python_that_is_really_a_script_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("python3.12");
        fs::write(&script, "#!/bin/sh\necho 3.12\n").unwrap();
        let program = dir.path().join("real-python");
        fs::write(&program, b"\x7fELF").unwrap();

        let error = parse_python_probe(&format!("3.12\n{}\n", script.display())).unwrap_err();
        assert!(error.contains("is a script"), "{error}");
        assert_eq!(
            parse_python_probe(&format!("3.12\n{}\n", program.display())).unwrap(),
            (3, 12, "3.12".to_string())
        );
        // A fake that answers the version alone, or with some other text.
        assert!(parse_python_probe("3.12\n").is_err());
        assert!(parse_python_probe("{\"ok\":false}\n").is_err());
    }

    #[test]
    fn find_bootstrap_python_with_returns_install_guidance_when_missing() {
        let error =
            find_bootstrap_python_with(|_| None, |_, _| unreachable!("no candidate should probe"))
                .expect_err("missing python should fail");

        assert_eq!(
            project_index_runtime_error_kind(&error),
            Some(ProjectIndexRuntimeErrorKind::PythonInstallRequired)
        );
        let detail = project_index_runtime_error_detail(&error);
        assert!(detail.contains("Python 3.10 to 3.14"));
        assert!(detail.contains("then search again"));
        assert!(!detail.contains("Found, but"));
    }

    /// setup-prerequisites-discoverability AC-005.
    #[test]
    fn the_python_guidance_names_the_versions_and_one_way_to_install() {
        let mac = project_index_python_install_guidance("macos", &[]);
        assert!(mac.contains("Python 3.10 to 3.14"), "{mac}");
        assert!(mac.contains("`brew install python@3.13`"), "{mac}");
        let windows = project_index_python_install_guidance("windows", &[]);
        assert!(
            windows.contains("`winget install --id Python.Python.3.13`"),
            "{windows}"
        );
        // No one command fits every distribution, so none is made up.
        let linux = project_index_python_install_guidance("linux", &[]);
        assert!(linux.contains("package manager"), "{linux}");
        assert!(!linux.contains('`'), "{linux}");
        for os in ["macos", "windows"] {
            let command = python_install_command(os).unwrap();
            let minor = command.rsplit('.').next().unwrap().parse().unwrap();
            assert!(supported_project_index_python_version(3, minor));
        }
    }

    /// setup-prerequisites-discoverability AC-006: a Python that ran and cannot
    /// be used is as good as none, for instance the macOS stand-in.
    #[test]
    fn find_bootstrap_python_with_asks_to_install_when_the_only_python_does_not_work() {
        let error = find_bootstrap_python_with(
            |name| (name == "python3").then(|| PathBuf::from("/usr/bin/python3")),
            |_, _| {
                Err(PythonProbeError::Unusable(
                    "version probe exited with 1: no developer tools were found".into(),
                ))
            },
        )
        .expect_err("a stand-in should fail");

        assert_eq!(
            project_index_runtime_error_kind(&error),
            Some(ProjectIndexRuntimeErrorKind::PythonInstallRequired)
        );
        let detail = project_index_runtime_error_detail(&error);
        assert!(detail.contains("/usr/bin/python3"), "{detail}");
        assert!(detail.contains("no developer tools"), "{detail}");
    }

    #[test]
    fn find_bootstrap_python_with_asks_for_no_install_when_a_candidate_was_not_asked() {
        let broken_python = PathBuf::from("/tmp/python3");
        let error = find_bootstrap_python_with(
            |name| match name {
                "python3.13" => Some(broken_python.clone()),
                _ => None,
            },
            |_path, _| Err(PythonProbeError::NotAsked("launcher failure".into())),
        )
        .expect_err("broken candidate should fail");

        assert_eq!(
            project_index_runtime_error_kind(&error),
            Some(ProjectIndexRuntimeErrorKind::RuntimeUnavailable)
        );
        let detail = project_index_runtime_error_detail(&error);
        assert!(detail.contains("launcher failure"));
        assert!(!detail.contains("Install it"), "{detail}");
    }

    #[test]
    fn ensure_project_index_runtime_passes_py_launcher_prefix_args_to_create_venv() {
        let root = tempfile::tempdir().unwrap();
        let gwt_home = root.path().join(".gwt");
        let provisioner = FakeProvisioner {
            python: BootstrapPython {
                program: root.path().join("py"),
                prefix_args: &["-3"],
            },
            ..FakeProvisioner::default()
        };
        fs::write(&provisioner.python.program, "#!/bin/sh\n").unwrap();

        let report = ensure_project_index_runtime_with(&gwt_home, &provisioner).unwrap();

        assert!(report.venv_created);
        assert_eq!(
            provisioner.create_venv_prefix_args.borrow().as_slice(),
            &["-3"]
        );
    }

    #[test]
    fn versioned_python_candidates_from_paths_discovers_future_python_minors() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("python3.15"), "").unwrap();
        fs::write(root.path().join("python3.14"), "").unwrap();

        let candidates = versioned_python_candidates_from_paths(vec![root.path().to_path_buf()]);

        assert_eq!(candidates[0].executable, "python3.15");
        assert_eq!(candidates[1].executable, "python3.14");
    }

    #[test]
    fn versioned_python_candidates_from_paths_ignores_non_python_binaries() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("python3-config"), "").unwrap();
        fs::write(root.path().join("python3.11"), "").unwrap();

        let candidates = versioned_python_candidates_from_paths(vec![root.path().to_path_buf()]);

        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].executable, "python3.11");
    }

    #[test]
    fn wrap_project_index_runtime_error_preserves_existing_python_install_marker() {
        let error = GwtError::Other(tag_project_index_runtime_error(
            ProjectIndexRuntimeErrorKind::PythonInstallRequired,
            project_index_python_install_guidance("macos", &[]),
        ));

        let wrapped = wrap_project_index_runtime_error(error);
        let wrapped = wrapped.to_string();
        assert_eq!(
            project_index_runtime_error_kind(&wrapped),
            Some(ProjectIndexRuntimeErrorKind::PythonInstallRequired)
        );
        let detail = project_index_runtime_error_detail(&wrapped);
        assert!(detail.contains("Python 3.10 to 3.14"));
    }

    #[test]
    fn project_index_runtime_error_detail_strips_runtime_prefix() {
        let error = tag_project_index_runtime_error(
            ProjectIndexRuntimeErrorKind::RuntimeUnavailable,
            "pip install -r failed",
        );
        assert_eq!(
            project_index_runtime_error_detail(&error),
            "pip install -r failed"
        );
    }

    #[test]
    fn find_bootstrap_python_with_reports_supported_boundary_version() {
        let python310 = PathBuf::from("/tmp/python3.10");
        let selected = find_bootstrap_python_with(
            |name| match name {
                "python3.13" => Some(python310.clone()),
                _ => None,
            },
            |_path, _| Ok((3, 10, "3.10".into())),
        )
        .expect("python 3.10 should be accepted");

        assert_eq!(selected.program, python310);
    }

    #[test]
    fn find_bootstrap_python_with_asks_to_install_for_too_old_python_only() {
        let python39 = PathBuf::from("/tmp/python3.9");
        let error = find_bootstrap_python_with(
            |name| match name {
                "python3.13" => Some(python39.clone()),
                _ => None,
            },
            |_path, _| Ok((3, 9, "3.9".into())),
        )
        .expect_err("python 3.9 should be rejected");

        assert_eq!(
            project_index_runtime_error_kind(&error),
            Some(ProjectIndexRuntimeErrorKind::PythonInstallRequired)
        );
        let detail = project_index_runtime_error_detail(&error);
        assert!(detail.contains("/tmp/python3.9 is Python 3.9"), "{detail}");
    }

    #[test]
    fn runtime_helper_parsers_cover_versions_aliases_and_wrapping() {
        let venv_python = venv_python_path(Path::new("/tmp/venv"));
        if cfg!(windows) {
            assert!(venv_python.ends_with(Path::new("Scripts").join("python.exe")));
        } else {
            assert!(venv_python.ends_with(Path::new("bin").join("python3")));
        }

        assert_eq!(
            parse_versioned_python_candidate_name("python3.11.exe"),
            Some(11)
        );
        assert_eq!(
            parse_versioned_python_candidate_name("PYTHON3.15"),
            Some(15)
        );
        assert_eq!(parse_versioned_python_candidate_name("python3"), None);
        assert_eq!(parse_versioned_python_candidate_name("python3.x"), None);

        assert_eq!(parse_python_version("3.12.7").unwrap(), (3, 12));
        assert!(parse_python_version("3").is_err());
        assert!(supported_project_index_python_version(3, 10));
        assert!(!supported_project_index_python_version(3, 9));
        assert!(supported_project_index_python_version(3, 14));
        assert!(!supported_project_index_python_version(3, 15));

        assert!(is_windows_store_python_alias(Path::new(
            "/Users/example/AppData/Local/Microsoft/WindowsApps/python.exe"
        )));
        assert!(!is_windows_store_python_alias(Path::new(
            "/usr/bin/python3"
        )));

        assert_eq!(project_index_runtime_error_kind("plain error"), None);
        let wrapped = wrap_project_index_runtime_error(GwtError::Other("boom".into())).to_string();
        assert_eq!(
            project_index_runtime_error_kind(&wrapped),
            Some(ProjectIndexRuntimeErrorKind::RuntimeUnavailable)
        );
        assert_eq!(project_index_runtime_error_detail(&wrapped), "boom");
        assert_eq!(
            project_index_runtime_error_text(&GwtError::Other(wrapped)),
            "boom"
        );
    }

    #[test]
    fn write_if_changed_and_run_checked_cover_updates_and_failures() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("runtime.txt");

        assert!(write_if_changed(&path, "first").unwrap());
        assert!(!write_if_changed(&path, "first").unwrap());
        assert!(write_if_changed(&path, "second").unwrap());
        assert_eq!(fs::read_to_string(&path).unwrap(), "second");

        let (ok_program, ok_args) = if cfg!(windows) {
            (
                OsString::from("cmd"),
                vec![OsString::from("/C"), OsString::from("exit 0")],
            )
        } else {
            (
                OsString::from("sh"),
                vec![OsString::from("-c"), OsString::from("exit 0")],
            )
        };
        run_checked(ok_program, &ok_args, "ok").unwrap();

        let (failing_program, failing_args) = if cfg!(windows) {
            (
                OsString::from("cmd"),
                vec![
                    OsString::from("/C"),
                    OsString::from("echo fail 1>&2 & exit 4"),
                ],
            )
        } else {
            (
                OsString::from("sh"),
                vec![
                    OsString::from("-c"),
                    OsString::from("echo fail >&2; exit 4"),
                ],
            )
        };
        let error = run_checked(failing_program, &failing_args, "failing")
            .unwrap_err()
            .to_string();
        assert!(error.contains("failing failed"));
    }

    #[test]
    fn runtime_command_obeys_ambient_operation_deadline() {
        use crate::operation_deadline::{ScopedOperationClock, ScopedOperationDeadline};

        let (program, args) = if cfg!(windows) {
            (
                OsString::from("cmd"),
                vec![OsString::from("/C"), OsString::from("exit 0")],
            )
        } else {
            (
                OsString::from("sh"),
                vec![OsString::from("-c"), OsString::from("exit 0")],
            )
        };
        // Keep the deadline ahead of host time: only the test-local clock
        // advancing to expiry may reject this otherwise successful command.
        // test-hygiene: allow-wall-clock-deadline Origin of the injected clock, not a wait: an hour ahead of host time so host expiry cannot decide the verdict.
        let start = std::time::Instant::now() + std::time::Duration::from_secs(3600);
        let expiry = start + std::time::Duration::from_millis(150);
        let _clock = ScopedOperationClock::set(start);
        let _deadline = ScopedOperationDeadline::enter(expiry);
        assert!(run_silent(&program, &args, "runtime deadline fixture")
            .expect("runtime helper may run before logical expiry")
            .success());

        let _expired = ScopedOperationClock::set(expiry);
        let error = run_silent(program, &args, "runtime deadline fixture")
            .expect_err("runtime helper must reject at the ambient deadline");

        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
    }

    #[test]
    fn runtime_probe_lock_obeys_ambient_operation_deadline() {
        use crate::operation_deadline::{
            ScopedNamedLockContentionObserver, ScopedOperationClock, ScopedOperationDeadline,
        };
        use fs2::FileExt;

        let root = tempfile::tempdir().expect("tempdir");
        let gwt_home = root.path().join(".gwt");
        let provisioner = FakeProvisioner::new(root.path());
        ensure_project_index_runtime_with(&gwt_home, &provisioner).expect("seed runtime");
        let runtime_dir = crate::paths::gwt_runtime_dir_from(&gwt_home);
        std::fs::remove_file(runtime_dir.join(PROBE_CACHE_FILE)).expect("invalidate probe cache");
        let held = std::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(runtime_dir.join(PROBE_LOCK_FILE))
            .expect("open held probe lock");
        held.lock_exclusive().expect("hold probe lock");
        let (release, released) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            // test-hygiene: allow-wall-clock-deadline Release a stuck fixture lock if its notification is lost; never decides success.
            let requested = released.recv_timeout(crate::deadline_budget::HANG_GUARD);
            FileExt::unlock(&held).expect("release probe lock");
            requested
        });
        let start = std::time::Instant::now();
        let _clock = ScopedOperationClock::set(start);
        // test-hygiene: allow-short-duration Logical expiry is advanced only after real lock contention.
        let budget = std::time::Duration::from_millis(75);
        let expiry = start + budget;
        let _deadline = ScopedOperationDeadline::enter(expiry);
        let expired_clock = std::rc::Rc::new(std::cell::RefCell::new(None));
        let on_contention = expired_clock.clone();
        let _contention =
            ScopedNamedLockContentionObserver::set(&runtime_dir.join(PROBE_LOCK_FILE), move || {
                assert_eq!(crate::operation_deadline::current(), Some(expiry));
                assert_eq!(crate::operation_deadline::now(), start);
                on_contention.replace(Some(ScopedOperationClock::set(expiry)));
            });

        let error = ensure_project_index_runtime_with(&gwt_home, &provisioner)
            .expect_err("contended probe lock must respect the ambient deadline");

        assert!(
            expired_clock.borrow().is_some(),
            "observe real probe lock contention"
        );
        let message = error.to_string();
        assert!(
            message.contains("deadline expired during file lock"),
            "{message}"
        );
        assert!(message.contains("operation=runtime_probe"), "{message}");
        assert!(
            !message.contains("lock_contention=not_observed"),
            "{message}"
        );
        release.send(()).expect("request probe lock release");
        holder
            .join()
            .expect("probe lock watchdog")
            .expect("probe lock released before hang guard");
    }
}
