//! One way in for each tool: its maker's own (tools-and-accounts FR-041).
//!
//! Finds every copy of a tool on this computer and who installed it, runs the
//! maker's install script, and moves a tool from another way to that one.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::Duration,
};

use gwt_agent::{AgentDetector, AgentId, BuiltinAgentDescriptor, LaunchEnvironment};
use gwt_core::process_console::SpawnOutput;
use serde::{Deserialize, Serialize};

use crate::agent_maintenance::{
    execute, home_directory, process_failure, redact_output,
    register_install_directory_on_shell_path, MaintenanceAction, MaintenanceResult,
    INSTALL_TIMEOUT,
};

type Environment = (HashMap<String, String>, Vec<String>);

const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(60);

/// Who put a copy of a tool where it is, and so how it goes away.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Way {
    /// The maker's own installer.
    Official,
    /// A package manager. `touches` are the folders it has to write to.
    Managed {
        by: &'static str,
        program: String,
        remove: Vec<String>,
        touches: Vec<PathBuf>,
    },
    /// gwt cannot tell, so it never removes it.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ToolCopy {
    /// Where it was found, before any link is followed.
    pub path: PathBuf,
    pub way: Way,
    pub official: bool,
}

impl ToolCopy {
    fn removal(&self) -> Option<String> {
        let Way::Managed {
            program, remove, ..
        } = &self.way
        else {
            return None;
        };
        let words = std::iter::once(program).chain(remove);
        Some(
            words
                .map(|word| match word.contains(char::is_whitespace) {
                    true => format!("\"{word}\""),
                    false => word.clone(),
                })
                .collect::<Vec<_>>()
                .join(" "),
        )
    }

    /// Whether removing it takes rights gwt does not ask for (FR-013).
    fn needs_administrator(&self) -> bool {
        matches!(&self.way, Way::Managed { touches, .. }
            if touches.iter().any(|folder| folder.is_dir() && tempfile::tempfile_in(folder).is_err()))
    }
}

/// One copy of a tool, for the person to read before anything is removed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CopyView {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// The package manager it came from, when gwt can tell.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    pub official: bool,
    /// What removes it. `None` when gwt cannot tell, or for the official one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub removal: Option<String>,
    /// The person has to run `removal`: it takes an administrator.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub by_hand: bool,
}

/// The copies of a tool the person has something to decide about: more than
/// one, or one that its maker's own way did not install. Empty otherwise.
pub fn copies_to_settle(
    agent_id: &str,
    config_path: &Path,
    cwd: &Path,
) -> Result<Vec<CopyView>, String> {
    let Some(descriptor) = gwt_agent::builtin_agent_descriptor_for_command(agent_id) else {
        return Ok(Vec::new());
    };
    let environment = host_environment(config_path)?;
    let copies = tool_copies(descriptor, &environment.0);
    if copies.iter().all(|copy| copy.official) {
        return Ok(Vec::new());
    }
    Ok(copies
        .iter()
        .map(|copy| CopyView {
            path: redact_output(&copy.path.display().to_string(), &HashMap::new()),
            version: version_of(&copy.path, &environment, cwd),
            by: match &copy.way {
                Way::Managed { by, .. } => Some((*by).to_owned()),
                _ => None,
            },
            official: copy.official,
            removal: (!copy.official).then(|| copy.removal()).flatten(),
            by_hand: !copy.official && copy.needs_administrator(),
        })
        .collect())
}

/// Whether the person has to choose between copies before gwt updates one.
pub fn has_several_copies(agent_id: &str, config_path: &Path) -> bool {
    gwt_agent::builtin_agent_descriptor_for_command(agent_id)
        .zip(host_environment(config_path).ok())
        .is_some_and(|(tool, environment)| tool_copies(tool, &environment.0).len() > 1)
}

fn host_environment(config_path: &Path) -> Result<Environment, String> {
    Ok(
        LaunchEnvironment::from_active_profile(config_path, gwt_agent::LaunchRuntimeTarget::Host)?
            .into_parts(),
    )
}

/// The name of the program itself: `gh copilot` runs `copilot`.
fn program_name(descriptor: &BuiltinAgentDescriptor) -> &'static str {
    match descriptor.id {
        AgentId::Copilot => "copilot",
        _ => descriptor.command,
    }
}

/// Its maker's own way is an npm package.
fn npm_is_official(descriptor: &BuiltinAgentDescriptor) -> bool {
    descriptor.id == AgentId::Copilot
}

fn package(descriptor: &BuiltinAgentDescriptor) -> Option<&'static str> {
    match descriptor.id {
        AgentId::Copilot => Some("@github/copilot"),
        _ => descriptor.distribution.npm_package(),
    }
}

/// Every copy of the tool on this computer, the one that runs first in front.
pub(crate) fn tool_copies(
    descriptor: &BuiltinAgentDescriptor,
    environment: &HashMap<String, String>,
) -> Vec<ToolCopy> {
    let places = OfficialPlaces::of(descriptor, environment);
    let path = environment.get("PATH").map(String::as_str).unwrap_or("");
    // gwt's own copies of a kept version are not the person's.
    let own = gwt_agent::kept_versions_directory(descriptor.command);
    let mut found: Vec<(String, ToolCopy)> = Vec::new();
    let mut left_by_npm = None;
    for folder in std::env::split_paths(path).chain(places.commands.iter().cloned()) {
        if !folder.is_absolute() || folder.starts_with(&own) || is_windows_drive(&folder) {
            continue;
        }
        let Ok(program) = which::which_in(program_name(descriptor), Some(&folder), &folder) else {
            continue;
        };
        let resolved = canonical(&program);
        let way = places.way_of(&program, &resolved, package(descriptor));
        if way == Way::Unknown && places.is_left_by_npm(&resolved) {
            left_by_npm.get_or_insert(program);
            continue;
        }
        let key = match &way {
            Way::Official => "official".to_owned(),
            Way::Managed { by, remove, .. } => format!("{by} {remove:?}"),
            Way::Unknown => resolved.display().to_string(),
        };
        if found.iter().any(|(known, _)| *known == key) {
            continue;
        }
        let official = way == Way::Official
            || (npm_is_official(descriptor) && matches!(way, Way::Managed { by: "npm", .. }));
        found.push((
            key,
            ToolCopy {
                path: program,
                way,
                official,
            },
        ));
    }
    if let (Some(path), true) = (left_by_npm, found.is_empty()) {
        // The package is gone and what its install step put there still runs.
        return vec![ToolCopy {
            path,
            way: Way::Unknown,
            official: false,
        }];
    }
    found.into_iter().map(|(_, copy)| copy).collect()
}

fn canonical(path: &Path) -> PathBuf {
    dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// WSL puts the folders of Windows on the `PATH` too. Those are the tools of
/// another computer as far as this one can manage them.
fn is_windows_drive(folder: &Path) -> bool {
    cfg!(target_os = "linux")
        && folder.strip_prefix("/mnt").is_ok_and(|rest| {
            rest.components()
                .next()
                .is_some_and(|drive| drive.as_os_str().len() == 1)
        })
}

/// Where the maker's own installer puts a tool.
struct OfficialPlaces {
    /// Folders its command is in, also when they are not on the `PATH`.
    commands: Vec<PathBuf>,
    /// What is under these came from that installer. Empty when only the folder
    /// of the command tells.
    roots: Vec<PathBuf>,
    /// The folder of Grok Build, which its npm package writes to as well.
    grok: Option<PathBuf>,
}

impl OfficialPlaces {
    fn of(descriptor: &BuiltinAgentDescriptor, environment: &HashMap<String, String>) -> Self {
        let set = |name: &str| {
            environment
                .get(name)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        };
        let mut places = Self {
            commands: Vec::new(),
            roots: Vec::new(),
            grok: None,
        };
        let Some(home) = home_directory(environment) else {
            return places;
        };
        let bin = home.join(".local").join("bin");
        let programs = set("LOCALAPPDATA").filter(|_| cfg!(windows));
        match descriptor.id {
            AgentId::ClaudeCode => {
                places.roots = with_command(&bin, home.join(".local/share/claude"));
                places.commands = vec![bin];
            }
            AgentId::Codex => {
                let codex = set("CODEX_HOME").unwrap_or_else(|| home.join(".codex"));
                places.roots = vec![
                    codex.join("packages").join("standalone"),
                    home.join(".codex").join("packages").join("standalone"),
                ];
                places.commands = vec![bin];
                if let Some(programs) = programs {
                    let codex = programs.join("Programs").join("OpenAI").join("Codex");
                    places.commands.push(codex.join("bin"));
                    places.roots.push(codex);
                }
            }
            AgentId::GrokBuild => {
                let grok = set("GROK_HOME").unwrap_or_else(|| home.join(".grok"));
                places.commands = vec![grok.join("bin")];
                places.roots = vec![grok.clone()];
                places.grok = Some(grok);
            }
            AgentId::Antigravity | AgentId::MuseCode => {
                places.commands = vec![bin];
                if let Some(programs) = programs {
                    places.commands.extend(match descriptor.command {
                        "agy" => Some(programs.join("agy").join("bin")),
                        "muse" => Some(programs.join("Programs").join("muse")),
                        _ => None,
                    });
                }
            }
            _ => {}
        }
        // Compared with paths whose links are followed.
        for root in &mut places.roots {
            *root = canonical(root);
        }
        places
    }

    fn is_left_by_npm(&self, resolved: &Path) -> bool {
        self.grok
            .as_ref()
            .is_some_and(|grok| resolved.starts_with(canonical(grok)))
    }

    fn way_of(&self, program: &Path, resolved: &Path, package: Option<&str>) -> Way {
        if let Some(way) = homebrew(resolved).or_else(|| winget(resolved)) {
            return way;
        }
        if let Some(package) = package {
            if is_standalone_archive(resolved, package) {
                return Way::Official;
            }
            if let Some(folder) = package_folder(program, resolved, package) {
                return of_package_manager(&folder, package);
            }
        }
        let official = match &self.grok {
            Some(grok) => {
                resolved.starts_with(canonical(grok))
                    && !crate::agent_maintenance::grok_is_from_npm(grok)
            }
            None => {
                self.roots.iter().any(|root| resolved.starts_with(root))
                    || (self.roots.is_empty()
                        && self
                            .commands
                            .iter()
                            .any(|folder| program.parent() == Some(folder)))
            }
        };
        match official {
            true => Way::Official,
            false => Way::Unknown,
        }
    }
}

/// The folder of an installer, and the one its command is a file of its own in.
/// Without the former, what is in the latter came from somewhere else.
fn with_command(bin: &Path, installed: PathBuf) -> Vec<PathBuf> {
    match installed.is_dir() {
        true => vec![bin.to_path_buf(), installed],
        false => vec![installed],
    }
}

/// The parts of `path` as text, for the folders package managers are known by.
fn parts(path: &Path) -> Vec<&str> {
    path.components()
        .filter_map(|part| part.as_os_str().to_str())
        .collect()
}

fn homebrew(resolved: &Path) -> Option<Way> {
    let parts = parts(resolved);
    let at = parts
        .iter()
        .position(|part| matches!(*part, "Cellar" | "Caskroom"))?;
    let name = parts.get(at + 1)?;
    // A package that npm put inside Homebrew's Node.js is npm's.
    if name.starts_with("node") {
        return None;
    }
    let prefix: PathBuf = resolved.components().take(at).collect();
    let brew = prefix.join("bin").join("brew");
    let mut remove = vec!["uninstall".to_owned()];
    if parts[at] == "Caskroom" {
        remove.push("--cask".into());
    }
    remove.push((*name).into());
    Some(Way::Managed {
        by: "Homebrew",
        program: match brew.is_file() {
            true => brew.display().to_string(),
            false => "brew".into(),
        },
        remove,
        touches: vec![prefix.join(parts[at]).join(name)],
    })
}

fn winget(resolved: &Path) -> Option<Way> {
    let parts = parts(resolved);
    let at = parts
        .windows(2)
        .position(|pair| pair[0].eq_ignore_ascii_case("winget") && pair[1] == "Packages")?;
    let id = parts.get(at + 2)?.split('_').next()?;
    Some(Way::Managed {
        by: "WinGet",
        program: "winget".into(),
        remove: [
            "uninstall",
            "--id",
            id,
            "--exact",
            "--disable-interactivity",
        ]
        .map(str::to_owned)
        .to_vec(),
        touches: Vec::new(),
    })
}

/// The maker's archive carries the package's files in a layout of its own, with
/// a manifest that names it.
fn is_standalone_archive(resolved: &Path, package: &str) -> bool {
    resolved
        .ancestors()
        .skip(1)
        .take(3)
        .filter(|folder| !folder.join("package.json").is_file())
        .any(|folder| {
            std::fs::read_to_string(folder.join("manifest.json"))
                .ok()
                .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
                .is_some_and(|manifest| {
                    manifest.get("name").and_then(serde_json::Value::as_str) == Some(package)
                })
        })
}

/// The folder a package manager keeps the package in.
fn package_folder(program: &Path, resolved: &Path, package: &str) -> Option<PathBuf> {
    let folder = Path::new("node_modules").join(package);
    resolved
        .ancestors()
        .find(|ancestor| ancestor.ends_with(&folder))
        .map(Path::to_path_buf)
        // The commands npm makes on Windows sit beside `node_modules`.
        .or_else(|| {
            Some(program.parent()?.join(folder)).filter(|beside| cfg!(windows) && beside.is_dir())
        })
}

fn of_package_manager(folder: &Path, package: &str) -> Way {
    // `@scope/name` is two folders.
    let Some(modules) = folder.ancestors().nth(package.split('/').count()) else {
        return Way::Unknown;
    };
    let within = parts(folder);
    for (mark, by) in [(".bun", "bun"), ("pnpm", "pnpm")] {
        if within.contains(&mark) {
            return Way::Managed {
                by,
                program: by.into(),
                remove: vec!["remove".into(), "-g".into(), package.into()],
                touches: vec![modules.to_path_buf()],
            };
        }
    }
    let Some(above) = modules.parent() else {
        return Way::Unknown;
    };
    let (prefix, commands) = match above.file_name().is_some_and(|name| name == "lib") {
        true => match above.parent() {
            Some(prefix) => (prefix, prefix.join("bin")),
            None => return Way::Unknown,
        },
        false if cfg!(windows) => (above, above.to_path_buf()),
        // Not where a global install goes.
        false => return Way::Unknown,
    };
    Way::Managed {
        by: "npm",
        program: "npm".into(),
        remove: vec![
            "uninstall".into(),
            "-g".into(),
            "--prefix".into(),
            prefix.display().to_string(),
            package.into(),
        ],
        touches: vec![modules.to_path_buf(), commands],
    }
}

/// The version one copy answers with, or `None` when it does not run.
fn version_of(program: &Path, environment: &Environment, cwd: &Path) -> Option<String> {
    AgentDetector::detect_by_command_with_environment(
        &program.display().to_string(),
        &environment.0,
        &environment.1,
        Some(cwd),
    )?
    .version
}

/// The address in the command its maker gives.
pub(crate) fn script_address(command: &str) -> Option<&str> {
    let address = &command[command.find("https://")?..];
    let end = address
        .find(|character: char| character.is_whitespace() || "|;)\"'".contains(character))
        .unwrap_or(address.len());
    Some(&address[..end])
}

fn host_of(address: &str) -> Option<&str> {
    let host = address
        .strip_prefix("https://")?
        .split(['/', '?', '#'])
        .next()?;
    (!host.is_empty() && !host.contains(['@', ':'])).then_some(host)
}

/// Where a maker keeps its installer on a server with another name.
const OTHER_SERVERS: [(&str, &str); 1] = [("chatgpt.com", "releases.openai.com")];

/// Whether `reached` is still the maker's own server.
fn same_maker(asked: &str, reached: &str) -> bool {
    let (Some(asked), Some(reached)) = (host_of(asked), host_of(reached)) else {
        return false;
    };
    reached == asked
        || reached.ends_with(&format!(".{asked}"))
        || OTHER_SERVERS.contains(&(asked, reached))
}

/// Runs the command of [`BuiltinAgentDescriptor::official_install_command`]
/// that pipes a script into a shell. The script is fetched whole first, so that
/// neither a broken download nor another server's answer runs.
pub(crate) fn run_script(
    command: &str,
    environment: &Environment,
    cwd: &Path,
) -> Result<SpawnOutput, String> {
    let address = script_address(command)
        .ok_or_else(|| "The install command names no address".to_string())?;
    let folder = tempfile::tempdir()
        .map_err(|error| format!("Cannot make a folder for the installer: {error}"))?;
    let script = folder.path().join(if cfg!(windows) {
        "install.ps1"
    } else {
        "install.sh"
    });
    let args = [
        "--fail",
        "--silent",
        "--show-error",
        "--location",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--connect-timeout",
        "10",
        "--max-time",
        "50",
        "--output",
        &script.display().to_string(),
        "--write-out",
        "%{url_effective}",
        address,
    ]
    .map(str::to_string);
    let fetched = execute("curl", &args, environment, cwd, DOWNLOAD_TIMEOUT)?;
    if !fetched.success() {
        return Err(format!(
            "Cannot get the installer from {}. {}",
            host_of(address).unwrap_or(address),
            process_failure(&fetched)
        ));
    }
    let reached = fetched.stdout.trim();
    if !same_maker(address, reached) {
        return Err(format!(
            "{} sent gwt on to {} for the installer, so gwt did not run it. Install it as its maker's page describes.",
            host_of(address).unwrap_or(address),
            host_of(reached).unwrap_or("another address")
        ));
    }
    let text = std::fs::read_to_string(&script)
        .map_err(|error| format!("Cannot read the installer: {error}"))?;
    if text.trim().is_empty() || is_a_page(&text) {
        return Err(format!(
            "{} did not answer with an installer. Try again later.",
            host_of(address).unwrap_or(address)
        ));
    }
    let (program, args) =
        crate::agent_maintenance::shell_command(from_file(command, address, &script));
    #[cfg(not(test))]
    let timeout = INSTALL_TIMEOUT;
    #[cfg(test)]
    let timeout = SCRIPT_TIMEOUT.get();
    execute(&program, &args, environment, cwd, timeout)
}

#[cfg(test)]
thread_local! {
    static SCRIPT_TIMEOUT: std::cell::Cell<Duration> = const { std::cell::Cell::new(INSTALL_TIMEOUT) };
}

/// `<#` opens a comment in PowerShell.
fn is_a_page(text: &str) -> bool {
    let text = text.trim_start_matches('\u{feff}').trim_start();
    text.starts_with('<') && !text.starts_with("<#")
}

/// `command` with the fetched file where it would fetch.
fn from_file(command: &str, address: &str, script: &Path) -> String {
    let script = script.display().to_string();
    if command.starts_with("powershell") {
        // A company can turn off calls like `[IO.File]::ReadAllText`.
        let read = format!(
            "(Get-Content -Raw -Encoding UTF8 -LiteralPath '{}')",
            script.replace('\'', "''")
        );
        command.replace(&format!("irm {address}"), &read)
    } else {
        let read = format!("cat '{}'", script.replace('\'', "'\\''"));
        command.replace(&format!("curl -fsSL {address}"), &read)
    }
}

/// Why a tool is not updated while more than one copy of it is here.
pub(crate) fn several_copies(name: &str, copies: &[ToolCopy]) -> String {
    format!(
        "This computer has {} copies of {name}: {}. gwt updates none of them until one is left. Open {name} under Tools to see them.",
        copies.len(),
        copies
            .iter()
            .map(|copy| match &copy.way {
                Way::Official => "its maker's installer",
                Way::Managed { by, .. } => by,
                Way::Unknown => "one gwt does not know",
            })
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// Installs the tool its maker's own way, checks that it runs, and only then
/// removes the other copies. What fails on the way leaves those as they were.
/// Sign-ins, settings and conversations are in folders of their own, which
/// nothing here touches.
pub fn use_official_copy(agent_id: &str, config_path: &Path, cwd: &Path) -> MaintenanceResult {
    let mut result = MaintenanceResult {
        agent_id: agent_id.to_string(),
        action: MaintenanceAction::UseOfficial,
        before_version: None,
        after_version: None,
        success: false,
        message: String::new(),
        not_out_yet: false,
    };
    let environment = match host_environment(config_path) {
        Ok(environment) => environment,
        Err(error) => {
            result.message = format!("Cannot load the active Host profile: {error}");
            return result;
        }
    };
    let outcome = switch(agent_id, config_path, cwd, &environment, &mut result);
    result.success = outcome.is_ok();
    result.message = redact_output(
        &outcome.unwrap_or_else(|message| message),
        // The person needs the paths, and the profile holds its folders too.
        &environment
            .0
            .into_iter()
            .filter(|(name, _)| gwt_agent::is_secret_env_key(name))
            .collect(),
    );
    result
}

fn switch(
    agent_id: &str,
    config_path: &Path,
    cwd: &Path,
    environment: &Environment,
    result: &mut MaintenanceResult,
) -> Result<String, String> {
    let descriptor = gwt_agent::builtin_agent_descriptor_for_command(agent_id)
        .ok_or_else(|| "Choose an agent from the supported catalog".to_string())?;
    let name = descriptor.display_name;
    let before = tool_copies(descriptor, &environment.0);
    let (Some(first), true) = (before.first(), before.iter().any(|copy| !copy.official)) else {
        return Err(format!("There is no other copy of {name} to replace."));
    };
    result.before_version = version_of(&first.path, environment, cwd);
    let others: Vec<_> = before.iter().filter(|copy| !copy.official).collect();
    let places = OfficialPlaces::of(descriptor, &environment.0);
    let program = format!(
        "{}{}",
        program_name(descriptor),
        std::env::consts::EXE_SUFFIX
    );
    // The installer puts its command there, over what the person made. The
    // `PATH` may lead to it by another name.
    if let Some(own) = (places.commands.iter())
        .map(|folder| folder.join(&program))
        .find(|there| {
            let resolved = canonical(there);
            std::fs::symlink_metadata(there).is_ok()
                && places.way_of(there, &resolved, package(descriptor)) == Way::Unknown
                && !places.is_left_by_npm(&resolved)
        })
    {
        return Err(format!(
            "The installer would replace {}, and gwt cannot tell where that came from. Move it to another folder first. Nothing was changed.",
            own.display()
        ));
    }
    let commands: Vec<_> = (places.commands.iter().map(|folder| folder.join(&program)))
        .chain(others.iter().map(|copy| copy.path.clone()))
        .collect();
    let earlier = Commands::remember(&commands)?;

    let output = run_install(descriptor, environment, cwd).map_err(|error| {
        earlier.put_back();
        format!("{error} Nothing was removed.")
    })?;

    // Folders the installer made are on the `PATH` from now on.
    let environment = host_environment(config_path)?;
    let after = tool_copies(descriptor, &environment.0);
    let official = after.iter().find(|copy| copy.official);
    let version = official.and_then(|copy| version_of(&copy.path, &environment, cwd));
    let (Some(official), Some(version), true) = (official, version, output.success()) else {
        earlier.put_back();
        return Err(format!(
            "{} Nothing was removed, and {name} stays as it was.",
            match output.success() {
                true => format!("The installer finished, but its {name} does not run here."),
                false => process_failure(&output),
            }
        ));
    };
    result.after_version = Some(version.clone());
    if !is_reachable(&official.path, &environment.0) {
        return Err(format!(
            "{name} {version} is installed at {}, but gwt cannot see that folder yet. Restart gwt and choose this again. Nothing was removed.",
            official.path.display()
        ));
    }
    register_install_directory_on_shell_path(descriptor, &official.path, &environment.0);

    let installed = Commands::remember(std::slice::from_ref(&official.path))?;
    // `brew uninstall` takes away what nothing else needs any more too, such as
    // the Node.js that other tools of the person's run on.
    let mut environment = environment;
    environment
        .0
        .insert("HOMEBREW_NO_AUTOREMOVE".into(), "1".into());

    let mut removed = Vec::new();
    let mut left = Vec::new();
    for copy in others {
        let path = copy.path.display();
        let Way::Managed {
            program, remove, ..
        } = &copy.way
        else {
            left.push(format!("{path} (remove it the way you installed it)"));
            continue;
        };
        let by_hand = copy.removal().unwrap_or_default();
        if copy.needs_administrator() {
            left.push(format!(
                "{path} (an administrator can remove it: {by_hand})"
            ));
            continue;
        }
        let gone =
            execute(program, remove, &environment, cwd, INSTALL_TIMEOUT).and_then(|output| {
                let gone =
                    copy.path == official.path || std::fs::symlink_metadata(&copy.path).is_err();
                if output.success() && gone {
                    Ok(())
                } else {
                    Err(process_failure(&output))
                }
            });
        match gone {
            Ok(()) => removed.push(path.to_string()),
            Err(error) => left.push(format!("{path} (run {by_hand}; it failed here: {error})")),
        }
    }
    // A package manager takes the command away by its name, whoever made it.
    if version_of(&official.path, &environment, cwd).is_none() {
        installed.put_back();
    }
    if version_of(&official.path, &environment, cwd).is_none() {
        run_install(descriptor, &environment, cwd)?;
        if version_of(&official.path, &environment, cwd).is_none() {
            return Err(format!("{name} from its maker's installer does not run any more. Install it again under Tools."));
        }
    }
    let mut message = format!("{name} {version} now comes from its maker's own installer.");
    if !removed.is_empty() {
        message.push_str(&format!(" Removed: {}.", removed.join(", ")));
    }
    if left.is_empty() {
        Ok(message)
    } else {
        Err(format!("{message} Still here: {}.", left.join("; ")))
    }
}

/// The commands an install may put its own in place of, to put them back.
struct Commands {
    /// The files themselves, where a command is no link.
    kept: tempfile::TempDir,
    were: Vec<(PathBuf, Was)>,
}

#[derive(PartialEq)]
enum Was {
    Nothing,
    Link(PathBuf),
    File(String),
}

impl Commands {
    fn remember(commands: &[PathBuf]) -> Result<Self, String> {
        let failed =
            |error| format!("Cannot keep what is there now: {error}. Nothing was changed.");
        let kept = tempfile::tempdir().map_err(failed)?;
        let mut were = Vec::new();
        for (index, path) in commands.iter().enumerate() {
            let was = match std::fs::symlink_metadata(path) {
                Err(_) => Was::Nothing,
                Ok(found) if found.is_symlink() => {
                    Was::Link(std::fs::read_link(path).map_err(failed)?)
                }
                Ok(_) => {
                    let name = index.to_string();
                    std::fs::copy(path, kept.path().join(&name)).map_err(failed)?;
                    Was::File(name)
                }
            };
            were.push((path.clone(), was));
        }
        Ok(Self { kept, were })
    }

    fn put_back(&self) {
        for (path, was) in &self.were {
            let there = std::fs::read_link(path).ok();
            if matches!(was, Was::Link(target) if there.as_ref() == Some(target)) {
                continue;
            }
            if std::fs::symlink_metadata(path).is_ok() {
                if let Err(error) = std::fs::remove_file(path) {
                    tracing::warn!(%error, "the command of a tool could not be put aside");
                    continue;
                }
            }
            let done = match was {
                Was::Nothing => Ok(()),
                Was::File(name) => std::fs::copy(self.kept.path().join(name), path).map(|_| ()),
                #[cfg(unix)]
                Was::Link(target) => std::os::unix::fs::symlink(target, path),
                #[cfg(windows)]
                Was::Link(target) => std::os::windows::fs::symlink_file(target, path),
            };
            if let Err(error) = done {
                tracing::warn!(%error, "the command of a tool could not be put back");
            }
        }
    }
}

/// Installs a tool its maker's own way.
pub(crate) fn run_install(
    descriptor: &BuiltinAgentDescriptor,
    environment: &Environment,
    cwd: &Path,
) -> Result<SpawnOutput, String> {
    let command = descriptor
        .official_install_command()
        .ok_or_else(|| "No installer is available; install this CLI manually".to_string())?;
    match command.strip_prefix("npm ") {
        Some(args) => {
            let args: Vec<_> = args.split_whitespace().map(str::to_owned).collect();
            execute("npm", &args, environment, cwd, INSTALL_TIMEOUT)
        }
        None => run_script(&command, environment, cwd),
    }
}

fn is_reachable(program: &Path, environment: &HashMap<String, String>) -> bool {
    let Some(folder) = program.parent().map(canonical) else {
        return false;
    };
    environment.get("PATH").is_some_and(|path| {
        std::env::split_paths(path).any(|entry| entry.is_absolute() && canonical(&entry) == folder)
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

    /// A home with Codex from npm, signed in, and `npm` and `curl` that do what
    /// the real ones do to it. Both write what they were asked to `calls`.
    struct Machine {
        root: tempfile::TempDir,
        config: PathBuf,
    }

    const PACKAGE: &str = "lib/node_modules/@openai/codex";
    /// Where the maker's installer puts Codex.
    const OFFICIAL: &str = r#"to="$HOME/.codex/packages/standalone/releases/2"
mkdir -p "$to" "$HOME/.local/bin"
printf '#!/bin/sh\nprintf "codex-cli 2.0.0\\n"\n' > "$to/codex"
chmod +x "$to/codex"
ln -sf "$to/codex" "$HOME/.local/bin/codex""#;

    impl Machine {
        /// `prefix` is npm's, inside the home.
        fn new(prefix: &str) -> Self {
            let root = tempfile::tempdir().unwrap();
            let machine = Self {
                config: root.path().join("config.toml"),
                root,
            };
            let npm = machine.at(prefix);
            machine.program(
                &format!("{prefix}/{PACKAGE}/bin/codex"),
                "printf 'codex-cli 1.0.0\\n'",
            );
            std::fs::create_dir_all(npm.join("bin")).unwrap();
            symlink(
                format!("../{PACKAGE}/bin/codex"),
                npm.join("bin").join("codex"),
            )
            .unwrap();
            machine.program(
                "tools/npm",
                &format!(
                    "printf 'npm %s\\n' \"$*\" >> \"$HOME/calls\"
if [ \"$1\" = view ]; then printf '\"2.0.0\"\\n'; fi
if [ \"$1\" = uninstall ]; then rm -r \"$4/{PACKAGE}\"; rm \"$4/bin/codex\"; fi"
                ),
            );
            machine.maker_sends(OFFICIAL, "$1");
            for (name, text) in [
                ("auth.json", "{\"tokens\":\"the sign-in\"}"),
                ("config.toml", "model = \"mine\"\n"),
                ("sessions/one.jsonl", "{}\n"),
            ] {
                let file = machine.at(".codex").join(name);
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(file, text).unwrap();
            }
            let mut settings = gwt_config::Settings::default();
            settings.profiles.profiles[0].env_vars.extend([
                ("HOME".to_owned(), machine.at("").display().to_string()),
                (
                    "PATH".to_owned(),
                    format!(
                        "{}:{}:{}:/usr/bin:/bin",
                        machine.at("tools").display(),
                        npm.join("bin").display(),
                        machine.at(".local/bin").display()
                    ),
                ),
            ]);
            settings.save(&machine.config).unwrap();
            machine
        }

        fn at(&self, path: &str) -> PathBuf {
            self.root.path().join(path)
        }

        fn program(&self, path: &str, script: &str) {
            let path = self.at(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        /// What `curl` saves, and the address it says it came from.
        fn maker_sends(&self, script: &str, from: &str) {
            self.program(
                "tools/curl",
                &format!(
                    "while [ $# -gt 1 ]; do if [ \"$1\" = --output ]; then out=$2; fi; shift; done
printf 'curl %s\\n' \"$1\" >> \"$HOME/calls\"
cat > \"$out\" <<'INSTALLER'
{script}
INSTALLER
printf '%s' \"{from}\""
                ),
            );
        }

        fn copies(&self) -> Vec<(String, bool)> {
            copies(&self.config)
        }

        fn switch(&self) -> MaintenanceResult {
            use_official_copy("codex", &self.config, self.root.path())
        }

        fn calls(&self) -> String {
            std::fs::read_to_string(self.at("calls")).unwrap_or_default()
        }

        /// What `codex` in a terminal answers now.
        fn runs(&self) -> Option<String> {
            let environment = host_environment(&self.config).unwrap();
            version_of(Path::new("codex"), &environment, self.root.path())
        }

        fn is_signed_in(&self) {
            for (name, text) in [
                ("auth.json", "{\"tokens\":\"the sign-in\"}"),
                ("config.toml", "model = \"mine\"\n"),
                ("sessions/one.jsonl", "{}\n"),
            ] {
                let kept = std::fs::read_to_string(self.at(".codex").join(name)).unwrap();
                assert_eq!(kept, text, "{name}");
            }
        }
    }

    fn copies(config: &Path) -> Vec<(String, bool)> {
        let environment = host_environment(config).unwrap();
        let codex = gwt_agent::builtin_agent_descriptor_for_command("codex").unwrap();
        tool_copies(codex, &environment.0)
            .into_iter()
            .map(|copy| (copy.path.display().to_string(), copy.official))
            .collect()
    }

    #[test]
    fn the_official_copy_is_in_place_before_the_other_one_goes() {
        let machine = Machine::new("npm");
        let shown = copies_to_settle("codex", &machine.config, machine.root.path()).unwrap();
        let [copy] = shown.as_slice() else {
            panic!("one copy: {shown:?}")
        };
        assert_eq!(copy.by.as_deref(), Some("npm"));
        assert_eq!(copy.version.as_deref(), Some("codex-cli 1.0.0"));
        assert!(!copy.official && !copy.by_hand);
        assert!(copy
            .removal
            .as_ref()
            .unwrap()
            .starts_with("npm uninstall -g --prefix "));
        assert_eq!(machine.calls(), "", "looking changes nothing");

        let result = machine.switch();
        assert!(result.success, "{}", result.message);
        assert_eq!(result.before_version.as_deref(), Some("codex-cli 1.0.0"));
        assert_eq!(result.after_version.as_deref(), Some("codex-cli 2.0.0"));
        let calls = machine.calls();
        let order: Vec<_> = calls.lines().map(|line| &line[..5]).collect();
        assert_eq!(order, ["curl ", "npm u"], "{calls}");
        assert_eq!(machine.copies().len(), 1);
        assert_eq!(machine.runs().as_deref(), Some("codex-cli 2.0.0"));
        assert!(!machine.at("npm").join(PACKAGE).exists());
        machine.is_signed_in();
        assert_eq!(
            copies_to_settle("codex", &machine.config, machine.root.path()),
            Ok(Vec::new())
        );
        assert!(!machine.switch().success, "nothing is left to replace");
    }

    #[test]
    fn what_fails_on_the_way_leaves_the_other_copy() {
        for prefix in ["npm", ".local"] {
            for (script, from, says) in [
                // It is there and does not run.
                (
                    OFFICIAL.replace("2.0.0", "2.0.0\\n\"\nexit 3 #"),
                    "$1",
                    "does not run",
                ),
                ("exit 7".to_owned(), "$1", "status 7"),
                // Nothing of these may run.
                (
                    OFFICIAL.to_owned(),
                    "https://example.com/install.sh",
                    "example.com",
                ),
                (
                    OFFICIAL.to_owned(),
                    "https://evilchatgpt.com/install.sh",
                    "evilchatgpt.com",
                ),
                (
                    OFFICIAL.to_owned(),
                    "http://chatgpt.com/install.sh",
                    "another address",
                ),
                (
                    "<html>Not now</html>".to_owned(),
                    "$1",
                    "did not answer with an installer",
                ),
            ] {
                let machine = Machine::new(prefix);
                machine.maker_sends(&script, from);
                let result = machine.switch();
                assert!(!result.success);
                assert!(result.message.contains(says), "{says}: {}", result.message);
                assert!(
                    result.message.contains("Nothing was removed"),
                    "{}",
                    result.message
                );
                assert!(!machine.calls().contains("uninstall"), "{says}");
                assert_eq!(machine.copies().len(), 1, "{prefix}: {says}");
                assert_eq!(
                    machine.runs().as_deref(),
                    Some("codex-cli 1.0.0"),
                    "{prefix}: {says}"
                );
                machine.is_signed_in();
            }
        }
    }

    /// npm takes `~/.local/bin/codex` away by its name, also when it is the new
    /// one that has it by then.
    #[test]
    fn a_shared_command_folder_ends_with_the_official_command() {
        let machine = Machine::new(".local");
        let result = machine.switch();
        assert!(result.success, "{}", result.message);
        assert_eq!(machine.runs().as_deref(), Some("codex-cli 2.0.0"));
        assert_eq!(machine.copies().len(), 1);
        assert!(!machine.at(".local").join(PACKAGE).exists());
    }

    /// The installer would put its command over a script the person wrote.
    #[test]
    fn a_program_of_the_persons_is_not_replaced() {
        let machine = Machine::new("npm");
        machine.program(".local/bin/codex", "printf 'mine 9.9.9\\n'");
        let result = machine.switch();
        assert!(!result.success);
        assert!(
            result.message.contains("Nothing was changed"),
            "{}",
            result.message
        );
        assert_eq!(machine.calls(), "");
        let mine = std::fs::read_to_string(machine.at(".local/bin/codex")).unwrap();
        assert!(mine.contains("mine"));
    }

    /// The same, where the `PATH` leads there by a link.
    #[test]
    fn a_program_of_the_persons_is_known_by_every_name() {
        let machine = Machine::new("npm");
        std::fs::remove_dir_all(machine.at("npm")).unwrap();
        machine.program(".local/bin/codex", "printf 'mine 9.9.9\\n'");
        std::fs::create_dir_all(machine.at("npm")).unwrap();
        symlink(machine.at(".local/bin"), machine.at("npm/bin")).unwrap();
        let result = machine.switch();
        assert!(!result.success);
        assert_eq!(machine.calls(), "");
        let mine = std::fs::read_to_string(machine.at(".local/bin/codex")).unwrap();
        assert!(mine.contains("mine"));
    }

    /// Claude Code may have a command that is a file of its own.
    #[test]
    fn a_command_without_its_installers_folder_is_the_persons() {
        let (tool, folder) = ("claude", ".local/share/claude");
        let machine = Machine::new("npm");
        machine.program(&format!(".local/bin/{tool}"), "printf '1.0.0\\n'");
        let descriptor = gwt_agent::builtin_agent_descriptor_for_command(tool).unwrap();
        let official = || {
            let environment = host_environment(&machine.config).unwrap();
            let copies = tool_copies(descriptor, &environment.0);
            assert_eq!(copies.len(), 1, "{tool}");
            copies[0].official
        };
        assert!(!official(), "{tool}");
        let result = use_official_copy(tool, &machine.config, machine.root.path());
        assert!(!result.success && machine.calls().is_empty(), "{tool}");
        std::fs::create_dir_all(machine.at(folder)).unwrap();
        assert!(official(), "{tool}");
    }

    #[test]
    fn codex_comes_from_the_server_openai_keeps_it_on() {
        let machine = Machine::new("npm");
        machine.maker_sends(OFFICIAL, "https://releases.openai.com/codex/install.sh");
        let result = machine.switch();
        assert!(result.success, "{}", result.message);
    }

    #[test]
    fn no_copy_is_lost_when_the_second_install_cannot_run() {
        let machine = Machine::new(".local");
        let curl = std::fs::read_to_string(machine.at("tools/curl")).unwrap();
        let once = curl.replacen(
            "#!/bin/sh\n",
            "if [ -f \"$HOME/once\" ]; then exit 6; fi; : > \"$HOME/once\"\n",
            1,
        );
        machine.program("tools/curl", &once);
        let result = machine.switch();
        assert!(result.success, "{}", result.message);
        assert_eq!(machine.runs().as_deref(), Some("codex-cli 2.0.0"));
    }

    /// An installer that is stopped may have put its command there already.
    #[test]
    fn an_installer_that_never_ends_leaves_the_other_copy_running() {
        for prefix in ["npm", ".local"] {
            let machine = Machine::new(prefix);
            machine.maker_sends(&format!("{OFFICIAL}\nsleep 60"), "$1");
            SCRIPT_TIMEOUT.set(Duration::from_secs(5));
            let result = machine.switch();
            SCRIPT_TIMEOUT.set(INSTALL_TIMEOUT);
            assert!(!result.success);
            assert!(
                result.message.contains("Nothing was removed"),
                "{}",
                result.message
            );
            assert!(
                machine.at(".codex/packages/standalone").exists(),
                "it had begun"
            );
            assert_eq!(
                machine.runs().as_deref(),
                Some("codex-cli 1.0.0"),
                "{prefix}"
            );
            assert!(!machine.calls().contains("uninstall"));
            machine.is_signed_in();
        }
    }

    #[test]
    fn homebrew_removes_nothing_else() {
        let machine = Machine::new("npm");
        std::fs::remove_dir_all(machine.at("npm")).unwrap();
        machine.program(
            "brew/Caskroom/codex/1.0.0/codex",
            "printf 'codex-cli 1.0.0\\n'",
        );
        std::fs::create_dir_all(machine.at("npm/bin")).unwrap();
        symlink(
            machine.at("brew/Caskroom/codex/1.0.0/codex"),
            machine.at("npm/bin/codex"),
        )
        .unwrap();
        machine.program(
            "brew/bin/brew",
            "printf 'brew %s alone=%s\\n' \"$*\" \"$HOMEBREW_NO_AUTOREMOVE\" >> \"$HOME/calls\"\nrm \"$HOME/npm/bin/codex\"",
        );
        let result = machine.switch();
        assert!(result.success, "{}", result.message);
        let calls = machine.calls();
        assert!(
            calls.contains("brew uninstall --cask codex alone=1"),
            "{calls}"
        );
    }

    #[test]
    fn what_was_there_is_put_back() {
        let folder = tempfile::tempdir().unwrap();
        let at = |name: &str| folder.path().join(name);
        std::fs::write(at("file"), "mine").unwrap();
        symlink("file", at("link")).unwrap();
        let all = ["file", "link", "nothing"].map(at);
        let were = Commands::remember(&all).unwrap();
        for path in &all {
            let _ = std::fs::remove_file(path);
            symlink("/somewhere", path).unwrap();
        }
        were.put_back();
        assert_eq!(std::fs::read_to_string(at("file")).unwrap(), "mine");
        assert!(!at("file").is_symlink());
        assert_eq!(std::fs::read_link(at("link")).unwrap(), Path::new("file"));
        assert!(std::fs::symlink_metadata(at("nothing")).is_err());
    }

    #[test]
    fn a_copy_that_does_not_go_is_named_with_its_command() {
        let machine = Machine::new("npm");
        machine.program("tools/npm", "printf 'busy\\n' >&2; exit 1");
        let result = machine.switch();
        assert!(!result.success);
        assert!(
            result.message.contains("npm uninstall -g"),
            "{}",
            result.message
        );
        assert!(result.message.contains("busy"), "{}", result.message);
        assert_eq!(machine.copies().len(), 2);
        assert!(has_several_copies("codex", &machine.config));
    }

    /// The npm registry can name a version before the maker's installer has it.
    #[test]
    fn a_version_the_installer_does_not_have_yet_is_nothing_to_put_right() {
        let machine = Machine::new("npm");
        assert!(machine.switch().success);
        machine.program("tools/npm", "printf '\"3.0.0\"\\n'");
        let update = || {
            crate::agent_maintenance::run_maintenance(
                "codex",
                MaintenanceAction::Update,
                &machine.config,
                machine.root.path(),
            )
        };
        let result = update();
        assert!(!result.success && result.not_out_yet, "{}", result.message);
        machine.maker_sends("exit 7", "$1");
        let result = update();
        assert!(!result.success && !result.not_out_yet, "{}", result.message);
    }

    #[test]
    fn nothing_is_updated_while_there_are_two_copies() {
        let machine = Machine::new("npm");
        let update = || {
            crate::agent_maintenance::run_maintenance(
                "codex",
                MaintenanceAction::Update,
                &machine.config,
                machine.root.path(),
            )
        };
        // One from npm goes on being updated with npm.
        update();
        assert!(machine
            .calls()
            .contains("npm install -g @openai/codex@2.0.0"));
        machine.program(
            ".codex/packages/standalone/releases/1/codex",
            "printf 'codex-cli 1.0.0\\n'",
        );
        std::fs::create_dir_all(machine.at(".local/bin")).unwrap();
        symlink(
            machine.at(".codex/packages/standalone/releases/1/codex"),
            machine.at(".local/bin/codex"),
        )
        .unwrap();
        std::fs::remove_file(machine.at("calls")).unwrap();
        let result = update();
        assert!(!result.success);
        assert!(result.message.contains("2 copies"), "{}", result.message);
        assert_eq!(machine.calls(), "");

        // The official one alone is updated by its installer.
        std::fs::remove_file(machine.at("npm/bin/codex")).unwrap();
        let result = update();
        assert!(result.success, "{}", result.message);
        assert_eq!(result.after_version.as_deref(), Some("codex-cli 2.0.0"));
        assert!(!machine.calls().contains("npm install"));
        machine.is_signed_in();
    }

    #[test]
    fn a_tool_that_is_here_another_way_is_not_installed_a_second_time() {
        let machine = Machine::new("npm");
        let result = crate::agent_maintenance::run_maintenance(
            "codex",
            MaintenanceAction::Install,
            &machine.config,
            machine.root.path(),
        );
        assert!(!result.success);
        assert_eq!(machine.calls(), "");
    }

    #[test]
    fn each_way_in_is_told_apart_by_where_it_puts_the_tool() {
        let codex = gwt_agent::builtin_agent_descriptor_for_command("codex").unwrap();
        let places = OfficialPlaces::of(
            codex,
            &HashMap::from([("HOME".to_owned(), "/home/me".to_owned())]),
        );
        let way = |path: &str| {
            let path = Path::new(path);
            let way = places.way_of(path, path, package(codex));
            let copy = ToolCopy {
                path: path.into(),
                official: way == Way::Official,
                way,
            };
            (copy.official, copy.removal())
        };
        assert_eq!(
            way("/home/me/.codex/packages/standalone/releases/1/bin/codex"),
            (true, None)
        );
        // Folders of no machine: where `brew` is there, its own path is named.
        for (path, removal) in [
            (
                "/no-such-mac/homebrew/Caskroom/codex/1.0.0/codex",
                "brew uninstall --cask codex",
            ),
            (
                "/no-such-linux/.linuxbrew/Cellar/codex/1.0.0/bin/codex",
                "brew uninstall codex",
            ),
            (
                "/no-such-mac/homebrew/Cellar/node/24.0.0/lib/node_modules/@openai/codex/bin/codex.js",
                "npm uninstall -g --prefix /no-such-mac/homebrew/Cellar/node/24.0.0 @openai/codex",
            ),
            (
                "/home/me/.nvm/versions/node/v24.0.0/lib/node_modules/@openai/codex/bin/codex.js",
                "npm uninstall -g --prefix /home/me/.nvm/versions/node/v24.0.0 @openai/codex",
            ),
            (
                "/home/me/.bun/install/global/node_modules/@openai/codex/bin/codex.js",
                "bun remove -g @openai/codex",
            ),
            (
                "/home/me/.local/share/pnpm/global/5/.pnpm/x/node_modules/@openai/codex/bin/codex.js",
                "pnpm remove -g @openai/codex",
            ),
            (
                "/Users/me/AppData/Local/Microsoft/WinGet/Packages/OpenAI.Codex_Microsoft.Winget.Source_8wekyb3d8bbwe/codex.exe",
                "winget uninstall --id OpenAI.Codex --exact --disable-interactivity",
            ),
        ] {
            assert_eq!(way(path), (false, Some(removal.to_owned())), "{path}");
        }
        // Built by the person, or in a project: gwt never removes it.
        for path in [
            "/home/me/src/codex/target/release/codex",
            "/home/me/project/node_modules/@openai/codex/bin/codex.js",
        ] {
            assert_eq!(way(path), (false, None), "{path}");
        }
        assert!(is_windows_drive(Path::new("/mnt/c/Users/me")) == cfg!(target_os = "linux"));
        assert!(!is_windows_drive(Path::new("/mnt/data/bin")));
    }

    #[test]
    fn a_folder_of_the_administrator_is_not_written_to() {
        let copy = |folder: &Path| ToolCopy {
            path: folder.join("codex"),
            official: false,
            way: Way::Managed {
                by: "npm",
                program: "npm".into(),
                remove: Vec::new(),
                touches: vec![folder.to_path_buf()],
            },
        };
        let mine = tempfile::tempdir().unwrap();
        assert!(!copy(mine.path()).needs_administrator());
        // Nobody makes files here, whoever runs the test.
        let theirs = if cfg!(target_os = "linux") {
            "/proc"
        } else {
            "/System/Library"
        };
        assert!(copy(Path::new(theirs)).needs_administrator());
    }

    #[test]
    fn only_the_makers_own_servers_may_answer() {
        for (asked, reached, same) in [
            (
                "https://claude.ai/install.sh",
                "https://downloads.claude.ai/x.sh",
                true,
            ),
            (
                "https://chatgpt.com/codex/install.sh",
                "https://releases.openai.com/x.sh",
                true,
            ),
            (
                "https://chatgpt.com/codex/install.sh",
                "https://releases.openai.com.example/x.sh",
                false,
            ),
            (
                "https://claude.ai/install.sh",
                "https://releases.openai.com/x.sh",
                false,
            ),
            (
                "https://claude.ai/install.sh",
                "https://notclaude.ai/x.sh",
                false,
            ),
            (
                "https://claude.ai/install.sh",
                "https://claude.ai@example.com/x.sh",
                false,
            ),
            (
                "https://claude.ai/install.sh",
                "http://claude.ai/install.sh",
                false,
            ),
        ] {
            assert_eq!(same_maker(asked, reached), same, "{asked} {reached}");
        }
    }

    #[test]
    fn every_script_is_fetched_from_the_address_that_is_shown() {
        for tool in gwt_agent::builtin_agent_descriptors() {
            for windows in [false, true] {
                let Some(command) = tool.official_install_command_on(windows) else {
                    continue;
                };
                if command.starts_with("npm ") {
                    continue;
                }
                let address = script_address(&command).unwrap();
                assert!(address.ends_with(if windows { ".ps1" } else { ".sh" }));
                assert!(same_maker(address, address));
                let runs = from_file(&command, address, Path::new("/tmp/it's here"));
                assert!(!runs.contains("https://"), "{runs}");
                assert!(!runs.contains("curl") && !runs.contains("irm "), "{runs}");
            }
        }
    }
}

#[cfg(test)]
mod real {
    use super::*;

    /// Installs real tools into the home of whoever runs it, so only the
    /// `Official installers` workflow does.
    #[test]
    #[ignore = "installs the real tools on this machine"]
    fn every_official_installer_works_on_this_machine() {
        assert!(
            std::env::var_os("GITHUB_ACTIONS").is_some(),
            "only for a machine that is thrown away"
        );
        let folder = tempfile::tempdir().unwrap();
        let config = folder.path().join("config.toml");
        gwt_config::Settings::default().save(&config).unwrap();
        let home = home_directory(&host_environment(&config).unwrap().0).unwrap();
        let mine: Vec<_> = [
            ".claude/.credentials.json",
            ".codex/auth.json",
            ".grok/auth.json",
        ]
        .iter()
        .map(|name| home.join(name))
        .collect();
        for file in &mine {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "{}").unwrap();
        }
        let path = std::env::var_os("PATH").unwrap();
        let mut failed = Vec::new();
        // The ones on npm are there from npm first, as gwt used to put them.
        let tools = [
            ("claude", true),
            ("codex", true),
            ("grok", true),
            ("agy", false),
            ("muse", false),
        ];
        for (tool, npm) in tools {
            let started = std::time::Instant::now();
            let outcome = try_out(tool, npm, &config, folder.path());
            println!("== {tool} ({:?}): {outcome:?}", started.elapsed());
            if outcome.is_err() {
                failed.push(tool);
            }
        }
        // What gwt does when it starts, here with the `PATH` from before.
        let _guard = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // test-hygiene: allow-process-env #9676 runs alone, on a machine that is thrown away; the PATH that gwt and what it starts see is the subject
        std::env::set_var("PATH", path);
        gwt_agent::environment::apply_host_path_hydration_to_std_env();
        for (tool, _) in tools {
            let found = which::which(tool);
            println!("== {tool} after a new start: {found:?}");
            if found.is_err() {
                failed.push(tool);
            }
        }
        for file in &mine {
            assert_eq!(std::fs::read_to_string(file).unwrap(), "{}", "{file:?}");
        }
        assert!(failed.is_empty(), "{failed:?}");
    }

    fn try_out(tool: &str, npm: bool, config: &Path, cwd: &Path) -> Result<(), String> {
        let descriptor = gwt_agent::builtin_agent_descriptor_for_command(tool).unwrap();
        let run = |action| crate::agent_maintenance::run_maintenance(tool, action, config, cwd);
        let mut result;
        if npm {
            let environment = host_environment(config)?;
            let args = ["install", "-g", package(descriptor).unwrap()].map(str::to_owned);
            let output = execute("npm", &args, &environment, cwd, INSTALL_TIMEOUT)?;
            if !output.success() {
                return Err(process_failure(&output));
            }
            println!("   {:?}", copies_to_settle(tool, config, cwd)?);
            result = use_official_copy(tool, config, cwd);
        } else {
            result = run(MaintenanceAction::Install);
        }
        println!("   {}: {}", result.success, result.message);
        let copies = tool_copies(descriptor, &host_environment(config)?.0);
        println!("   {copies:?}");
        // A program sees the `PATH` it was started with, so gwt asks for a new
        // start where the installer added a folder to it.
        if let (false, Some(official)) = (
            result.success,
            copies
                .iter()
                .find(|copy| copy.official)
                .and_then(|copy| copy.path.parent()),
        ) {
            let path = std::env::var_os("PATH").unwrap();
            let folders =
                std::iter::once(official.to_path_buf()).chain(std::env::split_paths(&path));
            {
                let _guard = gwt_core::test_support::env_lock()
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                // test-hygiene: allow-process-env #9676 runs alone, on a machine that is thrown away; the PATH that gwt and what it starts see is the subject
                std::env::set_var("PATH", std::env::join_paths(folders).unwrap());
            }
            result = match npm {
                true => use_official_copy(tool, config, cwd),
                false => run(MaintenanceAction::Install),
            };
            println!("   again: {}: {}", result.success, result.message);
        }
        if !result.success {
            return Err(result.message);
        }
        let copies = tool_copies(descriptor, &host_environment(config)?.0);
        if copies.len() != 1 || !copies[0].official {
            return Err(format!("{copies:?}"));
        }
        // Up to date already, or moved on by the official way.
        if crate::agent_maintenance::supports_updates(descriptor) {
            let updated = run(MaintenanceAction::Update);
            println!("   update: {}: {}", updated.success, updated.message);
        }
        Ok(())
    }
}
