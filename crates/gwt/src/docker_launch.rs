use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use crate::launch_runtime::{
    ensure_docker_launch_runtime_ready_for_runtime, install_launch_gwt_bin_env, same_worktree_path,
};
use crate::launch_stage::LaunchStage;
use crate::DockerWizardContext;

pub(crate) const DOCKER_GWTD_BIN_PATH: &str = "/usr/local/bin/gwtd";
const DOCKER_HOST_GWT_BIN_NAME: &str = "gwt-linux";
const DOCKER_HOST_GWTD_BIN_NAME: &str = "gwtd-linux";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DockerBundleMounts {
    host_gwt: PathBuf,
    host_gwtd: PathBuf,
}

const DOCKER_GWT_OVERRIDE_HEADER: &str =
    "# Auto-generated docker-compose override for gwt bundle mounting";
const DOCKER_GWT_OVERRIDE_FILE_NAME: &str = "docker-compose.gwt.override.yml";

pub fn detect_wizard_docker_context_and_status(
    project_root: &Path,
) -> (
    Option<DockerWizardContext>,
    gwt_docker::ComposeServiceStatus,
) {
    let files = gwt_docker::detect_docker_files(project_root);
    let Ok(compose_files) = docker_compose_files_for_launch(project_root, &files) else {
        return (None, gwt_docker::ComposeServiceStatus::NotFound);
    };
    if compose_files.is_empty() {
        return (None, gwt_docker::ComposeServiceStatus::NotFound);
    }

    let Ok(services) = load_compose_services(&compose_files) else {
        return (None, gwt_docker::ComposeServiceStatus::NotFound);
    };
    if services.is_empty() {
        return (None, gwt_docker::ComposeServiceStatus::NotFound);
    }

    let suggested_service = docker_devcontainer_defaults(project_root, &files)
        .and_then(|defaults| defaults.service)
        .or_else(|| services.first().map(|service| service.name.clone()));
    (
        Some(DockerWizardContext {
            services: services.into_iter().map(|service| service.name).collect(),
            suggested_service,
        }),
        gwt_docker::ComposeServiceStatus::Unknown,
    )
}

#[derive(Debug, Clone)]
pub struct DockerLaunchPlan {
    pub compose_files: Vec<PathBuf>,
    pub compose_file: PathBuf,
    pub(crate) user_override_file: PathBuf,
    pub(crate) managed_override_file: PathBuf,
    pub service: String,
    pub(crate) service_platform: Option<String>,
    pub container_cwd: String,
}

/// One Compose service of a working folder, for a change that starts no agent.
pub(crate) struct ComposeTarget {
    compose_files: Vec<PathBuf>,
    service: String,
}

impl ComposeTarget {
    /// Refuses a service that the folder's Compose files do not name.
    pub(crate) fn resolve(worktree: &Path, service: &str) -> Result<Self, String> {
        let files = gwt_docker::detect_docker_files(worktree);
        let mut compose_files = docker_compose_files_for_launch(worktree, &files)?;
        if !load_compose_services(&compose_files)?
            .iter()
            .any(|known| known.name == service)
        {
            return Err("This folder's Compose file has no such service.".to_string());
        }
        add_override_files(&mut compose_files, &override_files(worktree));
        Ok(Self {
            compose_files,
            service: service.to_string(),
        })
    }

    pub(crate) fn run(&self, action: crate::containers::ContainerAction) -> Result<(), String> {
        use crate::containers::ContainerAction;
        let (files, service) = (&self.compose_files, self.service.as_str());
        match action {
            ContainerAction::Start => gwt_docker::compose_up_with_files(files, service),
            ContainerAction::Stop => gwt_docker::compose_stop_with_files(files, service),
            ContainerAction::Restart => gwt_docker::compose_restart_with_files(files, service),
            ContainerAction::Recreate => {
                gwt_docker::compose_up_force_recreate_with_files(files, service)
            }
        }
        .map_err(|error| error.to_string())
    }
}

/// The person's own override file and the one gwt writes, in that order.
fn override_files(worktree: &Path) -> [PathBuf; 2] {
    [
        worktree.join("docker-compose.override.yml"),
        worktree.join(DOCKER_GWT_OVERRIDE_FILE_NAME),
    ]
}

fn add_override_files(compose_files: &mut Vec<PathBuf>, overrides: &[PathBuf; 2]) {
    for file in overrides {
        if file.exists() && !compose_files.contains(file) {
            compose_files.push(file.clone());
        }
    }
}

/// Immutable Docker identity resolved for one launch. Every operation that
/// belongs to the launch contract (trust preflight and final process wrapping)
/// consumes this value instead of re-reading Compose configuration or ambient
/// runtime selection.
#[derive(Debug, Clone)]
pub struct DockerLaunchBinding {
    runtime: gwt_docker::detect::ResolvedContainerRuntime,
    compose_files: Vec<PathBuf>,
    service: String,
    container_cwd: String,
}

impl DockerLaunchBinding {
    fn capture(
        runtime: gwt_docker::detect::ResolvedContainerRuntime,
        launch: DockerLaunchPlan,
    ) -> Self {
        Self {
            runtime,
            compose_files: launch.compose_files_for_runtime(),
            service: launch.service,
            container_cwd: launch.container_cwd,
        }
    }

    #[cfg(any(test, feature = "test-gh-guard"))]
    pub fn capture_for_test(
        runtime: gwt_docker::detect::ResolvedContainerRuntime,
        launch: DockerLaunchPlan,
    ) -> Self {
        Self::capture(runtime, launch)
    }

    pub fn runtime(&self) -> &gwt_docker::detect::ResolvedContainerRuntime {
        &self.runtime
    }

    pub(crate) fn compose_files(&self) -> &[PathBuf] {
        &self.compose_files
    }

    pub(crate) fn service(&self) -> &str {
        &self.service
    }

    pub fn container_cwd(&self) -> &str {
        &self.container_cwd
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DockerExecProgram {
    executable: String,
    args: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageRunnerProgram {
    pub(crate) executable: String,
    pub(crate) args: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct DevContainerLaunchDefaults {
    pub service: Option<String>,
    pub workspace_folder: Option<String>,
    pub compose_files: Vec<PathBuf>,
}

impl DockerLaunchPlan {
    pub(crate) fn compose_files_for_runtime(&self) -> Vec<PathBuf> {
        let mut compose_files = self.compose_files.clone();
        add_override_files(
            &mut compose_files,
            &[
                self.user_override_file.clone(),
                self.managed_override_file.clone(),
            ],
        );
        compose_files
    }
}

pub fn prepare_docker_runtime_for_launch(
    repo_path: &Path,
    config: &mut gwt_agent::LaunchConfig,
    on_stage: &mut dyn FnMut(LaunchStage),
) -> Result<Option<DockerLaunchBinding>, String> {
    if config.runtime_target != gwt_agent::LaunchRuntimeTarget::Docker {
        return Ok(None);
    }
    on_stage(LaunchStage::DockerCheck);

    let worktree = gwt_core::paths::normalize_windows_child_process_path(
        &config
            .working_dir
            .clone()
            .unwrap_or_else(|| repo_path.to_path_buf()),
    );
    let launch = resolve_docker_launch_plan(&worktree, config.docker_service.as_deref())?;
    let runtime =
        gwt_docker::detect::ResolvedContainerRuntime::resolve(&docker_binary_for_launch())?;
    ensure_docker_launch_runtime_ready_for_runtime(&runtime)?;
    let managed_override_changed =
        ensure_docker_gwt_binary_setup_for_runtime(&launch, runtime.kind())?;
    let lifecycle_intent = if managed_override_changed {
        gwt_agent::DockerLifecycleIntent::Recreate
    } else {
        config.docker_lifecycle_intent
    };
    ensure_docker_launch_service_ready(&launch, lifecycle_intent, on_stage)?;
    maybe_inject_docker_sandbox_env(&launch, config)?;
    install_launch_gwt_bin_env(&mut config.env_vars, gwt_agent::LaunchRuntimeTarget::Docker)?;
    config
        .env_vars
        .insert("GWT_PROJECT_ROOT".to_string(), launch.container_cwd.clone());
    config.docker_service = Some(launch.service.clone());
    Ok(Some(DockerLaunchBinding::capture(runtime, launch)))
}

pub fn resolve_docker_agent_program_with_binding(
    config: &mut gwt_agent::LaunchConfig,
    binding: Option<&DockerLaunchBinding>,
) -> Result<(), String> {
    if config.runtime_target != gwt_agent::LaunchRuntimeTarget::Docker {
        return Ok(());
    }
    let binding = binding
        .ok_or_else(|| "Docker agent program resolution requires a resolved binding".to_string())?;
    let runtime_program = resolve_docker_exec_program(binding, config)?;
    config.command = runtime_program.executable;
    config.args = runtime_program.args;
    Ok(())
}

#[cfg(any(test, feature = "test-gh-guard"))]
pub fn resolved_test_docker_runtime(
    directory: &Path,
) -> gwt_docker::detect::ResolvedContainerRuntime {
    #[cfg(windows)]
    let wrapper = directory.join("docker.cmd");
    #[cfg(not(windows))]
    let wrapper = directory.join("docker");
    #[cfg(windows)]
    std::fs::write(&wrapper, "@echo Docker version 28.3.0, build test\r\n")
        .expect("write fake Docker CLI");
    #[cfg(not(windows))]
    std::fs::write(
        &wrapper,
        "#!/bin/sh\nprintf 'Docker version 28.3.0, build test\\n'\n",
    )
    .expect("write fake Docker CLI");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(&wrapper)
            .expect("fake Docker CLI metadata")
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&wrapper, permissions).expect("chmod fake Docker CLI");
    }
    // test-hygiene: allow-production-probe-deadline Retained gwt launch integration fixture; consumer migration is outside the agent/docker audit scope.
    gwt_docker::detect::ResolvedContainerRuntime::resolve(
        wrapper.to_str().expect("UTF-8 fake Docker CLI path"),
    )
    .expect("resolve fake Docker runtime")
}

pub fn finalize_docker_agent_launch_config_with_binding(
    config: &mut gwt_agent::LaunchConfig,
    binding: Option<&DockerLaunchBinding>,
) -> Result<Option<String>, String> {
    if config.runtime_target != gwt_agent::LaunchRuntimeTarget::Docker {
        return Ok(None);
    }
    let binding = binding
        .ok_or_else(|| "Docker launch finalization requires a resolved binding".to_string())?;
    let runtime_program = PackageRunnerProgram {
        executable: config.command.clone(),
        args: config.args.clone(),
    };

    let mut args = vec!["compose".to_string()];
    for compose_file in binding.compose_files() {
        args.push("-f".to_string());
        args.push(compose_file.display().to_string());
    }
    let runtime_worktree_path = binding.container_cwd().to_string();
    args.extend([
        "exec".to_string(),
        "-w".to_string(),
        runtime_worktree_path.clone(),
    ]);
    args.extend(docker_compose_exec_env_args(&config.env_vars));
    args.push(binding.service().to_string());
    args.push(runtime_program.executable);
    args.extend(runtime_program.args);

    config.command = binding.runtime().binary().to_string();
    config.args = args;
    Ok(Some(runtime_worktree_path))
}

fn docker_codex_home_env_args(env_vars: &HashMap<String, String>) -> Result<Vec<String>, String> {
    let codex_home = env_vars.get("CODEX_HOME").filter(|value| !value.is_empty());
    if codex_home.is_none() {
        if let Some(home) = env_vars.get("HOME").filter(|value| !value.is_empty()) {
            if !Path::new(home).is_absolute() {
                return Err(format!(
                    "container HOME must be absolute when CODEX_HOME is unset, got {home:?}"
                ));
            }
        }
    }

    let mut args = Vec::new();
    for key in ["CODEX_HOME", "HOME"] {
        if let Some(value) = env_vars.get(key) {
            args.push("-e".to_string());
            args.push(format!("{key}={value}"));
        }
    }
    Ok(args)
}

fn docker_codex_trust_registration_args(
    binding: &DockerLaunchBinding,
    env_vars: &HashMap<String, String>,
    hook_bin: Option<&str>,
    hook_name: &str,
    extra_args: impl IntoIterator<Item = String>,
) -> Result<Vec<String>, String> {
    let mut args = vec!["compose".to_string()];
    for compose_file in binding.compose_files() {
        args.push("-f".to_string());
        args.push(compose_file.display().to_string());
    }
    args.extend([
        "exec".to_string(),
        "-T".to_string(),
        "-w".to_string(),
        binding.container_cwd().to_string(),
    ]);
    args.extend(docker_codex_home_env_args(env_vars)?);
    if let Some(hook_bin) = hook_bin {
        args.push("-e".to_string());
        args.push(format!("GWT_HOOK_BIN={hook_bin}"));
    }
    args.extend([
        binding.service().to_string(),
        DOCKER_GWTD_BIN_PATH.to_string(),
        "__internal".to_string(),
        "daemon-hook".to_string(),
        hook_name.to_string(),
        "--project-root".to_string(),
        binding.container_cwd().to_string(),
    ]);
    args.extend(extra_args);
    Ok(args)
}

fn docker_codex_project_trust_registration_args(
    binding: &DockerLaunchBinding,
    env_vars: &HashMap<String, String>,
) -> Result<Vec<String>, String> {
    docker_codex_trust_registration_args(
        binding,
        env_vars,
        None,
        "register-codex-managed-project-trust",
        ["--runtime-target".to_string(), "docker".to_string()],
    )
}

fn docker_codex_hook_trust_registration_args(
    binding: &DockerLaunchBinding,
    env_vars: &HashMap<String, String>,
    hook_bin: &str,
    discovery_mode: gwt_skills::CodexHookDiscoveryMode,
) -> Result<Vec<String>, String> {
    docker_codex_trust_registration_args(
        binding,
        env_vars,
        Some(hook_bin),
        "register-codex-managed-hook-trust",
        [
            "--codex-hook-discovery".to_string(),
            discovery_mode.as_cli_value().to_string(),
        ],
    )
}

fn execute_docker_trust_registration(
    binding: &DockerLaunchBinding,
    args: &[String],
) -> Result<(), String> {
    let output = gwt_docker::compose_exec_capture_with_resolved_runtime_args(
        binding.runtime(),
        binding.compose_files(),
        args,
    )
    .map_err(|error| error.to_string())?;
    if output.status.success() {
        return Ok(());
    }

    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let detail = if !stderr.is_empty() {
        stderr
    } else if !stdout.is_empty() {
        stdout
    } else {
        format!("exit status {}", output.status)
    };
    Err(format!(
        "container-local Codex trust registration failed for service '{}': {detail}",
        binding.service()
    ))
}

pub fn register_codex_managed_project_trust_in_docker(
    binding: &DockerLaunchBinding,
    env_vars: &HashMap<String, String>,
) -> Result<(), String> {
    let args = docker_codex_project_trust_registration_args(binding, env_vars)?;
    execute_docker_trust_registration(binding, &args)
}

pub fn register_codex_managed_hook_trust_in_docker(
    binding: &DockerLaunchBinding,
    env_vars: &HashMap<String, String>,
    hook_bin: &str,
    discovery_mode: gwt_skills::CodexHookDiscoveryMode,
) -> Result<(), String> {
    let args =
        docker_codex_hook_trust_registration_args(binding, env_vars, hook_bin, discovery_mode)?;
    execute_docker_trust_registration(binding, &args)
}

pub(crate) fn resolve_user_home_dir() -> Result<PathBuf, String> {
    let home = if cfg!(windows) {
        gwt_core::env::var("USERPROFILE")
    } else {
        gwt_core::env::var("HOME")
    }
    .map(PathBuf::from)
    .map_err(|_| "Could not determine home directory".to_string())?;
    Ok(home)
}

pub fn docker_bundle_mounts_for_home(home: &Path) -> DockerBundleMounts {
    let gwt_bin_dir = home.join(".gwt").join("bin");
    DockerBundleMounts {
        host_gwt: gwt_bin_dir.join(DOCKER_HOST_GWT_BIN_NAME),
        host_gwtd: gwt_bin_dir.join(DOCKER_HOST_GWTD_BIN_NAME),
    }
}

fn docker_compose_mount_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

#[cfg(any(test, feature = "test-gh-guard"))]
pub fn docker_bundle_override_content(
    service: &str,
    bundle: &DockerBundleMounts,
    container_runtime_binary: &str,
) -> Result<String, String> {
    let runtime = gwt_docker::container_runtime_kind(container_runtime_binary)?;
    Ok(docker_bundle_override_content_for_runtime(
        service, bundle, runtime,
    ))
}

pub fn docker_bundle_override_content_for_runtime(
    service: &str,
    bundle: &DockerBundleMounts,
    runtime: gwt_docker::ContainerRuntimeKind,
) -> String {
    let host_gwtd = docker_compose_mount_path(&bundle.host_gwtd);
    let extra_hosts = runtime
        .compose_extra_host()
        .map(|mapping| format!("    extra_hosts:\n      - \"{mapping}\"\n"))
        .unwrap_or_default();
    format!(
        concat!(
            "{header}\n",
            "services:\n",
            "  {service}:\n",
            "    volumes:\n",
            "      - \"{host_gwtd}:{path}:ro\"\n",
            "{extra_hosts}"
        ),
        header = DOCKER_GWT_OVERRIDE_HEADER,
        service = service,
        host_gwtd = host_gwtd,
        path = DOCKER_GWTD_BIN_PATH,
        extra_hosts = extra_hosts,
    )
}

#[cfg(test)]
fn ensure_docker_bundle_override_file(
    override_path: &Path,
    service: &str,
    bundle: &DockerBundleMounts,
    container_runtime_binary: &str,
) -> Result<bool, String> {
    let runtime = gwt_docker::container_runtime_kind(container_runtime_binary)?;
    ensure_docker_bundle_override_file_for_runtime(override_path, service, bundle, runtime)
}

fn ensure_docker_bundle_override_file_for_runtime(
    override_path: &Path,
    service: &str,
    bundle: &DockerBundleMounts,
    runtime: gwt_docker::ContainerRuntimeKind,
) -> Result<bool, String> {
    use std::fs;

    let override_content = docker_bundle_override_content_for_runtime(service, bundle, runtime);
    if let Ok(existing) = fs::read_to_string(override_path) {
        if existing == override_content {
            return Ok(false);
        }
        if !existing.starts_with(DOCKER_GWT_OVERRIDE_HEADER) {
            return Err(format!(
                "Refusing to overwrite non-gwt Compose override at {}; move the file or merge the gwt settings manually",
                override_path.display()
            ));
        }
    }
    if let Some(parent) = override_path.parent() {
        fs::create_dir_all(parent).map_err(|err| {
            format!(
                "Failed to create Docker override directory {}: {err}",
                parent.display()
            )
        })?;
    }
    fs::write(override_path, override_content).map_err(|err| {
        format!(
            "Failed to create managed Docker Compose override: {err}\n\
             Manually create {} with the gwt/gwtd bundle mount and Host bridge mapping",
            override_path.display()
        )
    })?;
    Ok(true)
}

pub fn ensure_docker_gwt_binary_setup_for_runtime(
    launch: &DockerLaunchPlan,
    runtime: gwt_docker::ContainerRuntimeKind,
) -> Result<bool, String> {
    let home = resolve_user_home_dir()?;
    let bundle = docker_bundle_mounts_for_home(&home);
    ensure_docker_linux_bundle(&bundle, |bundle| {
        let target_arch = gwt_agent::docker_bundle_target_arch(
            &launch.service,
            launch.service_platform.as_deref(),
        )?;
        let installed = gwt_core::update::UpdateManager::new().install_latest_docker_linux_bundle(
            &target_arch,
            &bundle.host_gwt,
            &bundle.host_gwtd,
        )?;
        tracing::info!(version = %installed.version, %target_arch, "installed the Linux gwt bundle for Docker");
        Ok(())
    })?;
    ensure_docker_bundle_override_file_for_runtime(
        &launch.managed_override_file,
        &launch.service,
        &bundle,
        runtime,
    )
}

/// Make sure the binaries that the container mounts exist. Without them the
/// agent would start in a container where no hook and no gwtd command works.
fn ensure_docker_linux_bundle(
    bundle: &DockerBundleMounts,
    install: impl FnOnce(&DockerBundleMounts) -> Result<(), String>,
) -> Result<(), String> {
    let binaries = [&bundle.host_gwt, &bundle.host_gwtd];
    let ready = || {
        binaries.iter().all(|path| {
            path.metadata()
                .is_ok_and(|metadata| metadata.is_file() && metadata.len() > 0)
        })
    };
    if ready() {
        return Ok(());
    }
    for path in binaries {
        // Docker creates an empty directory for a mount whose source is
        // missing. It would stand in the way of the binary. A directory with
        // content is not removed.
        if path.is_dir() {
            let _ = std::fs::remove_dir(path);
        }
    }
    let manual = format!(
        "Download the Linux release bundle and place its binaries at {} and {}",
        bundle.host_gwt.display(),
        bundle.host_gwtd.display()
    );
    install(bundle).map_err(|error| {
        format!("Failed to install the Linux gwt bundle for Docker: {error}\n{manual}")
    })?;
    if ready() {
        Ok(())
    } else {
        Err(format!(
            "The Linux gwt bundle for Docker is still missing after its installation\n{manual}"
        ))
    }
}

fn maybe_inject_docker_sandbox_env(
    launch: &DockerLaunchPlan,
    config: &mut gwt_agent::LaunchConfig,
) -> Result<(), String> {
    if cfg!(windows)
        || !matches!(config.agent_id, gwt_agent::AgentId::ClaudeCode)
        || !config.skip_permissions
    {
        return Ok(());
    }

    let is_root = gwt_docker::compose_service_user_is_root_with_files(
        &launch.compose_files_for_runtime(),
        &launch.service,
    )
    .map_err(|err| {
        format!(
            "Failed to determine Docker user for service '{}': {err}",
            launch.service
        )
    })?;
    if is_root {
        config
            .env_vars
            .insert("IS_SANDBOX".to_string(), "1".to_string());
    }
    Ok(())
}

pub fn docker_compose_exec_env_args(env_vars: &HashMap<String, String>) -> Vec<String> {
    let mut keys = env_vars.keys().collect::<Vec<_>>();
    keys.sort();

    let mut args = Vec::new();
    for key in keys {
        let key = key.trim();
        if key.is_empty() || !is_valid_docker_env_key(key) {
            continue;
        }
        // Never override the container's PATH: the image PATH carries the
        // in-container toolchain locations (e.g. /root/.bun/bin for bunx).
        // Injecting the host-assembled PATH made the post-probe agent exec
        // fail with `exec: "bunx": executable file not found in $PATH`
        // while the env-free probe succeeded (Issue #3029).
        if key.eq_ignore_ascii_case("PATH") {
            continue;
        }
        args.push("-e".to_string());
        if private_docker_exec_env_key(key) {
            args.push(key.to_string());
        } else {
            let value = env_vars.get(key).map(String::as_str).unwrap_or_default();
            args.push(format!("{key}={value}"));
        }
    }
    args
}

fn private_docker_exec_env_key(key: &str) -> bool {
    matches!(
        key,
        gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV
            | gwt_agent::GWT_SESSION_ID_ENV
            | gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV
    )
}

pub fn is_valid_docker_env_key(key: &str) -> bool {
    let mut chars = key.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first == '_' || first.is_ascii_alphabetic())
        && chars.all(|c| c == '_' || c.is_ascii_alphanumeric())
}

fn resolve_docker_exec_program(
    binding: &DockerLaunchBinding,
    config: &gwt_agent::LaunchConfig,
) -> Result<DockerExecProgram, String> {
    ensure_docker_launch_command_ready(binding, &config.command)?;
    Ok(DockerExecProgram {
        executable: config.command.clone(),
        args: config.args.clone(),
    })
}

fn execute_docker_binding_command(
    binding: &DockerLaunchBinding,
    working_dir: Option<&str>,
    command_args: &[String],
) -> Result<std::process::Output, String> {
    let mut args = vec!["compose".to_string()];
    for compose_file in binding.compose_files() {
        args.push("-f".to_string());
        args.push(compose_file.display().to_string());
    }
    args.extend(["exec".to_string(), "-T".to_string()]);
    if let Some(working_dir) = working_dir {
        args.push("-w".to_string());
        args.push(working_dir.to_string());
    }
    args.push(binding.service().to_string());
    args.extend(command_args.iter().cloned());
    gwt_docker::compose_exec_capture_with_resolved_runtime_args(
        binding.runtime(),
        binding.compose_files(),
        &args,
    )
    .map_err(|error| error.to_string())
}

pub fn resolve_docker_shell_command(launch: &DockerLaunchPlan) -> Result<String, String> {
    for candidate in ["bash", "sh"] {
        let available = gwt_docker::compose_service_has_command_with_files(
            &launch.compose_files_for_runtime(),
            &launch.service,
            candidate,
        )
        .map_err(|err| err.to_string())?;
        if available {
            return Ok(candidate.to_string());
        }
    }

    Err(format!(
        "Selected Docker runtime has no interactive shell in service '{}'",
        launch.service
    ))
}

fn ensure_docker_launch_command_ready(
    binding: &DockerLaunchBinding,
    command: &str,
) -> Result<(), String> {
    let output = execute_docker_binding_command(
        binding,
        None,
        &[
            "sh".to_string(),
            "-lc".to_string(),
            "command -v \"$1\" >/dev/null 2>&1".to_string(),
            "sh".to_string(),
            command.to_string(),
        ],
    )?;
    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        if !stderr.is_empty() {
            return Err(stderr);
        }
        Err(format!(
            "Command '{command}' is not available in Docker service '{}'",
            binding.service()
        ))
    }
}

/// Make the service ready for a shell window.
///
/// A new gwt override reaches a running container only by recreating it, and
/// opening a shell must not stop the work inside. The override is then left
/// unwritten: its absence is what makes the next agent launch recreate the
/// container.
pub(crate) fn ensure_docker_shell_service_ready(
    launch: &DockerLaunchPlan,
    runtime: gwt_docker::ContainerRuntimeKind,
    intent: gwt_agent::DockerLifecycleIntent,
    on_stage: &mut dyn FnMut(LaunchStage),
) -> Result<(), String> {
    let status = gwt_docker::compose_service_status_with_files(
        &launch.compose_files_for_runtime(),
        &launch.service,
    )
    .map_err(|err| err.to_string())?;
    if matches!(
        normalize_docker_launch_action(intent, status),
        DockerLaunchServiceAction::Start | DockerLaunchServiceAction::Recreate
    ) {
        ensure_docker_gwt_binary_setup_for_runtime(launch, runtime)?;
    }
    ensure_docker_launch_service_ready(launch, intent, on_stage)
}

pub fn ensure_docker_launch_service_ready(
    launch: &DockerLaunchPlan,
    intent: gwt_agent::DockerLifecycleIntent,
    on_stage: &mut dyn FnMut(LaunchStage),
) -> Result<(), String> {
    let compose_files = launch.compose_files_for_runtime();
    let status = gwt_docker::compose_service_status_with_files(&compose_files, &launch.service)
        .map_err(|err| err.to_string())?;
    // An image may take minutes and says nothing about the service yet.
    let on_line = |_: gwt_docker::CommandOutputStream, line: &str| {
        if let Some(stage) = LaunchStage::from_compose_line(line) {
            on_stage(stage);
        }
    };
    match normalize_docker_launch_action(intent, status) {
        DockerLaunchServiceAction::Connect => Ok(()),
        DockerLaunchServiceAction::Start => {
            gwt_docker::compose_up_with_files_output(&compose_files, &launch.service, on_line)
                .map_err(|err| err.to_string())
        }
        DockerLaunchServiceAction::Restart => {
            on_stage(LaunchStage::DockerService);
            gwt_docker::compose_restart_with_files(&compose_files, &launch.service)
                .map_err(|err| err.to_string())
        }
        DockerLaunchServiceAction::Recreate => {
            gwt_docker::compose_up_force_recreate_with_files_output(
                &compose_files,
                &launch.service,
                on_line,
            )
            .map_err(|err| err.to_string())
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DockerLaunchServiceAction {
    Connect,
    Start,
    Restart,
    Recreate,
}

pub fn normalize_docker_launch_action(
    intent: gwt_agent::DockerLifecycleIntent,
    status: gwt_docker::ComposeServiceStatus,
) -> DockerLaunchServiceAction {
    use gwt_agent::DockerLifecycleIntent;
    use gwt_docker::ComposeServiceStatus;

    match intent {
        DockerLifecycleIntent::Recreate => DockerLaunchServiceAction::Recreate,
        DockerLifecycleIntent::Restart if status == ComposeServiceStatus::Running => {
            DockerLaunchServiceAction::Restart
        }
        DockerLifecycleIntent::Connect
        | DockerLifecycleIntent::Start
        | DockerLifecycleIntent::Restart
        | DockerLifecycleIntent::CreateAndStart => match status {
            ComposeServiceStatus::Running => DockerLaunchServiceAction::Connect,
            ComposeServiceStatus::Unknown
            | ComposeServiceStatus::Stopped
            | ComposeServiceStatus::Exited
            | ComposeServiceStatus::NotFound => DockerLaunchServiceAction::Start,
        },
    }
}

fn load_compose_services(
    compose_files: &[PathBuf],
) -> Result<Vec<gwt_docker::ComposeService>, String> {
    let mut merged = Vec::<gwt_docker::ComposeService>::new();
    for compose_file in compose_files {
        let mut services =
            gwt_docker::parse_compose_file(compose_file).map_err(|err| err.to_string())?;
        for service in &mut services {
            rebase_compose_service_mounts(compose_file, service);
        }
        for service in services {
            if let Some(existing) = merged
                .iter_mut()
                .find(|candidate| candidate.name == service.name)
            {
                merge_compose_service(existing, service);
            } else {
                merged.push(service);
            }
        }
    }
    Ok(merged)
}

fn merge_compose_service(
    existing: &mut gwt_docker::ComposeService,
    incoming: gwt_docker::ComposeService,
) {
    if incoming.image.is_some() {
        existing.image = incoming.image;
    }
    if incoming.platform.is_some() {
        existing.platform = incoming.platform;
    }
    if !incoming.ports.is_empty() {
        existing.ports = incoming.ports;
    }
    if !incoming.depends_on.is_empty() {
        existing.depends_on = incoming.depends_on;
    }
    if incoming.working_dir.is_some() {
        existing.working_dir = incoming.working_dir;
    }
    if !incoming.volumes.is_empty() {
        existing.volumes = incoming.volumes;
    }
}

fn rebase_compose_service_mounts(compose_file: &Path, service: &mut gwt_docker::ComposeService) {
    let Some(parent) = compose_file.parent() else {
        return;
    };
    for mount in &mut service.volumes {
        mount.source = rebase_compose_mount_source(parent, &mount.source);
    }
}

fn rebase_compose_mount_source(compose_parent: &Path, source: &str) -> String {
    let trimmed = source.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('$')
        || trimmed.starts_with("${")
        || Path::new(trimmed).is_absolute()
        || !looks_like_relative_bind_mount(trimmed)
    {
        return trimmed.to_string();
    }
    dunce::simplified(&compose_parent.join(trimmed))
        .display()
        .to_string()
}

fn looks_like_relative_bind_mount(source: &str) -> bool {
    source == "."
        || source == ".."
        || source.starts_with("./")
        || source.starts_with(".\\")
        || source.starts_with("../")
        || source.starts_with("..\\")
}

pub fn resolve_docker_launch_plan(
    worktree: &Path,
    selected_service: Option<&str>,
) -> Result<DockerLaunchPlan, String> {
    let files = gwt_docker::detect_docker_files(worktree);
    let compose_files = docker_compose_files_for_launch(worktree, &files)?;
    let compose_file = compose_files.first().cloned().ok_or_else(|| {
        "Docker launch requires a docker-compose.yml or devcontainer compose target".to_string()
    })?;
    let services = load_compose_services(&compose_files)?;
    if services.is_empty() {
        return Err("Docker launch requires at least one compose service".to_string());
    }

    let devcontainer_defaults = docker_devcontainer_defaults(worktree, &files);
    let service_name = selected_service
        .map(str::to_string)
        .or_else(|| {
            devcontainer_defaults
                .as_ref()
                .and_then(|defaults| defaults.service.clone())
        })
        .or_else(|| {
            if services.len() == 1 {
                services.first().map(|service| service.name.clone())
            } else {
                None
            }
        })
        .ok_or_else(|| {
            "Multiple Docker services detected; select a Docker service in Launch Agent Wizard"
                .to_string()
        })?;

    let service = services
        .iter()
        .find(|service| service.name == service_name)
        .ok_or_else(|| {
            format!("Selected Docker service was not found in compose file: {service_name}")
        })?;

    let container_cwd = devcontainer_defaults
        .as_ref()
        .and_then(|defaults| defaults.workspace_folder.clone())
        .or_else(|| service.working_dir.clone())
        .or_else(|| compose_workspace_mount_target(worktree, service))
        .ok_or_else(|| {
            format!(
                "Docker service {} is missing working_dir/workspaceFolder and no project-root volume mount was detected",
                service.name
            )
        })?;
    gwt_agent::validate_docker_runtime_worktree_path(Path::new(&container_cwd))?;

    let [user_override_file, managed_override_file] = override_files(worktree);
    Ok(DockerLaunchPlan {
        compose_files,
        compose_file,
        user_override_file,
        managed_override_file,
        service: service.name.clone(),
        service_platform: service.platform.clone(),
        container_cwd,
    })
}

pub fn docker_binary_for_launch() -> String {
    gwt_core::env::var("GWT_DOCKER_BIN").unwrap_or_else(|_| "docker".to_string())
}

pub fn docker_compose_files_for_launch(
    project_root: &Path,
    files: &gwt_docker::DockerFiles,
) -> Result<Vec<PathBuf>, String> {
    let compose_files = docker_devcontainer_defaults(project_root, files)
        .map(|defaults| defaults.compose_files)
        .filter(|files| !files.is_empty())
        .or_else(|| files.compose_file.clone().map(|file| vec![file]))
        .unwrap_or_default();
    Ok(compose_files)
}

#[cfg(any(test, feature = "test-gh-guard"))]
pub fn docker_compose_file_for_launch(
    project_root: &Path,
    files: &gwt_docker::DockerFiles,
) -> Result<Option<PathBuf>, String> {
    Ok(docker_compose_files_for_launch(project_root, files)?
        .into_iter()
        .next())
}

pub fn docker_devcontainer_defaults(
    project_root: &Path,
    files: &gwt_docker::DockerFiles,
) -> Option<DevContainerLaunchDefaults> {
    let devcontainer_dir = files.devcontainer_dir.as_ref()?;
    let path = devcontainer_dir.join("devcontainer.json");
    if !path.is_file() {
        return None;
    }

    let config = gwt_docker::DevContainerConfig::load(&path)
        .inspect_err(|error| {
            tracing::warn!(path = %path.display(), %error, "devcontainer.json is ignored");
        })
        .ok()?;
    let mut compose_files = config
        .docker_compose_file
        .as_ref()
        .map(|value| {
            value
                .to_vec()
                .into_iter()
                .map(|candidate| {
                    let joined = devcontainer_dir.join(candidate);
                    dunce::canonicalize(&joined).unwrap_or(joined)
                })
                .filter(|path| path.is_file())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if compose_files.is_empty() {
        if let Some(compose_file) = files.compose_file.clone() {
            compose_files.push(compose_file);
        } else {
            let fallback = project_root.join("docker-compose.yml");
            if fallback.is_file() {
                compose_files.push(fallback);
            }
        }
    }

    Some(DevContainerLaunchDefaults {
        service: config.service,
        workspace_folder: config.workspace_folder,
        compose_files,
    })
}

pub fn compose_workspace_mount_target(
    project_root: &Path,
    service: &gwt_docker::ComposeService,
) -> Option<String> {
    service
        .volumes
        .iter()
        .find(|mount| mount_source_matches_project_root(&mount.source, project_root))
        .map(|mount| mount.target.clone())
}

pub fn mount_source_matches_project_root(source: &str, project_root: &Path) -> bool {
    let normalized = source
        .trim()
        .trim_end_matches(['/', '\\'])
        .trim_end_matches("/.");

    if matches!(normalized, "." | "$PWD" | "${PWD}") {
        return true;
    }

    let source_path = Path::new(normalized);
    source_path.is_absolute() && same_worktree_path(source_path, project_root)
}

#[cfg(test)]
mod docker_exec_env_tests {
    use super::*;

    /// Without the Linux binaries no hook and no gwtd command works in the
    /// container, so a launch fetches them instead of only printing a note.
    #[test]
    fn a_missing_linux_bundle_is_installed_before_the_launch() {
        let temp = tempfile::tempdir().expect("tempdir");
        let bundle = super::docker_bundle_mounts_for_home(temp.path());
        // What Docker leaves behind for a mount whose source is missing.
        std::fs::create_dir_all(&bundle.host_gwtd).unwrap();
        let installs = std::cell::Cell::new(0);
        let install = |content: &'static str| {
            let installs = &installs;
            move |bundle: &super::DockerBundleMounts| {
                installs.set(installs.get() + 1);
                for path in [&bundle.host_gwt, &bundle.host_gwtd] {
                    std::fs::write(path, content).map_err(|error| error.to_string())?;
                }
                Ok(())
            }
        };

        assert!(
            super::ensure_docker_linux_bundle(&bundle, |_| Err("offline".into()))
                .unwrap_err()
                .contains("offline")
        );
        assert!(
            super::ensure_docker_linux_bundle(&bundle, install("")).is_err(),
            "an empty file is not a binary"
        );
        super::ensure_docker_linux_bundle(&bundle, install("elf")).unwrap();
        super::ensure_docker_linux_bundle(&bundle, install("elf")).unwrap();
        assert_eq!(
            installs.get(),
            2,
            "an installed bundle is not fetched again"
        );
    }

    #[test]
    fn managed_override_uses_runtime_specific_host_bridge_contract() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let bundle = docker_bundle_mounts_for_home(temp.path());
        let docker =
            docker_bundle_override_content("app", &bundle, "docker").expect("Docker override");
        let podman =
            docker_bundle_override_content("app", &bundle, "podman").expect("Podman override");

        assert!(docker.contains(gwt_docker::DOCKER_HOST_GATEWAY_EXTRA_HOST));
        assert!(!podman.contains("extra_hosts"));
        assert!(docker.contains(DOCKER_GWTD_BIN_PATH));
        assert!(podman.contains(DOCKER_GWTD_BIN_PATH));
    }

    #[cfg(unix)]
    #[test]
    fn managed_override_pins_stateful_wrapper_runtime_for_one_launch_contract() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let bundle = docker_bundle_mounts_for_home(temp.path());
        let wrapper = temp.path().join("stateful-container-wrapper");
        std::fs::write(
            &wrapper,
            r#"#!/bin/sh
counter="$0.count"
count=0
if [ -f "$counter" ]; then
  read count < "$counter"
fi
count=$((count + 1))
printf '%s\n' "$count" > "$counter"
if [ "$count" -eq 1 ]; then
  printf 'Docker version 28.3.0, build test\n'
else
  printf 'podman version 5.4.2\n'
fi
"#,
        )
        .expect("write stateful wrapper");
        let mut permissions = std::fs::metadata(&wrapper)
            .expect("wrapper metadata")
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&wrapper, permissions).expect("chmod stateful wrapper");

        // test-hygiene: allow-production-probe-deadline Integration test observes real CLI invocation counts and pinned binary reuse.
        let runtime = gwt_docker::detect::ResolvedContainerRuntime::resolve(
            wrapper.to_str().expect("UTF-8 wrapper path"),
        )
        .expect("resolve launch runtime once");
        let first = docker_bundle_override_content_for_runtime("app", &bundle, runtime.kind());
        let second = docker_bundle_override_content_for_runtime("app", &bundle, runtime.kind());

        assert!(first.contains(gwt_docker::DOCKER_HOST_GATEWAY_EXTRA_HOST));
        assert!(second.contains(gwt_docker::DOCKER_HOST_GATEWAY_EXTRA_HOST));
        assert_eq!(
            std::fs::read_to_string(wrapper.with_extension("count"))
                .expect("read wrapper probe count")
                .trim(),
            "1",
            "one launch contract must resolve a stateful wrapper exactly once"
        );
    }

    #[test]
    fn managed_override_reports_content_change_for_container_recreate() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let path = temp.path().join(DOCKER_GWT_OVERRIDE_FILE_NAME);
        let bundle = docker_bundle_mounts_for_home(temp.path());

        assert!(
            ensure_docker_bundle_override_file(&path, "app", &bundle, "docker")
                .expect("first managed override write")
        );
        assert!(
            !ensure_docker_bundle_override_file(&path, "app", &bundle, "docker")
                .expect("unchanged managed override")
        );
        assert!(
            ensure_docker_bundle_override_file(&path, "app", &bundle, "podman")
                .expect("runtime contract change")
        );
    }

    #[test]
    fn docker_compose_exec_env_args_does_not_override_container_path() {
        let mut env = HashMap::new();
        env.insert("PATH".to_string(), "/usr/local/bin".to_string());
        env.insert(
            "GWT_BIN_PATH".to_string(),
            "/usr/local/bin/gwtd".to_string(),
        );
        let args = docker_compose_exec_env_args(&env);
        assert!(
            !args.iter().any(|arg| arg == "PATH=/usr/local/bin"),
            "PATH must not be injected into the container: {args:?}"
        );
        assert!(
            args.iter()
                .any(|arg| arg == "GWT_BIN_PATH=/usr/local/bin/gwtd"),
            "non-PATH env vars must still be injected: {args:?}"
        );
    }

    #[test]
    fn docker_compose_exec_env_args_keeps_capability_values_out_of_argv() {
        let secret = "agent-capability-secret-sentinel";
        let env = HashMap::from([
            (
                gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV.to_string(),
                secret.to_string(),
            ),
            (
                gwt_agent::GWT_SESSION_ID_ENV.to_string(),
                "session-private".to_string(),
            ),
            ("VISIBLE_SETTING".to_string(), "visible".to_string()),
        ]);

        let args = docker_compose_exec_env_args(&env);
        assert!(!format!("{args:?}").contains(secret));
        assert!(!format!("{args:?}").contains("session-private"));
        assert!(args.contains(&gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV.to_string()));
        assert!(args.contains(&gwt_agent::GWT_SESSION_ID_ENV.to_string()));
        assert!(args.contains(&"VISIBLE_SETTING=visible".to_string()));
    }

    fn phase85_launch_plan(temp: &Path, container_cwd: &str) -> (DockerLaunchPlan, Vec<PathBuf>) {
        let project = temp.join("project");
        std::fs::create_dir_all(&project).expect("create project");
        let compose_files = vec![
            project.join("compose.base.yml"),
            project.join("compose.feature.yml"),
            project.join("docker-compose.override.yml"),
            project.join(DOCKER_GWT_OVERRIDE_FILE_NAME),
        ];
        for compose_file in &compose_files {
            std::fs::write(compose_file, "services: {}\n").expect("write compose input");
        }
        (
            DockerLaunchPlan {
                compose_files: compose_files[..2].to_vec(),
                compose_file: compose_files[0].clone(),
                user_override_file: compose_files[2].clone(),
                managed_override_file: compose_files[3].clone(),
                service: "agent-service".to_string(),
                service_platform: None,
                container_cwd: container_cwd.to_string(),
            },
            compose_files,
        )
    }

    fn phase85_resolved_binding(
        temp: &Path,
        container_cwd: &str,
    ) -> (DockerLaunchBinding, Vec<PathBuf>) {
        let (plan, compose_files) = phase85_launch_plan(temp, container_cwd);
        let runtime = resolved_test_docker_runtime(temp);
        (DockerLaunchBinding::capture(runtime, plan), compose_files)
    }

    #[cfg(unix)]
    fn write_phase85_runtime_wrapper(path: &Path, invocation_marker: &Path) {
        use std::os::unix::fs::PermissionsExt;

        std::fs::write(
            path,
            format!(
                "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then\n  printf 'Docker version 28.3.0, build phase85\\n'\n  exit 0\nfi\nprintf '%s\\n' \"$@\" >> '{}'\n",
                invocation_marker.display()
            ),
        )
        .expect("write runtime wrapper");
        let mut permissions = std::fs::metadata(path)
            .expect("runtime wrapper metadata")
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(path, permissions).expect("chmod runtime wrapper");
    }

    /// docker-devcontainer-ui AC-006: a stopped service is started first, and
    /// nothing runs in it before it runs. A start that fails leaves it at that.
    #[cfg(unix)]
    #[test]
    fn a_stopped_service_is_started_before_anything_runs_in_it() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let docker = temp.path().join("docker");
        std::fs::write(
            &docker,
            format!(
                "#!/bin/sh\n\
                 cd '{}'\n\
                 for word; do case \"$word\" in ps|up|exec) break;; esac; done\n\
                 echo \"$word\" >> calls\n\
                 case \"$word\" in\n\
                 ps) state=exited; [ -e running ] && state=running\n\
                 printf 'agent-service\\t%s\\n' \"$state\";;\n\
                 up) [ -e broken ] && {{ echo 'pull access denied' >&2; exit 1; }}; : > running;;\n\
                 exec) [ -e running ];;\n\
                 esac\n",
                temp.path().display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&docker, std::fs::Permissions::from_mode(0o755)).unwrap();
        let _docker = gwt_core::test_support::ScopedEnvOverride::set("GWT_DOCKER_BIN", &docker);
        let runtime = gwt_docker::detect::ResolvedContainerRuntime::from_probe_output_for_tests(
            docker.to_str().unwrap(),
            gwt_core::process_console::SpawnOutput {
                exit_code: Some(0),
                stdout: "Docker version 28.3.0, build test\n".into(),
                stderr: String::new(),
                stdout_lines: 1,
                stderr_lines: 0,
            },
        )
        .unwrap();
        let (plan, _) = phase85_launch_plan(temp.path(), "/workspace");
        let start = |plan: &DockerLaunchPlan| {
            ensure_docker_launch_service_ready(
                plan,
                gwt_agent::DockerLifecycleIntent::Connect,
                &mut |_| {},
            )
        };
        let calls = || {
            let calls = std::fs::read_to_string(temp.path().join("calls")).unwrap();
            std::fs::remove_file(temp.path().join("calls")).unwrap();
            calls.lines().map(str::to_owned).collect::<Vec<_>>()
        };

        std::fs::write(temp.path().join("broken"), "").unwrap();
        let refused = start(&plan).unwrap_err();
        assert!(refused.contains("pull access denied"), "{refused}");
        assert_eq!(calls(), ["ps", "up"]);

        std::fs::remove_file(temp.path().join("broken")).unwrap();
        start(&plan).unwrap();
        let binding = DockerLaunchBinding::capture(runtime, plan.clone());
        ensure_docker_launch_command_ready(&binding, "claude").unwrap();
        assert_eq!(calls(), ["ps", "up", "exec"]);

        // It runs now, so the next launch only connects.
        start(&plan).unwrap();
        assert_eq!(calls(), ["ps"]);
    }

    #[cfg(unix)]
    #[test]
    fn docker_trust_executor_uses_the_runtime_pinned_by_the_binding() {
        let _env_lock = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().expect("tempdir");
        let bound_runtime = temp.path().join("bound-docker");
        let ambient_runtime = temp.path().join("ambient-docker");
        let bound_marker = temp.path().join("bound-invocations");
        let ambient_marker = temp.path().join("ambient-invocations");
        write_phase85_runtime_wrapper(&bound_runtime, &bound_marker);
        write_phase85_runtime_wrapper(&ambient_runtime, &ambient_marker);

        // test-hygiene: allow-production-probe-deadline Integration test observes real CLI invocation counts and pinned binary reuse.
        let runtime = gwt_docker::detect::ResolvedContainerRuntime::resolve(
            bound_runtime.to_str().expect("UTF-8 bound runtime path"),
        )
        .expect("resolve bound runtime");
        let (plan, _compose_files) = phase85_launch_plan(temp.path(), "/workspace/runtime-pinned");
        let binding = DockerLaunchBinding::capture(runtime, plan);
        let _ambient_runtime =
            gwt_core::test_support::ScopedEnvOverride::set("GWT_DOCKER_BIN", &ambient_runtime);
        let effective_env =
            HashMap::from([("CODEX_HOME".to_string(), "relative/codex-home".to_string())]);

        let project_args = docker_codex_project_trust_registration_args(&binding, &effective_env)
            .expect("project trust argv");
        execute_docker_trust_registration(&binding, &project_args)
            .expect("execute project trust with bound runtime");
        let hook_args = docker_codex_hook_trust_registration_args(
            &binding,
            &effective_env,
            "/usr/local/bin/gwt",
            gwt_skills::CodexHookDiscoveryMode::WorkspaceHome,
        )
        .expect("hook trust argv");
        execute_docker_trust_registration(&binding, &hook_args)
            .expect("execute hook trust with bound runtime");

        let bound_invocations =
            std::fs::read_to_string(&bound_marker).expect("bound runtime invocations");
        assert!(bound_invocations.contains("register-codex-managed-project-trust"));
        assert!(bound_invocations.contains("register-codex-managed-hook-trust"));
        assert!(
            !ambient_marker.exists(),
            "trust execution must not re-resolve ambient GWT_DOCKER_BIN"
        );
    }

    #[cfg(unix)]
    #[test]
    fn docker_agent_program_probe_uses_the_runtime_pinned_by_the_binding() {
        let _env_lock = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().expect("tempdir");
        let bound_runtime = temp.path().join("bound-docker");
        let ambient_runtime = temp.path().join("ambient-docker");
        let bound_marker = temp.path().join("bound-invocations");
        let ambient_marker = temp.path().join("ambient-invocations");
        write_phase85_runtime_wrapper(&bound_runtime, &bound_marker);
        write_phase85_runtime_wrapper(&ambient_runtime, &ambient_marker);

        // test-hygiene: allow-production-probe-deadline Integration test observes real CLI invocation counts and pinned binary reuse.
        let runtime = gwt_docker::detect::ResolvedContainerRuntime::resolve(
            bound_runtime.to_str().expect("UTF-8 bound runtime path"),
        )
        .expect("resolve bound runtime");
        let (plan, _compose_files) = phase85_launch_plan(temp.path(), "/workspace/runtime-pinned");
        let binding = DockerLaunchBinding::capture(runtime, plan);
        let _ambient_runtime =
            gwt_core::test_support::ScopedEnvOverride::set("GWT_DOCKER_BIN", &ambient_runtime);
        let mut config = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Codex)
            .working_dir(temp.path().join("project"))
            .build();
        config.runtime_target = gwt_agent::LaunchRuntimeTarget::Docker;
        // SPEC-1921 AS-1921-A: a selector left over from before version
        // selection was removed must not route the launch through the
        // container's package runner.
        config.tool_version = Some("latest".to_string());

        resolve_docker_agent_program_with_binding(&mut config, Some(&binding))
            .expect("resolve agent program with bound runtime");

        assert_eq!(config.command, "codex");
        assert!(
            config.args.iter().all(|arg| arg != "@openai/codex@latest"),
            "{:?}",
            config.args
        );
        let bound_invocations =
            std::fs::read_to_string(&bound_marker).expect("bound runtime invocations");
        assert!(bound_invocations.contains("command -v"));
        assert!(!bound_invocations.contains("bunx"));
        assert!(
            !ambient_marker.exists(),
            "agent program probe must not re-resolve ambient GWT_DOCKER_BIN"
        );
    }

    /// docker-devcontainer-ui AC-018.
    #[cfg(unix)]
    #[test]
    fn only_a_root_container_gets_the_sandbox_mark_of_claude_code() {
        use std::os::unix::fs::PermissionsExt;

        let _env_lock = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().expect("tempdir");
        let docker = temp.path().join("docker");
        let uid = temp.path().join("uid");
        std::fs::write(
            &docker,
            format!(
                "#!/bin/sh\ncase \"$*\" in *' exec -T agent-service sh -lc id -u') cat '{}';; *) exit 1;; esac\n",
                uid.display()
            ),
        )
        .expect("write fake docker");
        std::fs::set_permissions(&docker, std::fs::Permissions::from_mode(0o755))
            .expect("chmod fake docker");
        let _docker = gwt_core::test_support::ScopedEnvOverride::set("GWT_DOCKER_BIN", &docker);
        let (plan, _compose_files) = phase85_launch_plan(temp.path(), "/workspace/sandbox");
        let marked = |user: &str, skip_permissions: bool| {
            std::fs::write(&uid, user).expect("write container user");
            let mut config = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::ClaudeCode)
                .working_dir(temp.path().join("project"))
                .build();
            config.skip_permissions = skip_permissions;
            maybe_inject_docker_sandbox_env(&plan, &mut config)?;
            Ok::<_, String>(
                docker_compose_exec_env_args(&config.env_vars)
                    .windows(2)
                    .any(|pair| pair == ["-e", "IS_SANDBOX=1"]),
            )
        };

        assert_eq!(marked("0\n", true), Ok(true), "a root container");
        assert_eq!(marked("1000\n", true), Ok(false), "a non-root container");
        assert_eq!(marked("0\n", false), Ok(false), "permissions are asked for");
        std::fs::remove_file(&docker).expect("remove fake docker");
        assert!(
            marked("0\n", true).is_err(),
            "an unknown user stops the launch"
        );
    }

    #[test]
    fn resolved_docker_binding_is_the_only_finalizer_input_after_multi_compose_resolution() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (binding, compose_files) =
            phase85_resolved_binding(temp.path(), "/workspace/resolved-once");
        assert_eq!(binding.compose_files(), compose_files.as_slice());
        assert_eq!(binding.service(), "agent-service");
        assert_eq!(binding.container_cwd(), "/workspace/resolved-once");

        for compose_file in &compose_files {
            std::fs::remove_file(compose_file).expect("remove resolver input after capture");
        }

        let mut config = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Codex)
            .working_dir(temp.path().join("project"))
            .build();
        config.runtime_target = gwt_agent::LaunchRuntimeTarget::Docker;
        config.command = "codex".to_string();
        config.args = vec!["--no-alt-screen".to_string()];
        let runtime_worktree =
            finalize_docker_agent_launch_config_with_binding(&mut config, Some(&binding))
                .expect("finalization must not re-resolve removed compose inputs")
                .expect("Docker runtime worktree");

        assert_eq!(runtime_worktree, "/workspace/resolved-once");
        assert_eq!(config.command, binding.runtime().binary());
        let actual_compose_files = config
            .args
            .windows(2)
            .filter(|pair| pair[0] == "-f")
            .map(|pair| PathBuf::from(&pair[1]))
            .collect::<Vec<_>>();
        assert_eq!(actual_compose_files, compose_files);
        assert!(config
            .args
            .windows(2)
            .any(|pair| { pair == ["-w".to_string(), "/workspace/resolved-once".to_string()] }));
        assert!(config.args.contains(&"agent-service".to_string()));
    }

    #[test]
    fn docker_project_and_hook_trust_share_binding_and_use_safe_hidden_daemon_argv() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let container_cwd = "/workspace/project with $HOME and $(touch-pwned)";
        let (binding, compose_files) = phase85_resolved_binding(temp.path(), container_cwd);
        let codex_home = "relative/$HOME/$(touch codex-home-pwned)";
        let home = "/home/codex user/$HOME";
        let userprofile = "C:/Users/ignored container user/$(touch profile-pwned)";
        let effective_env = HashMap::from([
            ("CODEX_HOME".to_string(), codex_home.to_string()),
            ("HOME".to_string(), home.to_string()),
            ("USERPROFILE".to_string(), userprofile.to_string()),
            (
                "API_SECRET".to_string(),
                "must-not-enter-trust-argv".to_string(),
            ),
        ]);
        let hook_bin = "/usr/local/bin/gwt with $HOME and $(touch hook-pwned)";

        let project_args = docker_codex_project_trust_registration_args(&binding, &effective_env)
            .expect("project trust argv");
        let hook_args = docker_codex_hook_trust_registration_args(
            &binding,
            &effective_env,
            hook_bin,
            gwt_skills::CodexHookDiscoveryMode::WorkspaceHome,
        )
        .expect("hook trust argv");

        for args in [&project_args, &hook_args] {
            assert!(!args.iter().any(|arg| arg == "sh" || arg == "-lc"));
            assert!(args
                .windows(2)
                .any(|pair| { pair == ["-w".to_string(), container_cwd.to_string()] }));
            assert!(args.contains(&"agent-service".to_string()));
            assert!(args.contains(&DOCKER_GWTD_BIN_PATH.to_string()));
            assert!(args
                .windows(2)
                .any(|pair| pair[0] == "__internal" && pair[1] == "daemon-hook"));
            assert!(args
                .windows(2)
                .any(|pair| { pair == ["--project-root".to_string(), container_cwd.to_string()] }));
            assert!(!args.contains(&"--codex-config".to_string()));
            assert!(args.contains(&format!("CODEX_HOME={codex_home}")));
            assert!(args.contains(&format!("HOME={home}")));
            assert!(
                !args.iter().any(|arg| arg.contains(userprofile)),
                "Linux container trust must ignore Windows-only USERPROFILE"
            );
            assert!(!args
                .iter()
                .any(|arg| arg.contains("must-not-enter-trust-argv")));

            let actual_compose_files = args
                .windows(2)
                .filter(|pair| pair[0] == "-f")
                .map(|pair| PathBuf::from(&pair[1]))
                .collect::<Vec<_>>();
            assert_eq!(actual_compose_files, compose_files);
        }

        assert!(project_args.windows(3).any(|triple| {
            triple
                == [
                    "daemon-hook".to_string(),
                    "register-codex-managed-project-trust".to_string(),
                    "--project-root".to_string(),
                ]
        }));
        assert!(project_args
            .windows(2)
            .any(|pair| { pair == ["--runtime-target".to_string(), "docker".to_string()] }));
        assert!(hook_args.contains(&format!("GWT_HOOK_BIN={hook_bin}")));
        assert!(hook_args.windows(3).any(|triple| {
            triple
                == [
                    "daemon-hook".to_string(),
                    "register-codex-managed-hook-trust".to_string(),
                    "--project-root".to_string(),
                ]
        }));
        assert!(hook_args.windows(2).any(|pair| {
            pair == [
                "--codex-hook-discovery".to_string(),
                "workspace-home".to_string(),
            ]
        }));
    }

    #[test]
    fn docker_trust_rejects_relative_linux_home_when_codex_home_is_unset() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (binding, _compose_files) =
            phase85_resolved_binding(temp.path(), "/workspace/relative-home");
        let effective_env =
            HashMap::from([("HOME".to_string(), "relative/container-home".to_string())]);

        let error = docker_codex_project_trust_registration_args(&binding, &effective_env)
            .expect_err("Codex requires its Linux fallback home to be absolute");
        assert!(error.contains("HOME must be absolute"), "{error}");
    }
}
