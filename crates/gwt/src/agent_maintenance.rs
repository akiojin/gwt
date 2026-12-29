//! Host-side installation and updates for the supported agent catalog.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use gwt_agent::{AgentDetector, AgentId, BuiltinAgentDescriptor, LaunchEnvironment};
use gwt_core::process_console::{
    spawn_logged_blocking_with_deadline, ProcessKind, SpawnOptions, SpawnOutput,
};
use serde::{Deserialize, Serialize};

use crate::official_install::{run_install, several_copies, tool_copies};

const METADATA_TIMEOUT: Duration = Duration::from_secs(15);
pub const INSTALL_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaintenanceAction {
    Install,
    Update,
    /// Keep one version for the agents gwt starts, or stop keeping it.
    Keep,
    /// Leave only the copy that the maker's own way installs.
    UseOfficial,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaintenanceResult {
    pub agent_id: String,
    pub action: MaintenanceAction,
    pub before_version: Option<String>,
    pub after_version: Option<String>,
    pub success: bool,
    pub message: String,
}

pub fn latest_version(
    agent_id: &str,
    config_path: &Path,
    cwd: &Path,
) -> Result<Option<String>, String> {
    let descriptor = gwt_agent::builtin_agent_descriptor_for_command(agent_id)
        .ok_or_else(|| "Choose an agent from the supported catalog".to_string())?;
    let environment =
        LaunchEnvironment::from_active_profile(config_path, gwt_agent::LaunchRuntimeTarget::Host)?
            .into_parts();
    latest_with_environment(descriptor, &environment, cwd)
        .map_err(|error| redact_output(&error, &environment.0))
}

/// Only routes whose metadata describes the updater's distribution/channel.
pub fn supports_updates(descriptor: &BuiltinAgentDescriptor) -> bool {
    descriptor.id == AgentId::Antigravity
        || (descriptor.id != AgentId::ClaudeCode && descriptor.distribution.npm_package().is_some())
}

/// Updated with a command of its own, but nothing tells whether there is
/// something newer, so only a person starts it.
pub fn updates_unchecked(descriptor: &BuiltinAgentDescriptor) -> bool {
    descriptor.id == AgentId::Hermes
}

/// Why gwt never updates this tool by itself, for the person to read. `None`
/// when it can (tools-and-accounts FR-039).
pub fn auto_update_refusal(descriptor: &BuiltinAgentDescriptor) -> Option<String> {
    let name = descriptor.display_name;
    if supports_updates(descriptor) {
        None
    } else if descriptor.id == AgentId::ClaudeCode {
        Some(format!("{name} updates itself, so gwt does not update it."))
    } else if updates_unchecked(descriptor) {
        Some(format!("gwt cannot tell whether there is a newer {name}, so it does not look when it starts. You can update it here."))
    } else {
        Some(format!("gwt cannot tell which version of {name} is the newest, so it does not update it. Update it the way its maker describes."))
    }
}

/// How many versions a person can choose from, the newest first.
const OFFERED_VERSIONS: usize = 40;

/// One version of a tool its maker published.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentVersion {
    pub version: String,
    /// When, as the registry says it.
    pub published: String,
}

/// Why gwt cannot keep an earlier version of this tool, for the person to
/// read. `None` when it can (tools-and-accounts FR-040).
pub fn keep_refusal(descriptor: &BuiltinAgentDescriptor) -> Option<String> {
    let name = descriptor.display_name;
    if gwt_agent::kept_route(descriptor).is_some() {
        None
    } else if descriptor.id == AgentId::OpenClaw {
        Some(format!("An earlier {name} may not read what a newer one saved, so gwt does not go back to one."))
    } else if descriptor.id == AgentId::GrokBuild {
        Some(format!("Installing an earlier {name} would replace the one you installed, so gwt does not keep one."))
    } else if descriptor.id == AgentId::QwenCode {
        Some(format!("{name} moves to its newest version by itself, also from an earlier one, so gwt cannot keep it on one."))
    } else {
        Some(format!(
            "The maker of {name} gives gwt no way to install an earlier version."
        ))
    }
}

/// The versions of a tool, the newest first, without the trial ones.
pub fn agent_versions(
    agent_id: &str,
    config_path: &Path,
    cwd: &Path,
) -> Result<Vec<AgentVersion>, String> {
    let descriptor = gwt_agent::builtin_agent_descriptor_for_command(agent_id)
        .ok_or_else(|| "Choose an agent from the supported catalog".to_string())?;
    let route = gwt_agent::kept_route(descriptor)
        .ok_or_else(|| keep_refusal(descriptor).unwrap_or_default())?;
    let environment =
        LaunchEnvironment::from_active_profile(config_path, gwt_agent::LaunchRuntimeTarget::Host)?
            .into_parts();
    let args = [
        "view",
        route.package,
        "time",
        "--json",
        "--fetch-timeout=5000",
        "--fetch-retries=0",
    ]
    .map(str::to_string);
    let output = execute("npm", &args, &environment, cwd, METADATA_TIMEOUT)?;
    if !output.success() {
        return Err(redact_output(
            &format!("Cannot read the versions: {}", process_failure(&output)),
            &environment.0,
        ));
    }
    offered_versions(&output.stdout)
        .ok_or_else(|| "The list of versions could not be read. Try again.".into())
}

fn offered_versions(times: &str) -> Option<Vec<AgentVersion>> {
    let times: HashMap<String, serde_json::Value> = serde_json::from_str(times.trim()).ok()?;
    let mut versions: Vec<_> = times
        .iter()
        .filter_map(|(version, time)| {
            // The list also holds `created` and `modified`.
            let parsed = semver::Version::parse(version).ok()?;
            (parsed.pre.is_empty() && parsed.build.is_empty()).then_some((parsed, time.as_str()?))
        })
        .collect();
    versions.sort_by(|left, right| right.0.cmp(&left.0));
    Some(
        versions
            .into_iter()
            .take(OFFERED_VERSIONS)
            .map(|(version, published)| AgentVersion {
                version: version.to_string(),
                published: published.to_string(),
            })
            .collect(),
    )
}

/// A copy on its way, and the one it takes the place of. Neither is a version,
/// so nothing starts from them.
const ARRIVING_COPY: &str = ".new";
const REPLACED_COPY: &str = ".old";

/// Puts one version of a tool in gwt's own folder and checks that it runs. The
/// installed tool is left as it is, and so is a copy already there until another
/// one runs: agents may be working on it, and it may only have failed to answer
/// just now.
pub fn prepare_kept_version(
    agent_id: &str,
    version: &str,
    config_path: &Path,
    cwd: &Path,
) -> Result<(), String> {
    let descriptor = gwt_agent::builtin_agent_descriptor_for_command(agent_id)
        .ok_or_else(|| "Choose an agent from the supported catalog".to_string())?;
    let route = gwt_agent::kept_route(descriptor)
        .ok_or_else(|| keep_refusal(descriptor).unwrap_or_default())?;
    let directory = gwt_agent::kept_directory(agent_id, version)
        .ok_or_else(|| "Choose one exact version.".to_string())?;
    let environment =
        LaunchEnvironment::from_active_profile(config_path, gwt_agent::LaunchRuntimeTarget::Host)?
            .into_parts();
    let runs = |copy: &Path| {
        let mut env = environment.0.clone();
        gwt_agent::use_copy(&mut env, agent_id, copy.to_path_buf())
            && AgentDetector::detect_by_command_with_environment(
                agent_id,
                &env,
                &environment.1,
                Some(cwd),
            )
            .and_then(|agent| agent.version)
            .and_then(|found| parse_version(&found))
            .is_some_and(|found| semver::Version::parse(version).is_ok_and(|asked| asked == found))
    };
    if runs(&directory) {
        return Ok(());
    }
    let arriving = directory.with_file_name(ARRIVING_COPY);
    // What an interrupted download left would be in npm's way.
    let _ = std::fs::remove_dir_all(&arriving);
    // npm looks for `lib` in the prefix before it makes it.
    std::fs::create_dir_all(arriving.join("lib"))
        .map_err(|error| format!("Cannot make a folder for this version: {error}"))?;
    let args = [
        "install".to_string(),
        "--global".into(),
        "--prefix".into(),
        arriving.to_string_lossy().into_owned(),
        // npm 12 leaves the maker's own install step out unless it is named.
        format!("--allow-scripts={}", route.package),
        format!("{}@{version}", route.package),
    ];
    let installed = execute("npm", &args, &environment, cwd, INSTALL_TIMEOUT).and_then(|output| {
        if !output.success() {
            Err(redact_output(&process_failure(&output), &environment.0))
        } else if !runs(&arriving) {
            Err(format!(
                "{} {version} was downloaded but does not run on this computer.",
                descriptor.display_name
            ))
        } else {
            replace_copy(&arriving, &directory)
                .map_err(|error| format!("The copy of this version is in use: {error}"))
        }
    });
    if installed.is_err() {
        // Only the folder made here.
        let _ = std::fs::remove_dir_all(&arriving);
    }
    installed
}

/// Puts `arriving` where `directory` is, or leaves `directory` as it was.
fn replace_copy(arriving: &Path, directory: &Path) -> std::io::Result<()> {
    let replaced = directory.with_file_name(REPLACED_COPY);
    let _ = std::fs::remove_dir_all(&replaced);
    let had_one = directory.exists();
    if had_one {
        std::fs::rename(directory, &replaced)?;
    }
    if let Err(error) = std::fs::rename(arriving, directory) {
        if had_one {
            std::fs::rename(&replaced, directory)?;
        }
        return Err(error);
    }
    let _ = std::fs::remove_dir_all(&replaced);
    Ok(())
}

/// Takes away gwt's copies of a tool, except the one it keeps now.
pub fn remove_other_kept_versions(agent_id: &str, keep: Option<&str>) {
    let Ok(entries) = std::fs::read_dir(gwt_agent::kept_versions_directory(agent_id)) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_copy = (semver::Version::parse(&name).is_ok()
            || [ARRIVING_COPY, REPLACED_COPY].contains(&name.as_str()))
            && entry.file_type().is_ok_and(|kind| kind.is_dir());
        if is_copy && keep != Some(name.as_str()) {
            if let Err(error) = std::fs::remove_dir_all(entry.path()) {
                tracing::warn!(%error, tool = agent_id, "a kept version could not be removed");
            }
        }
    }
}

/// What [`run_maintenance`] runs.
enum Step {
    /// The maker's own way in ([`run_install`]).
    Install,
    Run(String, Vec<String>),
}

/// Execute only catalog-owned commands. The runtime owns admission against live agents.
pub fn run_maintenance(
    agent_id: &str,
    action: MaintenanceAction,
    config_path: &Path,
    cwd: &Path,
) -> MaintenanceResult {
    let mut result = MaintenanceResult {
        agent_id: agent_id.to_string(),
        action,
        before_version: None,
        after_version: None,
        success: false,
        message: String::new(),
    };
    let Some(descriptor) = gwt_agent::builtin_agent_descriptor_for_command(agent_id) else {
        result.message = "Choose an agent from the supported catalog".into();
        return result;
    };
    let environment = match LaunchEnvironment::from_active_profile(
        config_path,
        gwt_agent::LaunchRuntimeTarget::Host,
    ) {
        Ok(environment) => environment.into_parts(),
        Err(error) => {
            result.message = format!("Cannot load the active Host profile: {error}");
            return result;
        }
    };
    let detected = AgentDetector::detect_by_command_with_environment(
        agent_id,
        &environment.0,
        &environment.1,
        Some(cwd),
    );
    result.before_version = detected.as_ref().and_then(|agent| agent.version.clone());
    let mut installed_path = None;
    let operation = (|| -> Result<String, String> {
        let mut checked_target = None;
        let mut update_source = None;
        let copies = tool_copies(descriptor, &environment.0);
        let step = 'step: {
            match action {
                MaintenanceAction::Keep => {
                    return Err("Choose the version to keep.".into());
                }
                MaintenanceAction::UseOfficial => {
                    return Err("The person switches a tool to its official copy.".into());
                }
                MaintenanceAction::Install => {
                    if copies.iter().any(|copy| !copy.official) {
                        return Err(format!(
                        "{0} is already on this computer, but not from its maker's installer. Restart gwt if you have just installed it, then open {0} under Tools.",
                        descriptor.display_name
                    ));
                    }
                    Step::Install
                }
                MaintenanceAction::Update => {
                    if detected.is_none() {
                        return Err(format!(
                            "{} is not installed. Install it first.",
                            descriptor.display_name
                        ));
                    }
                    if copies.len() > 1 {
                        return Err(several_copies(descriptor.display_name, &copies));
                    }
                    let official = copies.first().is_some_and(|copy| copy.official);
                    if updates_unchecked(descriptor) {
                        let args = vec!["update".into(), "--yes".into()];
                        break 'step Step::Run(descriptor.command.into(), args);
                    }
                    let current = result
                    .before_version
                    .as_deref()
                    .and_then(parse_version)
                    .ok_or_else(|| format!(
                        "Cannot determine the current {} version. Check `{} --version` and PATH before updating.",
                        descriptor.display_name, descriptor.command
                    ))?;
                    let latest = latest_with_environment(descriptor, &environment, cwd)?
                    .ok_or_else(|| format!(
                        "Latest-version metadata is unavailable for {}. Update it manually using its official installation instructions.",
                        descriptor.display_name
                    ))?;
                    let latest_semver = parse_version(&latest).ok_or_else(|| {
                        "Latest-version metadata is not a semantic version".to_string()
                    })?;
                    if !latest_semver.cmp_precedence(&current).is_gt() {
                        result.after_version = result.before_version.clone();
                        return Ok(format!(
                            "Latest · {} · installed {} (latest available {})",
                            descriptor.display_name,
                            result
                                .before_version
                                .as_deref()
                                .unwrap_or("version unavailable"),
                            latest,
                        ));
                    }
                    checked_target = Some(latest_semver);
                    let executable = detected.as_ref().map(|agent| agent.path.as_path());
                    if descriptor.id == AgentId::Antigravity {
                        Step::Run("agy".into(), vec!["update".into()])
                    } else if official
                        && matches!(descriptor.id, AgentId::Codex | AgentId::QwenCode)
                    {
                        // Their installers bring what is there up to date.
                        Step::Install
                    } else if official && descriptor.id == AgentId::OpenClaw {
                        // A gateway of the person's that runs is theirs to restart.
                        let args = ["update", "--yes", "--no-restart"].map(str::to_owned);
                        Step::Run(descriptor.command.into(), args.to_vec())
                    } else if descriptor.id == AgentId::GrokBuild {
                        // Issue #7819: update through the route that owns the
                        // installed binary; npm must not overwrite another
                        // installer's binary or symlink.
                        let package = descriptor.distribution.npm_package().unwrap_or_default();
                        let source = executable.map_or(GrokInstallSource::Other, |path| {
                            grok_install_source(
                                path,
                                package,
                                home_directory(&environment.0).as_deref(),
                            )
                        });
                        update_source = Some(source);
                        match source {
                            GrokInstallSource::OfficialInstaller => Step::Run(
                                descriptor.command.into(),
                                vec!["update".into(), "--version".into(), latest.clone()],
                            ),
                            GrokInstallSource::NpmGlobal => Step::Run(
                                "npm".into(),
                                vec!["install".into(), "-g".into(), format!("{package}@{latest}")],
                            ),
                            GrokInstallSource::Other => {
                                return Err(foreign_install_refusal(
                                    descriptor,
                                    executable,
                                    "npm or the Grok installer (~/.grok)",
                                ));
                            }
                        }
                    } else {
                        let package = descriptor
                            .distribution
                            .npm_package()
                            .ok_or_else(|| "No supported updater is available".to_string())?;
                        // npm would add a second copy beside, say, Homebrew's, and
                        // PATH would keep finding the old one.
                        if !executable.is_some_and(|path| npm_owns(path, package)) {
                            return Err(foreign_install_refusal(descriptor, executable, "npm"));
                        }
                        Step::Run(
                            "npm".into(),
                            vec!["install".into(), "-g".into(), format!("{package}@{latest}")],
                        )
                    }
                }
            }
        };
        let by_script = matches!(step, Step::Install);
        let (output, ran) = match step {
            Step::Install => (run_install(descriptor, &environment, cwd)?, None),
            Step::Run(program, args) => {
                // OpenClaw builds the new version beside the old one first.
                let timeout = match descriptor.id {
                    AgentId::OpenClaw => 3 * INSTALL_TIMEOUT,
                    _ => INSTALL_TIMEOUT,
                };
                (
                    execute(&program, &args, &environment, cwd, timeout)?,
                    Some((program, args)),
                )
            }
        };
        if !output.success() {
            if let (Some(source), Some((program, args))) = (update_source, ran) {
                return Err(format!(
                    "{} update from {} failed. Ran `{}`. {} Next: {}",
                    descriptor.display_name,
                    source.label(),
                    std::iter::once(program.as_str())
                        .chain(args.iter().map(String::as_str))
                        .collect::<Vec<_>>()
                        .join(" "),
                    process_failure(&output),
                    source.next_step(),
                ));
            }
            return Err(format!(
                "{} Check installer prerequisites and the active profile's permissions/PATH, then retry.",
                process_failure(&output)
            ));
        }
        // The installer may have made its folder, or added it to the `PATH`.
        let environment = LaunchEnvironment::from_active_profile(
            config_path,
            gwt_agent::LaunchRuntimeTarget::Host,
        )?
        .into_parts();
        let after = AgentDetector::detect_by_command_with_environment(
            agent_id,
            &environment.0,
            &environment.1,
            Some(cwd),
        ).ok_or_else(|| format!(
            "The installer finished, but {} is not detected. Add `{}` to the active profile's PATH and restart gwt, then try again.",
            descriptor.display_name, descriptor.command
        ))?;
        result.after_version = after.version;
        if action == MaintenanceAction::Install {
            installed_path = Some(after.path);
        }
        if let Some(target) = checked_target {
            let actual = result
                .after_version
                .as_deref()
                .and_then(parse_version)
                .ok_or_else(|| format!(
                    "Cannot verify the updated {} version. Check `{} --version`, the active profile's PATH, and npm global prefix for npm installs, then retry.",
                    descriptor.display_name, descriptor.command
                ))?;
            // The registry can name a version its maker's installer does not
            // give out yet.
            if actual.cmp_precedence(&target).is_lt() && by_script {
                return Err(format!(
                    "The installer of {} still gives {}; {} is not there yet. Try again later.",
                    descriptor.display_name, actual, target
                ));
            }
            if actual.cmp_precedence(&target).is_lt() {
                return Err(format!(
                    "The updater finished, but {} reports {} below checked version {}. Check the active profile's PATH and the updater's installation location (npm global prefix for npm installs), then retry.",
                    descriptor.display_name, actual, target
                ));
            }
        }
        Ok(match action {
            MaintenanceAction::Keep | MaintenanceAction::UseOfficial => String::new(),
            MaintenanceAction::Install => format!(
                "Installed {} · {}",
                descriptor.display_name,
                result
                    .after_version
                    .as_deref()
                    .unwrap_or("version unavailable"),
            ),
            MaintenanceAction::Update if result.before_version == result.after_version => {
                format!(
                    "Latest · {} · {}",
                    descriptor.display_name,
                    result
                        .after_version
                        .as_deref()
                        .unwrap_or("version unavailable"),
                )
            }
            MaintenanceAction::Update => format!(
                "Update finished · {} · {} → {}",
                descriptor.display_name,
                result
                    .before_version
                    .as_deref()
                    .unwrap_or("version unavailable"),
                result
                    .after_version
                    .as_deref()
                    .unwrap_or("version unavailable"),
            ),
        })
    })();
    match operation {
        Ok(message) => {
            result.success = true;
            result.message = message;
        }
        Err(message) => {
            result.message = message;
            // Issue #7819 AC-3: a failed update reports the version that is
            // still installed instead of leaving "after" unknown.
            if action == MaintenanceAction::Update
                && result.after_version.is_none()
                && detected.is_some()
            {
                result.after_version = AgentDetector::detect_by_command_with_environment(
                    agent_id,
                    &environment.0,
                    &environment.1,
                    Some(cwd),
                )
                .and_then(|agent| agent.version);
            }
        }
    }
    result.message = redact_output(&result.message, &environment.0);
    result.before_version = result
        .before_version
        .map(|value| redact_output(&value, &environment.0));
    result.after_version = result
        .after_version
        .map(|value| redact_output(&value, &environment.0));
    if result.success {
        if let Some(path) = installed_path {
            result.message.push_str(". ");
            match register_install_directory_on_shell_path(descriptor, &path, &environment.0) {
                ShellPathRegistration::Registered { files } => result
                    .message
                    .push_str(&shell_path_registered_message(descriptor, &files, true)),
                ShellPathRegistration::AlreadyRegistered { files } => result
                    .message
                    .push_str(&shell_path_registered_message(descriptor, &files, false)),
                ShellPathRegistration::Skipped => {
                    result
                        .message
                        .push_str(&shell_path_guidance(descriptor, &path, &environment.0))
                }
            }
        }
    }
    result
}

/// Who owns an installed `grok` executable (Issue #7819).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GrokInstallSource {
    /// `npm install -g` (the binary resolves into `node_modules/<package>`).
    NpmGlobal,
    /// xAI's own installer, which keeps the binary under `~/.grok`.
    OfficialInstaller,
    /// Anything else; gwt leaves it untouched.
    Other,
}

impl GrokInstallSource {
    fn label(self) -> &'static str {
        match self {
            Self::NpmGlobal => "the npm global install",
            Self::OfficialInstaller => "the Grok installer (~/.grok)",
            Self::Other => "an unrecognized installation",
        }
    }

    fn next_step(self) -> &'static str {
        match self {
            Self::NpmGlobal => "check npm's global prefix and its write permissions in the active profile, then retry.",
            Self::OfficialInstaller => "run `grok update` in a terminal to see the installer's full output, fix the reported problem, then retry.",
            Self::Other => "update it with the tool that installed it.",
        }
    }
}

pub(crate) fn home_directory(environment: &HashMap<String, String>) -> Option<PathBuf> {
    // A shell can set `HOME` to a folder of its own on Windows.
    let names = match cfg!(windows) {
        true => ["USERPROFILE", "HOME"],
        false => ["HOME", "USERPROFILE"],
    };
    names
        .iter()
        .find_map(|key| {
            environment
                .get(*key)
                .filter(|value| !value.is_empty())
                .cloned()
        })
        .or_else(|| gwt_core::env::var("HOME").ok())
        .map(std::path::PathBuf::from)
}

fn foreign_install_refusal(
    descriptor: &BuiltinAgentDescriptor,
    executable: Option<&Path>,
    supported: &str,
) -> String {
    format!(
        "Cannot update {}: {} was not installed by {supported}, so gwt will not overwrite it. Update it with the tool that installed it.",
        descriptor.display_name,
        executable.map_or_else(
            || descriptor.command.to_string(),
            |path| std::fs::canonicalize(path)
                .unwrap_or_else(|_| path.to_path_buf())
                .display()
                .to_string(),
        ),
    )
}

/// Whether npm installed `executable` as part of `package`.
fn npm_owns(executable: &Path, package: &str) -> bool {
    let resolved = std::fs::canonicalize(executable).unwrap_or_else(|_| executable.to_path_buf());
    let package_directory = Path::new("node_modules").join(package);
    // Unix npm links resolve into `node_modules/<package>`; Windows npm shims
    // sit next to `node_modules/<package>` in the npm prefix.
    resolved
        .ancestors()
        .any(|ancestor| ancestor.ends_with(&package_directory))
        || executable
            .parent()
            .is_some_and(|directory| directory.join(&package_directory).is_dir())
}

fn grok_install_source(executable: &Path, package: &str, home: Option<&Path>) -> GrokInstallSource {
    if npm_owns(executable, package) {
        return GrokInstallSource::NpmGlobal;
    }
    let resolved = std::fs::canonicalize(executable).unwrap_or_else(|_| executable.to_path_buf());
    if let Some(home) = home {
        let installer_root = home.join(".grok");
        let canonical_root =
            std::fs::canonicalize(&installer_root).unwrap_or(installer_root.clone());
        if executable.starts_with(&installer_root) || resolved.starts_with(&canonical_root) {
            return GrokInstallSource::OfficialInstaller;
        }
    }
    GrokInstallSource::Other
}

/// Whether the Grok in `root` (`~/.grok`) is one its npm package put there: its
/// install step can put its version over the one of Grok's own installer.
pub(crate) fn grok_is_from_npm(root: &Path) -> bool {
    // Only that installer keeps its downloads, and they stay after npm has put
    // its version in the place once.
    let installers = std::fs::read_dir(root.join("downloads")).is_ok_and(|entries| {
        entries
            .flatten()
            .any(|entry| entry.file_name().to_string_lossy().starts_with("grok"))
    });
    if installers {
        false
    } else if cfg!(windows) {
        // A copy there, so only the settings tell who made it.
        std::fs::read_to_string(root.join("config.toml"))
            .ok()
            .and_then(|text| text.parse::<toml::Table>().ok())
            .and_then(|config| Some(config.get("cli")?.get("installer")?.as_str()? == "npm"))
            .unwrap_or(true)
    } else {
        // npm links `grok` to `grok-<version>` beside it.
        std::fs::read_link(root.join("bin").join("grok")).is_ok_and(|target| {
            target
                .to_str()
                .and_then(|name| name.strip_prefix("grok-"))
                .is_some_and(|version| semver::Version::parse(version).is_ok())
        })
    }
}

fn version_check_command(descriptor: &BuiltinAgentDescriptor) -> String {
    std::iter::once(descriptor.command)
        .chain(descriptor.version_prefix_args.iter().copied())
        .chain([descriptor.version_flag])
        .collect::<Vec<_>>()
        .join(" ")
}

/// The detected installation directory, or `None` when it cannot be shown or
/// written safely because redaction would change it (it embeds a secret
/// environment value or protected data).
fn safe_install_directory(
    executable: &Path,
    environment: &HashMap<String, String>,
) -> Option<String> {
    let directory = executable.parent().unwrap_or(executable).to_string_lossy();
    // Only this detected filesystem location uses the audit classifier.
    // Installer/version output retains the stricter blanket env redaction.
    let mut safe_directory =
        gwt_core::process_console::redact_line(&gwt_core::process_console::strip_ansi(&directory));
    for (_, value) in environment
        .iter()
        .filter(|(key, value)| gwt_agent::is_secret_env_key(key) && !value.is_empty())
    {
        safe_directory = safe_directory.replace(value, gwt_core::process_console::REDACTED);
    }
    (safe_directory == directory.as_ref()).then(|| directory.into_owned())
}

/// Outcome of trying to make a freshly installed CLI runnable by name from
/// the user's own terminal (Issue #7496). Registration only ever appends to
/// the shell startup files of the shell named by `SHELL`, only for
/// home-local installs (e.g. `~/.local/bin`), and is idempotent; every other
/// situation is `Skipped` and the caller falls back to printed guidance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ShellPathRegistration {
    Registered { files: Vec<String> },
    AlreadyRegistered { files: Vec<String> },
    Skipped,
}

/// Shell startup files (relative to the home directory) that a new terminal
/// of the given shell reads, paired with the line that puts `directory` on
/// its PATH. Returns `None` for shells gwt does not register into.
fn shell_startup_entries(
    shell_name: &str,
    home: &Path,
    directory: &str,
) -> Option<Vec<(String, String)>> {
    let quoted = format!("'{}'", directory.replace('\'', "'\\''"));
    match shell_name {
        "zsh" => Some(vec![(
            ".zshrc".into(),
            format!("export PATH={quoted}:\"$PATH\""),
        )]),
        "bash" => Some(vec![
            (".bashrc".into(), format!("export PATH={quoted}:\"$PATH\"")),
            // A login bash reads only the first of these files that exists.
            // Creating an earlier one would hide the person's own file.
            (
                [".bash_profile", ".bash_login", ".profile"]
                    .into_iter()
                    .find(|name| home.join(name).symlink_metadata().is_ok())
                    .unwrap_or(".bash_profile")
                    .into(),
                format!("export PATH={quoted}:\"$PATH\""),
            ),
        ]),
        "fish" => Some(vec![(
            ".config/fish/config.fish".into(),
            format!("fish_add_path --path {quoted}"),
        )]),
        _ => None,
    }
}

pub(crate) fn register_install_directory_on_shell_path(
    descriptor: &BuiltinAgentDescriptor,
    executable: &Path,
    environment: &HashMap<String, String>,
) -> ShellPathRegistration {
    if cfg!(windows) {
        return ShellPathRegistration::Skipped;
    }
    let Some(directory) = safe_install_directory(executable, environment) else {
        return ShellPathRegistration::Skipped;
    };
    let Some(home) = environment
        .get("HOME")
        .filter(|value| !value.is_empty())
        .cloned()
        .or_else(|| gwt_core::env::var("HOME").ok())
    else {
        return ShellPathRegistration::Skipped;
    };
    let home_path = Path::new(&home);
    let directory_path = Path::new(&directory);
    // Only home-local installs (e.g. ~/.local/bin, ~/.cargo/bin) are missing
    // from a terminal's PATH; system locations are already reachable and
    // must not be written into personal startup files.
    if directory_path == home_path || !directory_path.starts_with(home_path) {
        return ShellPathRegistration::Skipped;
    }
    let Some(shell) = environment.get("SHELL").filter(|value| !value.is_empty()) else {
        return ShellPathRegistration::Skipped;
    };
    let shell_name = Path::new(shell)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let Some(entries) = shell_startup_entries(&shell_name, home_path, &directory) else {
        return ShellPathRegistration::Skipped;
    };
    let marker = format!(
        "# Added by gwt so `{}` runs by name in new terminals",
        descriptor.command
    );
    let mut written = Vec::new();
    let mut present = Vec::new();
    for (relative, line) in entries {
        let file = home_path.join(&relative);
        // Only a missing file is empty. One that cannot be read holds settings
        // that must survive, and it may hold bytes that are not UTF-8.
        let existing = match std::fs::read(&file) {
            Ok(existing) => existing,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(_) => return ShellPathRegistration::Skipped,
        };
        if String::from_utf8_lossy(&existing).contains(&directory) {
            present.push(format!("~/{relative}"));
            continue;
        }
        if let Some(parent) = file.parent() {
            if std::fs::create_dir_all(parent).is_err() {
                return ShellPathRegistration::Skipped;
            }
        }
        let separator = if existing.is_empty() || existing.ends_with(b"\n") {
            ""
        } else {
            "\n"
        };
        let appended = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&file)
            .and_then(|mut file| {
                std::io::Write::write_all(
                    &mut file,
                    format!("{separator}{marker}\n{line}\n").as_bytes(),
                )
            });
        if appended.is_err() {
            return ShellPathRegistration::Skipped;
        }
        written.push(format!("~/{relative}"));
    }
    if written.is_empty() {
        ShellPathRegistration::AlreadyRegistered { files: present }
    } else {
        ShellPathRegistration::Registered { files: written }
    }
}

fn shell_path_registered_message(
    descriptor: &BuiltinAgentDescriptor,
    files: &[String],
    added: bool,
) -> String {
    let check = version_check_command(descriptor);
    let files = files.join(" and ");
    if added {
        format!(
            "Added the installation directory to {files} so new terminals can run `{}` by name. Open a new terminal and run `{check}` to verify.",
            descriptor.command
        )
    } else {
        format!(
            "The installation directory is already on the PATH setup in {files}, so new terminals can run `{}` by name. Open a new terminal and run `{check}` to verify.",
            descriptor.command
        )
    }
}

fn shell_path_guidance(
    descriptor: &BuiltinAgentDescriptor,
    executable: &Path,
    environment: &HashMap<String, String>,
) -> String {
    let check = version_check_command(descriptor);
    let Some(directory) = safe_install_directory(executable, environment) else {
        return format!(
            "gwt detection does not verify your terminal's PATH. The installation directory contains protected data and cannot be shown safely. Find the CLI's installation directory in your profile and add it to your terminal's PATH, then open a new terminal and run `{check}`."
        );
    };
    let quote = |value: &str| format!("'{}'", value.replace('\'', "'\\''"));
    let setup = if cfg!(windows) {
        format!("add `{directory}` to your user Path environment variable in Windows Settings")
    } else {
        let directory = quote(&directory);
        format!(
            "add `export PATH={directory}:\"$PATH\"` to ~/.zshrc (zsh) or ~/.bashrc (bash; login shells may use ~/.bash_profile), or run `fish_add_path -- {directory}` in fish"
        )
    };
    format!(
        "gwt detection does not verify your terminal's PATH. If you get command not found, {setup}. Open a new terminal and run `{check}`."
    )
}

/// What installing a tool from gwt does, for the person to read first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InstallPlan {
    /// The command gwt runs, whole.
    pub command: String,
    /// Where it comes from: the vendor's server, or `npm`.
    pub source: String,
    /// Large things the vendor's installer adds beside the tool.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub also_installs: Option<String>,
    /// A line may be added to the shell's startup file so that the tool runs
    /// by name in new terminals.
    pub may_edit_shell_startup: bool,
}

/// The plan of [`MaintenanceAction::Install`]. `None` when gwt has no way to
/// install `tool`. [`run_install`] reads the same command, so what is shown is
/// what runs.
pub fn install_plan(tool: &str) -> Option<InstallPlan> {
    let descriptor = gwt_agent::builtin_agent_descriptor_for_command(tool)?;
    let command = descriptor.official_install_command()?;
    let npm = command.starts_with("npm ");
    let source = if npm {
        "npm".to_owned()
    } else {
        let address = crate::official_install::script_address(&command)?;
        address
            .strip_prefix("https://")?
            .split('/')
            .next()?
            .to_owned()
    };
    Some(InstallPlan {
        also_installs: match descriptor.id {
            AgentId::Hermes => Some("Python, Node.js, FFmpeg and a Chromium browser".to_owned()),
            AgentId::OpenClaw => Some("Git and a newer Node.js, when it needs them".to_owned()),
            _ => None,
        },
        may_edit_shell_startup: !cfg!(windows),
        command,
        source,
    })
}

/// Whether installing `tool` from here runs npm. OpenClaw's own script does.
pub(crate) fn installs_with_npm(tool: &str) -> bool {
    tool == "openclaw" || install_plan(tool).is_some_and(|plan| plan.source == "npm")
}

/// `command` as a program and its arguments.
pub(crate) fn shell_command(command: String) -> (String, Vec<String>) {
    // `cmd` would hand the quotes on to PowerShell, which then prints the
    // script as a text and does nothing.
    if let Some((options, script)) = command
        .strip_prefix("powershell ")
        .and_then(|rest| rest.strip_suffix('"')?.split_once('"'))
    {
        let args = options.split_whitespace().chain([script]);
        return ("powershell".into(), args.map(str::to_owned).collect());
    }
    let (program, flag) = if cfg!(windows) {
        ("cmd", "/C")
    } else {
        ("sh", "-c")
    };
    (program.into(), vec![flag.into(), command])
}

/// Where PowerShell looks for its own commands. gwt started from PowerShell 7
/// gets the folders of that one, and the PowerShell of Windows then lacks
/// commands that installers use, such as `Get-FileHash`. Without the variable
/// it uses its own.
pub(crate) const POWERSHELL_MODULES: &str = "PSModulePath";

/// Compare vendor CLI version output with registry metadata, including prereleases.
pub fn update_available(installed: &str, latest: &str) -> bool {
    match (parse_version(installed), parse_version(latest)) {
        (Some(installed), Some(latest)) => latest.cmp_precedence(&installed).is_gt(),
        _ => false,
    }
}

/// Unknown versions never count as current; build metadata does not change precedence.
pub fn version_is_current(installed: &str, latest: &str) -> bool {
    match (parse_version(installed), parse_version(latest)) {
        (Some(installed), Some(latest)) => !latest.cmp_precedence(&installed).is_gt(),
        _ => false,
    }
}

fn parse_version(value: &str) -> Option<semver::Version> {
    value.split_whitespace().find_map(|token| {
        let token = token.trim_matches(|character: char| {
            !character.is_ascii_alphanumeric() && !matches!(character, '.' | '-' | '+')
        });
        semver::Version::parse(token.strip_prefix('v').unwrap_or(token)).ok()
    })
}

fn latest_with_environment(
    descriptor: &BuiltinAgentDescriptor,
    environment: &(HashMap<String, String>, Vec<String>),
    cwd: &Path,
) -> Result<Option<String>, String> {
    // npm metadata cannot prove the native updater's effective channel, which
    // may include managed/project settings. Never mutate or select a channel.
    if descriptor.id == AgentId::ClaudeCode {
        return Err("Claude Code's effective native release channel cannot be verified. Run `claude update` manually; installation remains available.".into());
    }
    if descriptor.id == AgentId::Hermes {
        return Err("Hermes's installed update channel and commit cannot be matched to release metadata. Run `hermes update` manually.".into());
    }
    if descriptor.id == AgentId::MuseCode {
        return Err(
            "Muse Code publishes no release channel gwt can read. Update it with Meta's installer."
                .into(),
        );
    }
    if descriptor.id == AgentId::ZCode {
        return Err("ZCode publishes no command-line release channel gwt can read. Rebuild it from Z.ai's source to update it.".into());
    }
    if descriptor.id == AgentId::Copilot {
        return Err("GitHub Copilot distribution cannot be verified: gh copilot may be a built-in CLI or an extension from another repository/host. Update the installed distribution manually.".into());
    }
    if descriptor.id == AgentId::Antigravity {
        let platform = antigravity_platform().ok_or_else(||
            "Antigravity update metadata is unavailable for this platform. Run `agy update` manually.".to_string())?;
        let url = format!("https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests/{platform}.json");
        let output = execute(
            "curl",
            &metadata_request(&url),
            environment,
            cwd,
            METADATA_TIMEOUT,
        )?;
        let metadata = native_metadata(&output)?;
        return metadata_version(metadata.get("version").and_then(serde_json::Value::as_str))
            .map(Some);
    }
    let Some(package) = descriptor.distribution.npm_package() else {
        return Ok(None);
    };
    if !has_program("npm", environment, cwd) {
        // Its maker's installer needs no Node.js, so there may be none.
        let url = format!(
            "https://registry.npmjs.org/{}/latest",
            package.replace('/', "%2f")
        );
        let output = execute(
            "curl",
            &metadata_request(&url),
            environment,
            cwd,
            METADATA_TIMEOUT,
        )?;
        let metadata = native_metadata(&output)?;
        return metadata_version(metadata.get("version").and_then(serde_json::Value::as_str))
            .map(Some);
    }
    let args = [
        "view",
        package,
        "version",
        "--json",
        "--fetch-timeout=5000",
        "--fetch-retries=0",
    ]
    .map(str::to_string);
    let output = execute("npm", &args, environment, cwd, METADATA_TIMEOUT)?;
    if !output.success() {
        return Err(redact_output(
            &format!(
                "Cannot check the latest version: {}",
                process_failure(&output)
            ),
            &environment.0,
        ));
    }
    let version: String = serde_json::from_str(output.stdout.trim()).map_err(|_| {
        "Latest-version metadata was invalid; try again when npm registry access is available"
            .to_string()
    })?;
    let version = semver::Version::parse(version.trim()).map_err(|_| {
        "Latest-version metadata was not a semantic version; update was not started".to_string()
    })?;
    Ok(Some(version.to_string()))
}

fn has_program(
    name: &str,
    environment: &(HashMap<String, String>, Vec<String>),
    cwd: &Path,
) -> bool {
    environment
        .0
        .get("PATH")
        .is_some_and(|path| which::which_in(name, Some(path), cwd).is_ok())
}

/// What `curl` is asked for a small answer about versions.
fn metadata_request(url: &str) -> [String; 13] {
    [
        "--fail",
        "--silent",
        "--show-error",
        "--location",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--connect-timeout",
        "5",
        "--max-time",
        "10",
        url,
    ]
    .map(str::to_string)
}

fn antigravity_platform() -> Option<String> {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        "linux" => "linux",
        "windows" => "windows",
        _ => return None,
    };
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "amd64",
        _ => return None,
    };
    let suffix = if cfg!(all(target_os = "linux", target_env = "musl")) {
        "_musl"
    } else {
        ""
    };
    Some(format!("{os}_{arch}{suffix}"))
}

fn native_metadata(output: &SpawnOutput) -> Result<serde_json::Value, String> {
    if !output.success() {
        return Err(format!("Cannot check the latest version: {}. Check network access and provider authentication, then retry.", process_failure(output)));
    }
    serde_json::from_str(output.stdout.trim())
        .map_err(|_| "Latest-version metadata was invalid; update was not started. Retry when the official provider is available.".into())
}

fn metadata_version(value: Option<&str>) -> Result<String, String> {
    value
        .and_then(|value| semver::Version::parse(value.strip_prefix('v').unwrap_or(value)).ok())
        .map(|version| version.to_string())
        .ok_or_else(|| {
            "Latest-version metadata was not a semantic version; update was not started.".into()
        })
}

pub(crate) fn execute(
    program: &str,
    args: &[String],
    environment: &(HashMap<String, String>, Vec<String>),
    cwd: &Path,
    timeout: Duration,
) -> Result<SpawnOutput, String> {
    let mut options = SpawnOptions::new(format!("agent maintenance: {program}"))
        .current_dir(cwd)
        .inherit_env(false)
        .forward_output(false);
    for (key, value) in &environment.0 {
        if program != "powershell" || !key.eq_ignore_ascii_case(POWERSHELL_MODULES) {
            options = options.env(key, value);
        }
    }
    for key in &environment.1 {
        options = options.env_remove(key);
    }
    spawn_logged_blocking_with_deadline(
        &gwt_core::process_console::global(),
        ProcessKind::AgentBootstrap,
        program,
        args,
        options,
        Instant::now() + timeout,
    )
    .map_err(|error| {
        redact_output(
            &format!(
                "Cannot run {program}: {error}. Check the active profile's PATH and try again."
            ),
            &environment.0,
        )
    })
}

pub(crate) fn process_failure(output: &SpawnOutput) -> String {
    let detail = if output.stderr.trim().is_empty() {
        &output.stdout
    } else {
        &output.stderr
    };
    format!(
        "Command exited with status {}: {}",
        output
            .exit_code
            .map_or_else(|| "unknown".into(), |code| code.to_string()),
        detail.trim()
    )
}

pub(crate) fn redact_output(value: &str, environment: &HashMap<String, String>) -> String {
    let stripped = gwt_core::process_console::strip_ansi(value);
    let mut redacted = gwt_core::process_console::redact_line(&stripped);
    let mut values = environment
        .values()
        .filter(|value| value.chars().count() >= 8)
        .collect::<Vec<_>>();
    values.sort_by_key(|value| std::cmp::Reverse(value.len()));
    for value in values {
        redacted = redacted.replace(value, gwt_core::process_console::REDACTED);
    }
    redacted.chars().take(1600).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_offered_newest_first_without_trial_ones() {
        let times = r#"{"created":"2025-01-01T00:00:00.000Z","modified":"2026-01-01T00:00:00.000Z",
            "1.9.0":"2025-03-01T00:00:00.000Z","1.10.0":"2025-04-01T00:00:00.000Z",
            "1.11.0-beta.1":"2025-05-01T00:00:00.000Z"}"#;
        let versions = offered_versions(times).unwrap();
        assert_eq!(
            versions
                .iter()
                .map(|version| version.version.as_str())
                .collect::<Vec<_>>(),
            ["1.10.0", "1.9.0"]
        );
        assert_eq!(versions[0].published, "2025-04-01T00:00:00.000Z");
        assert_eq!(offered_versions("not a list"), None);
    }

    #[test]
    fn install_commands_come_from_the_supported_catalog() {
        // Only what its maker puts first (tools-and-accounts FR-041).
        for (tool, source) in [
            ("claude", "claude.ai"),
            ("codex", "chatgpt.com"),
            ("grok", "x.ai"),
            ("agy", "antigravity.google"),
            ("opencode", "npm"),
            ("openclaw", "openclaw.ai"),
            ("hermes", "hermesagent.com"),
            ("gh", "npm"),
            ("muse", "dev.meta.ai"),
            ("qwen", "qwen-code-assets.oss-cn-hangzhou.aliyuncs.com"),
        ] {
            let plan = install_plan(tool).unwrap();
            assert_eq!(plan.source, source);
            assert_eq!(plan.command.contains("npm install"), source == "npm");
            assert!(!plan.command.contains("sudo"), "{}", plan.command);
        }
        assert!(install_plan("hermes").unwrap().also_installs.is_some());
        // Issue #9072: gwt runs nothing for a CLI the vendor ships as source.
        assert_eq!(install_plan("zcode"), None);
        assert_eq!(install_plan("someone-elses"), None);
    }

    /// `cmd` between the two leaves the script quoted, and PowerShell prints it.
    #[test]
    fn powershell_gets_its_script_as_one_argument() {
        for tool in gwt_agent::builtin_agent_descriptors() {
            let command = tool.official_install_command_on(true);
            let Some(command) = command.filter(|command| !command.starts_with("npm ")) else {
                continue;
            };
            let (program, args) = shell_command(command);
            assert_eq!(program, "powershell");
            assert_eq!(args[args.len() - 2], "-Command");
            let script = args.last().unwrap();
            assert!(
                script.contains("https://") && !script.contains('"'),
                "{script}"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn the_script_of_an_installer_runs_on_windows() {
        let folder = tempfile::tempdir().unwrap();
        let (program, args) = shell_command(
            r#"powershell -NoProfile -Command "'ran' > ran.txt; (Get-FileHash ran.txt).Algorithm | Set-Content made.txt""#.to_owned(),
        );
        // As when gwt was started from another PowerShell.
        let mut environment: HashMap<_, _> = std::env::vars().collect();
        environment.retain(|key, _| !key.eq_ignore_ascii_case(POWERSHELL_MODULES));
        let elsewhere = folder.path().display().to_string();
        environment.insert(POWERSHELL_MODULES.into(), elsewhere);
        let environment = (environment, Vec::new());
        let output = execute(
            &program,
            &args,
            &environment,
            folder.path(),
            INSTALL_TIMEOUT,
        )
        .unwrap();
        assert!(output.success(), "{}", process_failure(&output));
        let made = std::fs::read_to_string(folder.path().join("made.txt")).unwrap();
        assert_eq!(made.trim(), "SHA256");
    }

    #[test]
    fn update_comparison_accepts_cli_prefixes_and_semver_prereleases() {
        assert!(update_available("codex-cli 1.2.3", "1.2.4"));
        assert!(update_available("v1.2.3-beta.1 (Claude Code)", "1.2.3"));
        assert!(!update_available("1.2.3", "1.2.3-beta.1"));
        assert!(!update_available("unknown", "1.2.3"));
        assert!(version_is_current("grok 2.0.0", "2.0.0"));
        assert!(version_is_current("codex-cli 2.0.1", "2.0.0"));
        assert!(!version_is_current("unknown", "2.0.0"));
    }

    #[cfg(unix)]
    struct Fixture {
        root: tempfile::TempDir,
        config: std::path::PathBuf,
    }

    #[cfg(unix)]
    impl Fixture {
        fn new(npm_script: &str, installed: Option<&str>) -> Self {
            use std::os::unix::fs::PermissionsExt;
            let root = tempfile::tempdir().unwrap();
            let config = root.path().join("config.toml");
            let mut settings = gwt_config::Settings::default();
            settings.profiles.profiles[0]
                .env_vars
                .insert("PATH".into(), root.path().to_string_lossy().into_owned());
            settings.save(&config).unwrap();
            let npm = root.path().join("npm");
            std::fs::write(&npm, format!("#!/bin/sh\n{npm_script}\n")).unwrap();
            std::fs::set_permissions(&npm, std::fs::Permissions::from_mode(0o755)).unwrap();
            if let Some(script) = installed {
                // npm keeps the package beside the command it links.
                std::fs::create_dir_all(root.path().join("node_modules/@openai/codex")).unwrap();
                let codex = root.path().join("codex");
                std::fs::write(&codex, format!("#!/bin/sh\n{script}\n")).unwrap();
                std::fs::set_permissions(&codex, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            Self { root, config }
        }

        fn run(&self, action: MaintenanceAction) -> MaintenanceResult {
            run_maintenance("codex", action, &self.config, self.root.path())
        }

        fn calls(&self) -> String {
            std::fs::read_to_string(self.root.path().join("calls")).unwrap_or_default()
        }

        /// The maker's server: `curl` saves `script` where it is asked to and
        /// says that `answered` sent it, or the address it was asked for.
        fn installer(&self, script: &str, answered: Option<&str>) {
            self.program(
                "curl",
                &format!(
                    "while [ $# -gt 1 ]; do if [ \"$1\" = --output ]; then out=$2; fi; shift; done\nprintf 'curl %s\\n' \"$1\" >> {0}/calls\n/bin/cat > \"$out\" <<'INSTALLER'\n{script}\nINSTALLER\nprintf '%s' \"{1}\"",
                    self.root.path().display(),
                    answered.unwrap_or("$1"),
                ),
            );
            let mut settings = gwt_config::Settings::load_from_path(&self.config).unwrap();
            let env = &mut settings.profiles.profiles[0].env_vars;
            let path = format!("{}:/usr/bin:/bin", env["PATH"]);
            env.insert("PATH".into(), path);
            settings.save(&self.config).unwrap();
        }

        fn program(&self, name: &str, script: &str) {
            use std::os::unix::fs::PermissionsExt;
            let path = self.root.path().join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn install_succeeds_when_the_cli_is_detected_without_a_version() {
        let fixture = Fixture::new("exit 99", None);
        fixture.installer(
            "printf '#!/bin/sh\\nexit 1\\n' > codex\nchmod +x codex",
            None,
        );
        let mut settings = gwt_config::Settings::load_from_path(&fixture.config).unwrap();
        settings.profiles.profiles[0]
            .env_vars
            .insert("HOME".into(), "/different-profile-home".into());
        settings.save(&fixture.config).unwrap();
        let result = fixture.run(MaintenanceAction::Install);
        assert!(result.success, "{}", result.message);
        assert_eq!(result.before_version, None);
        assert_eq!(result.after_version, None);
        assert!(result.message.contains("version unavailable"));
        assert!(
            result.message.contains("terminal's PATH"),
            "{}",
            result.message
        );
        assert!(result.message.contains("command not found"));
        assert!(result.message.contains("~/.zshrc"));
        assert!(result.message.contains("~/.bashrc"));
        assert!(result.message.contains("fish_add_path"));
        assert!(result.message.contains("codex --version"));
        assert!(
            result
                .message
                .contains(fixture.root.path().to_str().unwrap()),
            "{}",
            result.message
        );
        assert_eq!(
            fixture.calls().trim(),
            "curl https://chatgpt.com/codex/install.sh"
        );
    }

    #[cfg(unix)]
    #[test]
    fn shell_path_instructions_preserve_literal_paths_and_shell_metacharacters() {
        let home = tempfile::tempdir().unwrap();
        let directory = home.path().join(".local/bin with '$() and `backticks`");
        let environment = HashMap::from([
            ("HOME".into(), home.path().display().to_string()),
            ("PATH".into(), directory.display().to_string()),
        ]);
        let descriptor = gwt_agent::builtin_agent_descriptor_for_command("claude").unwrap();
        let message = shell_path_guidance(descriptor, &directory.join("claude"), &environment);
        assert!(message.contains(home.path().to_str().unwrap()));
        assert!(!message.contains("redacted"), "{message}");
        let command = message
            .split_once('`')
            .unwrap()
            .1
            .split_once("` to ~/.zshrc")
            .unwrap()
            .0;
        let output = gwt_core::process::resolved_command(
            gwt_core::process::ProcessPlanRequest::new("/bin/sh"),
        )
        .unwrap()
        .arg("-c")
        .arg(format!("{command}; printf '%s' \"$PATH\""))
        .env_clear()
        .env("HOME", "/different-terminal-home")
        .env("PATH", "/usr/bin:/bin")
        .output()
        .unwrap();
        assert!(output.status.success());
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            format!("{}:/usr/bin:/bin", directory.display())
        );
    }

    #[test]
    fn shell_path_instructions_do_not_expose_protected_directory_values() {
        let secret = "private-installation-token";
        let environment = HashMap::from([("SERVICE_TOKEN".into(), secret.into())]);
        let descriptor = gwt_agent::builtin_agent_descriptor_for_command("claude").unwrap();
        let executable = std::path::PathBuf::from("/opt").join(secret).join("claude");
        let message = shell_path_guidance(descriptor, &executable, &environment);
        assert!(!message.contains(secret));
        assert!(!message.contains("export PATH="));
        assert!(message.contains("protected data"));
        assert!(message.contains("claude --version"));
    }

    #[cfg(unix)]
    #[test]
    fn native_claude_install_explains_shell_path_even_when_detection_succeeds() {
        let fixture = Fixture::new("exit 99", None);
        fixture.installer(
            r#"/bin/mkdir -p "$HOME/.local/bin"
printf '#!/bin/sh\nprintf "2.1.0 (Claude Code)\\n"\n' > "$HOME/.local/bin/claude"
/bin/chmod +x "$HOME/.local/bin/claude""#,
            None,
        );
        let mut settings = gwt_config::Settings::load_from_path(&fixture.config).unwrap();
        settings.profiles.profiles[0].env_vars.extend([
            ("HOME".into(), fixture.root.path().display().to_string()),
            ("SHELL".into(), "/bin/zsh".into()),
            (
                "PATH".into(),
                format!(
                    "{}:{}/.local/bin:/usr/bin:/bin",
                    fixture.root.path().display(),
                    fixture.root.path().display()
                ),
            ),
        ]);
        settings.save(&fixture.config).unwrap();
        let result = run_maintenance(
            "claude",
            MaintenanceAction::Install,
            &fixture.config,
            fixture.root.path(),
        );
        assert!(result.success, "{}", result.message);
        assert_eq!(result.after_version.as_deref(), Some("2.1.0 (Claude Code)"));
        assert!(
            result
                .message
                .contains("Added the installation directory to ~/.zshrc"),
            "{}",
            result.message
        );
        assert!(result.message.contains("claude --version"));
        assert!(!result.message.contains("redacted"));
        let zshrc = std::fs::read_to_string(fixture.root.path().join(".zshrc")).unwrap();
        assert!(
            zshrc.contains(&format!(
                "export PATH='{}':\"$PATH\"",
                fixture.root.path().join(".local/bin").display()
            )),
            "{zshrc}"
        );
        assert!(!fixture.root.path().join(".bashrc").exists());
    }

    #[cfg(unix)]
    #[test]
    fn shell_path_registration_is_idempotent_and_shell_specific() {
        let home = tempfile::tempdir().unwrap();
        let executable = home.path().join(".local/bin").join("claude");
        let descriptor = gwt_agent::builtin_agent_descriptor_for_command("claude").unwrap();
        let environment = HashMap::from([
            ("HOME".into(), home.path().display().to_string()),
            ("SHELL".into(), "/bin/bash".into()),
        ]);
        let first = register_install_directory_on_shell_path(descriptor, &executable, &environment);
        assert_eq!(
            first,
            ShellPathRegistration::Registered {
                files: vec!["~/.bashrc".into(), "~/.bash_profile".into()]
            }
        );
        let bashrc = std::fs::read_to_string(home.path().join(".bashrc")).unwrap();
        assert!(bashrc.contains(".local/bin"));
        let second =
            register_install_directory_on_shell_path(descriptor, &executable, &environment);
        assert_eq!(
            second,
            ShellPathRegistration::AlreadyRegistered {
                files: vec!["~/.bashrc".into(), "~/.bash_profile".into()]
            }
        );
        assert_eq!(
            std::fs::read_to_string(home.path().join(".bashrc")).unwrap(),
            bashrc
        );
    }

    #[cfg(unix)]
    #[test]
    fn shell_path_registration_never_drops_the_startup_file_it_extends() {
        let home = tempfile::tempdir().unwrap();
        let executable = home.path().join(".local/bin").join("claude");
        let descriptor = gwt_agent::builtin_agent_descriptor_for_command("claude").unwrap();
        let environment = HashMap::from([
            ("HOME".into(), home.path().display().to_string()),
            ("SHELL".into(), "/bin/zsh".into()),
        ]);
        let zshrc = home.path().join(".zshrc");
        let personal = b"# caf\xe9\nexport EDITOR=vim";
        std::fs::write(&zshrc, personal).unwrap();
        assert_eq!(
            register_install_directory_on_shell_path(descriptor, &executable, &environment),
            ShellPathRegistration::Registered {
                files: vec!["~/.zshrc".into()]
            }
        );
        let updated = std::fs::read(&zshrc).unwrap();
        assert!(updated.starts_with(personal), "personal settings survive");
        assert_eq!(updated[personal.len()], b'\n');
        assert!(String::from_utf8_lossy(&updated).contains("export PATH="));

        // A path that exists but cannot be read as a file stays as it is.
        std::fs::remove_file(&zshrc).unwrap();
        std::fs::create_dir(&zshrc).unwrap();
        assert_eq!(
            register_install_directory_on_shell_path(descriptor, &executable, &environment),
            ShellPathRegistration::Skipped
        );
        assert!(zshrc.is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn bash_path_registration_extends_the_login_file_bash_already_reads() {
        for login in [".bash_profile", ".bash_login", ".profile"] {
            let home = tempfile::tempdir().unwrap();
            let descriptor = gwt_agent::builtin_agent_descriptor_for_command("claude").unwrap();
            let environment = HashMap::from([
                ("HOME".into(), home.path().display().to_string()),
                ("SHELL".into(), "/bin/bash".into()),
            ]);
            std::fs::write(home.path().join(login), "export EDITOR=vim\n").unwrap();
            assert_eq!(
                register_install_directory_on_shell_path(
                    descriptor,
                    &home.path().join(".local/bin").join("claude"),
                    &environment
                ),
                ShellPathRegistration::Registered {
                    files: vec!["~/.bashrc".into(), format!("~/{login}")]
                }
            );
            let created: Vec<_> = [".bash_profile", ".bash_login", ".profile"]
                .into_iter()
                .filter(|name| home.path().join(name).exists())
                .collect();
            assert_eq!(created, [login]);
        }
    }

    #[cfg(unix)]
    #[test]
    fn shell_path_registration_skips_system_locations_unknown_shells_and_secrets() {
        let home = tempfile::tempdir().unwrap();
        let descriptor = gwt_agent::builtin_agent_descriptor_for_command("claude").unwrap();
        let base = HashMap::from([
            ("HOME".into(), home.path().display().to_string()),
            ("SHELL".into(), "/bin/zsh".into()),
        ]);
        // Outside the home directory: a system location a terminal already sees.
        assert_eq!(
            register_install_directory_on_shell_path(
                descriptor,
                Path::new("/usr/local/bin/claude"),
                &base
            ),
            ShellPathRegistration::Skipped
        );
        // Unknown shell: never guess a startup file.
        let mut unknown = base.clone();
        unknown.insert("SHELL".into(), "/bin/tcsh".into());
        assert_eq!(
            register_install_directory_on_shell_path(
                descriptor,
                &home.path().join(".local/bin/claude"),
                &unknown
            ),
            ShellPathRegistration::Skipped
        );
        // A directory embedding a secret value must never be written out.
        let secret = "private-installation-token";
        let mut secret_env = base.clone();
        secret_env.insert("SERVICE_TOKEN".into(), secret.into());
        assert_eq!(
            register_install_directory_on_shell_path(
                descriptor,
                &home.path().join(secret).join("claude"),
                &secret_env
            ),
            ShellPathRegistration::Skipped
        );
        assert!(!home.path().join(".zshrc").exists());
    }

    #[cfg(unix)]
    #[test]
    fn installer_failure_reports_its_exit_status() {
        let fixture = Fixture::new("exit 99", None);
        fixture.installer("printf 'permission denied\\n' >&2\nexit 7", None);
        let result = fixture.run(MaintenanceAction::Install);
        assert!(!result.success);
        assert!(result.message.contains("7"));
        assert!(result.message.contains("permission denied"));
    }

    #[cfg(unix)]
    #[test]
    fn profile_environment_reaches_the_installer_and_secrets_are_redacted() {
        let fixture = Fixture::new("exit 99", None);
        fixture.installer("printf '%s' \"$SERVICE_TOKEN\" >&2\nexit 1", None);
        let mut settings = gwt_config::Settings::load_from_path(&fixture.config).unwrap();
        settings.profiles.profiles[0]
            .env_vars
            .insert("SERVICE_TOKEN".into(), "private-maintenance-token".into());
        settings.save(&fixture.config).unwrap();
        let result = fixture.run(MaintenanceAction::Install);
        assert!(!result.success);
        assert!(result.message.contains("redacted"), "{}", result.message);
        assert!(!result.message.contains("private-maintenance-token"));
    }

    #[cfg(unix)]
    #[test]
    fn successful_installer_without_a_detected_cli_explains_path_recovery() {
        let fixture = Fixture::new("exit 99", None);
        fixture.installer("exit 0", None);
        let result = fixture.run(MaintenanceAction::Install);
        assert!(!result.success);
        assert!(result.message.contains("PATH"));
        assert!(result.message.contains("restart"));
    }

    #[cfg(unix)]
    #[test]
    fn latest_metadata_uses_the_active_profile_and_bounded_npm_request() {
        let fixture = Fixture::new(
            "printf '%s\\n' \"$*\" >> calls\nprintf '\"1.2.3\"\\n'",
            None,
        );
        assert_eq!(
            latest_version("codex", &fixture.config, fixture.root.path()).unwrap(),
            Some("1.2.3".into())
        );
        assert_eq!(
            fixture.calls().trim(),
            "view @openai/codex version --json --fetch-timeout=5000 --fetch-retries=0"
        );
        assert!(
            latest_version("hermes", &fixture.config, fixture.root.path())
                .unwrap_err()
                .contains("channel")
        );
    }

    #[cfg(unix)]
    #[test]
    fn native_metadata_uses_official_platform_manifest() {
        let fixture = Fixture::new("exit 99", None);
        fixture.program(
            "curl",
            "printf '%s\\n' \"$*\" >> calls\nprintf '{\"version\":\"1.3.5\"}\\n'",
        );
        assert_eq!(
            latest_version("agy", &fixture.config, fixture.root.path())
                .unwrap()
                .as_deref(),
            Some("1.3.5")
        );
        let calls = fixture.calls();
        assert!(
            calls.contains("/manifests/darwin_arm64.json")
                || calls.contains("/manifests/darwin_amd64.json")
                || calls.contains("/manifests/linux_"),
            "{calls}"
        );
        assert!(calls.contains("--max-time 10"));
    }

    #[cfg(unix)]
    #[test]
    fn native_metadata_failure_or_invalid_target_refuses_before_update() {
        for (agent, program, body) in [
            ("agy", "curl", "printf 'offline\\n' >&2; exit 7"),
            ("agy", "curl", "printf '{\"version\":\"unknown\"}'"),
        ] {
            let fixture = Fixture::new("exit 99", None);
            let script = format!("printf '%s\\n' \"$*\" >> calls\nif [ \"$1\" = --version ]; then printf '1.0.0\\n'; else {body}; fi");
            fixture.program(agent, "printf '%s\\n' \"$*\" >> calls\nprintf '1.0.0\\n'");
            fixture.program(program, &script);
            let result = run_maintenance(
                agent,
                MaintenanceAction::Update,
                &fixture.config,
                fixture.root.path(),
            );
            assert!(!result.success, "{agent}: {}", result.message);
            assert!(
                !fixture
                    .calls()
                    .lines()
                    .any(|line| line == "update" || line.starts_with("extension")),
                "{}",
                fixture.calls()
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn native_updates_apply_to_the_checked_distribution_and_refresh_version() {
        let fixture = Fixture::new("exit 99", None);
        fixture.program("curl", "printf '{\"version\":\"1.2.0\"}\\n'");
        fixture.program("agy", "printf '%s\\n' \"$*\" >> calls\nif [ \"$1\" = update ]; then : > updated; elif [ -f updated ]; then printf '1.2.0\\n'; else printf '1.0.0\\n'; fi");
        let result = run_maintenance(
            "agy",
            MaintenanceAction::Update,
            &fixture.config,
            fixture.root.path(),
        );
        assert!(result.success, "{}", result.message);
        assert_eq!(result.before_version.as_deref(), Some("1.0.0"));
        assert_eq!(result.after_version.as_deref(), Some("1.2.0"));
        assert!(fixture.calls().lines().any(|line| line == "update"));
    }

    /// Its maker's command moves it on, and nothing says beforehand whether
    /// there is something newer.
    #[cfg(unix)]
    #[test]
    fn hermes_updates_with_its_own_command_without_a_version_to_compare() {
        let fixture = Fixture::new("exit 99", None);
        fixture.program("hermes", "if [ \"$1\" = update ]; then printf '%s\\n' \"$*\" >> calls; : > updated; elif [ -f updated ]; then printf '1.2.0\\n'; else printf '1.0.0\\n'; fi");
        let update = || {
            run_maintenance(
                "hermes",
                MaintenanceAction::Update,
                &fixture.config,
                fixture.root.path(),
            )
        };
        let result = update();
        assert!(result.success, "{}", result.message);
        assert_eq!(result.after_version.as_deref(), Some("1.2.0"));
        assert_eq!(fixture.calls().trim(), "update --yes");
        assert!(update().message.starts_with("Latest"));
        let hermes = gwt_agent::builtin_agent_descriptor_for_command("hermes").unwrap();
        assert!(!supports_updates(hermes), "nothing starts it by itself");
    }

    /// The registry answers without Node.js as well.
    #[cfg(unix)]
    #[test]
    fn the_newest_version_is_read_without_npm() {
        let fixture = Fixture::new("exit 99", None);
        std::fs::remove_file(fixture.root.path().join("npm")).unwrap();
        fixture.program(
            "curl",
            "printf '%s\\n' \"$*\" >> calls\nprintf '{\"version\":\"1.2.3\"}'",
        );
        assert_eq!(
            latest_version("codex", &fixture.config, fixture.root.path()),
            Ok(Some("1.2.3".into()))
        );
        assert!(fixture
            .calls()
            .contains("https://registry.npmjs.org/@openai%2fcodex/latest"));
    }

    #[cfg(unix)]
    #[test]
    fn unverified_native_routes_refuse_metadata_and_mutation() {
        for (agent, channel) in [
            ("claude", "stable"),
            ("claude", "latest"),
            ("muse", "stable"),
            ("zcode", "stable"),
            ("gh", "enterprise.example.invalid"),
        ] {
            let fixture = Fixture::new("printf 'npm mutation\\n' >> calls", None);
            fixture.program(agent, "if [ \"$1\" = --version ] || [ \"$2\" = --version ]; then printf '1.0.0\\n'; else printf 'native mutation\\n' >> calls; fi");
            let config_dir = fixture.root.path().join("native-config");
            std::fs::create_dir(&config_dir).unwrap();
            std::fs::write(
                config_dir.join("settings.json"),
                format!("{{\"autoUpdatesChannel\":\"{channel}\"}}"),
            )
            .unwrap();
            let mut settings = gwt_config::Settings::load_from_path(&fixture.config).unwrap();
            settings.profiles.profiles[0].env_vars.insert(
                "CLAUDE_CONFIG_DIR".into(),
                config_dir.to_string_lossy().into_owned(),
            );
            settings.profiles.profiles[0]
                .env_vars
                .insert("GH_HOST".into(), channel.into());
            settings.save(&fixture.config).unwrap();
            let reason = if agent == "gh" {
                "distribution"
            } else {
                "channel"
            };
            assert!(latest_version(agent, &fixture.config, fixture.root.path())
                .unwrap_err()
                .contains(reason));
            for _ in 0..2 {
                let result = run_maintenance(
                    agent,
                    MaintenanceAction::Update,
                    &fixture.config,
                    fixture.root.path(),
                );
                assert!(!result.success, "{agent}/{channel}: {}", result.message);
                assert!(result.message.contains(reason), "{}", result.message);
            }
            assert!(fixture.calls().is_empty(), "{}", fixture.calls());
        }
    }

    #[cfg(unix)]
    #[test]
    fn update_already_latest_or_newer_never_runs_an_installer() {
        for latest in ["1.2.3", "1.2.2"] {
            let fixture = Fixture::new(
                &format!("printf '%s\\n' \"$*\" >> calls\nprintf '\"{latest}\"\\n'"),
                Some("printf 'codex-cli 1.2.3\\n'"),
            );
            let result = fixture.run(MaintenanceAction::Update);
            assert!(result.success, "{}", result.message);
            assert!(result.message.contains("Latest"));
            assert_eq!(result.before_version.as_deref(), Some("codex-cli 1.2.3"));
            assert_eq!(result.after_version, result.before_version);
            assert!(!fixture.calls().contains("install"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn update_installs_the_checked_exact_version_and_reports_fresh_detection() {
        let fixture = Fixture::new(
            "printf '%s\\n' \"$*\" >> calls\nif [ \"$1\" = view ]; then\n  printf '\"1.2.4\"\\n'\nelse\n  printf '#!/bin/sh\\nprintf \"codex-cli 1.2.4\\\\n\"\\n' > codex\nfi",
            Some("printf 'codex-cli 1.2.3\\n'"),
        );
        let result = fixture.run(MaintenanceAction::Update);
        assert!(result.success, "{}", result.message);
        assert_eq!(result.before_version.as_deref(), Some("codex-cli 1.2.3"));
        assert_eq!(result.after_version.as_deref(), Some("codex-cli 1.2.4"));
        assert!(fixture.calls().contains("install -g @openai/codex@1.2.4"));
    }

    #[cfg(unix)]
    #[test]
    fn updater_exit_success_does_not_hide_an_older_binary_on_the_active_path() {
        let fixture = Fixture::new(
            "if [ \"$1\" = view ]; then printf '\"1.2.4\"\\n'; fi",
            Some("printf 'codex-cli 1.2.3\\n'"),
        );
        let result = fixture.run(MaintenanceAction::Update);
        assert!(!result.success, "{}", result.message);
        assert_eq!(result.before_version.as_deref(), Some("codex-cli 1.2.3"));
        assert_eq!(result.after_version.as_deref(), Some("codex-cli 1.2.3"));
        assert!(result.message.contains("PATH"));
        assert!(result.message.contains("npm global prefix"));
    }

    #[cfg(unix)]
    #[test]
    fn updater_exit_success_requires_a_verifiable_installed_version() {
        let fixture = Fixture::new(
            "if [ \"$1\" = view ]; then printf '\"1.2.4\"\\n'; else printf '#!/bin/sh\\nexit 1\\n' > codex; fi",
            Some("printf 'codex-cli 1.2.3\\n'"),
        );
        let result = fixture.run(MaintenanceAction::Update);
        assert!(!result.success, "{}", result.message);
        assert_eq!(result.before_version.as_deref(), Some("codex-cli 1.2.3"));
        assert_eq!(result.after_version, None);
        assert!(result.message.contains("Cannot verify"));
        assert!(result.message.contains("PATH"));
    }

    #[cfg(unix)]
    #[test]
    fn update_with_an_unknown_current_version_fails_closed() {
        let fixture = Fixture::new("printf '%s\\n' \"$*\" >> calls", Some("exit 1"));
        let result = fixture.run(MaintenanceAction::Update);
        assert!(!result.success);
        assert!(result.message.contains("version"));
        assert!(!fixture.calls().contains("install"));
    }

    #[cfg(unix)]
    fn grok_fixture(layout: &str, grok_script: &str) -> Fixture {
        linked_fixture("grok", layout, grok_script)
    }

    /// Issue #7819: a CLI at `<home>/<layout>` reached through
    /// `<home>/bin/<command>`, the way Homebrew's prefix links the official
    /// Grok installer's binary. npm and the scripts log to `calls`.
    #[cfg(unix)]
    fn linked_fixture(command: &str, layout: &str, script: &str) -> Fixture {
        let fixture = Fixture::new(
            "printf 'npm %s\\n' \"$*\" >> \"$HOME/calls\"\nif [ \"$1\" = view ]; then printf '\"1.0.92\"\\n'; fi",
            None,
        );
        let home = fixture.root.path();
        let binary = home.join(layout);
        std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
        std::fs::write(&binary, format!("#!/bin/sh\n{script}\n")).unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::create_dir_all(home.join("bin")).unwrap();
        std::os::unix::fs::symlink(&binary, home.join("bin").join(command)).unwrap();
        let mut settings = gwt_config::Settings::load_from_path(&fixture.config).unwrap();
        settings.profiles.profiles[0].env_vars.extend([
            ("HOME".into(), home.display().to_string()),
            (
                "PATH".into(),
                format!(
                    "{}:{}:/usr/bin:/bin",
                    home.join("bin").display(),
                    home.display()
                ),
            ),
        ]);
        settings.save(&fixture.config).unwrap();
        fixture
    }

    #[cfg(unix)]
    fn run_grok_update(fixture: &Fixture) -> MaintenanceResult {
        run_maintenance(
            "grok",
            MaintenanceAction::Update,
            &fixture.config,
            fixture.root.path(),
        )
    }

    // Issue #7819 AC-1 / AC-2 / AC-4: the official installer's binary, even
    // through a Homebrew-prefix symlink, updates with `grok update`, never npm.
    #[cfg(unix)]
    #[test]
    fn grok_from_the_official_installer_updates_with_grok_update_not_npm() {
        let fixture = grok_fixture(
            ".grok/downloads/grok-macos-aarch64",
            r#"if [ "$1" = update ]; then
  printf 'grok %s\n' "$*" >> "$HOME/calls"
  printf '#!/bin/sh\nprintf "grok 1.0.92 (abc)\\n"\n' > "$0"
  exit 0
fi
printf 'grok 1.0.77 (50ca579fa996)\n'"#,
        );
        let result = run_grok_update(&fixture);
        assert!(result.success, "{}", result.message);
        assert_eq!(
            result.before_version.as_deref(),
            Some("grok 1.0.77 (50ca579fa996)")
        );
        assert_eq!(result.after_version.as_deref(), Some("grok 1.0.92 (abc)"));
        let calls = fixture.calls();
        assert!(calls.contains("grok update --version 1.0.92"), "{calls}");
        assert!(!calls.contains("npm install"), "{calls}");
    }

    // The npm package puts its version in `~/.grok/bin`, so npm does not run
    // while the Grok installer's one is there. What npm itself put there is fine.
    #[cfg(unix)]
    #[test]
    fn npm_never_replaces_the_grok_of_its_own_installer() {
        for (target, downloads, npm_runs) in [
            ("../downloads/grok-macos-aarch64", true, false),
            ("grok-stable-1.0.77", false, false),
            // npm put its version there once before.
            ("grok-1.0.77", true, false),
            ("grok-1.0.77", false, true),
        ] {
            let fixture = grok_fixture(
                "lib/node_modules/@xai-official/grok/bin/grok",
                "printf 'grok 1.0.77\\n'",
            );
            let home = fixture.root.path();
            let installers = home.join(".grok/bin");
            std::fs::create_dir_all(&installers).unwrap();
            if downloads {
                std::fs::create_dir_all(home.join(".grok/downloads")).unwrap();
                fixture.program(".grok/downloads/grok-macos-aarch64", "exit 0");
            }
            if !target.starts_with("..") {
                fixture.program(&format!(".grok/bin/{target}"), "exit 0");
            }
            std::os::unix::fs::symlink(target, installers.join("grok")).unwrap();

            let updated = run_grok_update(&fixture);
            assert!(!updated.success);
            assert_eq!(updated.message.contains("2 copies"), !npm_runs, "{target}");
            let calls = std::fs::read_to_string(home.join("calls")).unwrap_or_default();
            assert_eq!(calls.contains("npm install"), npm_runs, "{target}: {calls}");
        }
    }

    // Issue #7819 AC-1: an npm global install keeps the npm route.
    #[cfg(unix)]
    #[test]
    fn grok_from_npm_global_updates_with_npm() {
        let fixture = grok_fixture(
            "lib/node_modules/@xai-official/grok/bin/grok",
            "printf 'grok 1.0.77\\n'",
        );
        let result = run_grok_update(&fixture);
        assert!(!result.success, "fixture npm never upgrades the binary");
        let calls = fixture.calls();
        assert!(
            calls.contains("npm install -g @xai-official/grok@1.0.92"),
            "{calls}"
        );
        assert!(!calls.contains("grok update"), "{calls}");
    }

    // Issue #7819 AC-2: an unrecognised installation is never overwritten.
    #[cfg(unix)]
    #[test]
    fn grok_from_an_unknown_source_is_left_untouched() {
        let fixture = grok_fixture("opt/grok/grok", "printf 'grok 1.0.77\\n'");
        let result = run_grok_update(&fixture);
        assert!(!result.success);
        let calls = fixture.calls();
        assert!(!calls.contains("npm install"), "{calls}");
        assert!(!calls.contains("grok update"), "{calls}");
        assert!(
            result.message.contains("opt/grok/grok"),
            "{}",
            result.message
        );
        assert!(
            result.message.contains("tool that installed it"),
            "{}",
            result.message
        );
    }

    /// The other npm-distributed CLIs keep the same promise as Grok: npm only
    /// updates what npm installed.
    #[cfg(unix)]
    #[test]
    fn npm_updates_only_the_clis_that_npm_installed() {
        for (command, package) in [
            ("codex", "@openai/codex"),
            ("opencode", "opencode-ai"),
            ("qwen", "@qwen-code/qwen-code"),
        ] {
            let brewed = format!("opt/homebrew/Caskroom/{command}/1.0.77/{command}");
            let npm = format!("lib/node_modules/{package}/bin/{command}");
            for (layout, owned) in [(brewed, false), (npm, true)] {
                let fixture = linked_fixture(command, &layout, "printf '1.0.77\\n'");
                let result = run_maintenance(
                    command,
                    MaintenanceAction::Update,
                    &fixture.config,
                    fixture.root.path(),
                );
                assert!(!result.success, "fixture npm never upgrades the binary");
                assert_eq!(result.before_version.as_deref(), Some("1.0.77"));
                assert_eq!(result.after_version, result.before_version);
                assert_eq!(
                    fixture
                        .calls()
                        .contains(&format!("npm install -g {package}@1.0.92")),
                    owned,
                    "{layout}: {}",
                    fixture.calls()
                );
                assert_eq!(
                    result.message.contains(&layout)
                        && result.message.contains("tool that installed it"),
                    !owned,
                    "{}",
                    result.message
                );
            }
        }
    }

    /// Its installer is npm underneath, so what npm put there is the official
    /// one, and it moves on with a command of its own.
    #[cfg(unix)]
    #[test]
    fn openclaw_updates_with_its_own_command() {
        let fixture = linked_fixture(
            "openclaw",
            "lib/node_modules/openclaw/bin/openclaw",
            "if [ \"$1\" = update ]; then printf 'openclaw %s\\n' \"$*\" >> \"$HOME/calls\"; : > \"$HOME/updated\"; elif [ -f \"$HOME/updated\" ]; then printf '1.0.92\\n'; else printf '1.0.77\\n'; fi",
        );
        let home = fixture.root.path();
        assert_eq!(
            crate::official_install::copies_to_settle("openclaw", &fixture.config, home),
            Ok(Vec::new())
        );
        let result = run_maintenance("openclaw", MaintenanceAction::Update, &fixture.config, home);
        assert!(result.success, "{}", result.message);
        let calls = fixture.calls();
        assert!(
            calls.contains("openclaw update --yes --no-restart"),
            "{calls}"
        );
        assert!(!calls.contains("npm install"), "{calls}");
    }

    // Issue #7819 AC-3: a failed update names the source, the command and the
    // next step, and still reports the version that remains installed.
    #[cfg(unix)]
    #[test]
    fn grok_update_failure_reports_source_command_and_unchanged_version() {
        let fixture = grok_fixture(
            ".grok/bin/grok",
            r#"if [ "$1" = update ]; then printf 'download failed\n' >&2; exit 3; fi
printf 'grok 1.0.77 (50ca579fa996)\n'"#,
        );
        let result = run_grok_update(&fixture);
        assert!(!result.success);
        assert!(
            result.message.contains("Grok installer"),
            "{}",
            result.message
        );
        assert!(
            result.message.contains("`grok update --version 1.0.92`"),
            "{}",
            result.message
        );
        assert!(
            result.message.contains("download failed"),
            "{}",
            result.message
        );
        assert!(result.message.contains("retry"), "{}", result.message);
        assert_eq!(
            result.after_version.as_deref(),
            Some("grok 1.0.77 (50ca579fa996)")
        );
    }
}
