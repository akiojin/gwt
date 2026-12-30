//! Worktree-local hook bridge assets for providers without Claude/Codex-style hooks.

use std::{
    collections::BTreeMap,
    env, fs, io,
    path::{Path, PathBuf},
};

use serde_json::{json, Value};

use crate::settings_local::{
    gwt_hook_bin_path, posix_shell_quote, set_executable, write_settings_atomically,
    write_text_atomically,
};

const OPENCODE_PLUGIN_PATH: &str = ".gwt/opencode/plugins/gwt-hooks.js";
const OPENCODE_CONFIG_PATH: &str = ".gwt/opencode/opencode.json";
const OPENCODE_SKIP_PERMISSIONS_PATH: &str = ".gwt/opencode/skip-permissions.json";
const OPENCLAW_CONFIG_PATH: &str = ".gwt/openclaw/openclaw.json";
const OPENCLAW_PACKAGE_PATH: &str = ".gwt/openclaw/plugins/gwt-hook-bridge/package.json";
const OPENCLAW_MANIFEST_PATH: &str = ".gwt/openclaw/plugins/gwt-hook-bridge/openclaw.plugin.json";
const OPENCLAW_PLUGIN_PATH: &str = ".gwt/openclaw/plugins/gwt-hook-bridge/plugin.ts";
const HERMES_CONFIG_PATH: &str = ".gwt/hermes/config.yaml";
const HERMES_SCRIPT_PATH: &str = ".gwt/hermes/agent-hooks/gwt-hook.sh";
const HERMES_PLUGIN: &str = "gwt-hook-bridge";
const HERMES_PLUGIN_MANIFEST_PATH: &str = ".gwt/hermes/plugins/gwt-hook-bridge/plugin.yaml";
const HERMES_PLUGIN_PATH: &str = ".gwt/hermes/plugins/gwt-hook-bridge/__init__.py";

/// Credential leaves bridged into the worktree-local Hermes home.
pub const HERMES_CREDENTIAL_FILES: [&str; 2] = [".env", "auth.json"];

/// Generated provider hook files, excluding the Hermes credential links.
pub fn managed_provider_hook_paths(worktree: &Path) -> Vec<PathBuf> {
    [
        OPENCODE_PLUGIN_PATH,
        OPENCODE_CONFIG_PATH,
        OPENCODE_SKIP_PERMISSIONS_PATH,
        OPENCLAW_CONFIG_PATH,
        OPENCLAW_PACKAGE_PATH,
        OPENCLAW_MANIFEST_PATH,
        OPENCLAW_PLUGIN_PATH,
        HERMES_CONFIG_PATH,
        HERMES_SCRIPT_PATH,
        HERMES_PLUGIN_MANIFEST_PATH,
        HERMES_PLUGIN_PATH,
    ]
    .into_iter()
    .map(|path| worktree.join(path))
    .chain(crate::antigravity_plugin::paths(worktree))
    .collect()
}

/// Generate OpenCode project-local hook bridge assets under `.gwt/opencode`.
///
/// Writes three artifacts:
/// - `plugins/gwt-hooks.js` — the hook bridge plugin (auto-loaded from
///   `OPENCODE_CONFIG_DIR/plugins/`).
/// - `opencode.json` — the project config that also references the plugin.
/// - `skip-permissions.json` — a permissive `permission` overlay layered in at
///   launch time via `OPENCODE_CONFIG` when a launch opts into skip_permissions
///   (SPEC-3151 FR-005). OpenCode has no skip-permissions CLI flag, so this
///   config overlay is the parity mechanism for `--yolo` /
///   `--dangerously-skip-permissions`.
pub fn generate_opencode_hooks(worktree: &Path) -> io::Result<()> {
    let plugin_path = worktree.join(OPENCODE_PLUGIN_PATH);
    let config_path = worktree.join(OPENCODE_CONFIG_PATH);
    let skip_permissions_path = worktree.join(OPENCODE_SKIP_PERMISSIONS_PATH);
    let plugin_content = opencode_plugin_content(&gwt_hook_bin_path());
    let config = json!({
        "plugin": ["./plugins/gwt-hooks.js"],
    });
    let skip_permissions_config = json!({
        "permission": "allow",
    });

    write_text_atomically(&plugin_path, &plugin_content)?;
    write_settings_atomically(&config_path, &config)?;
    write_settings_atomically(&skip_permissions_path, &skip_permissions_config)
}

/// `true` when the user's OpenCode data home has at least one configured AI
/// provider credential. OpenCode stores global auth in
/// `$XDG_DATA_HOME/opencode/auth.json` (default `~/.local/share/opencode`) as a
/// JSON object keyed by provider id; an empty object means "no provider signed
/// in yet". gwt only redirects `OPENCODE_CONFIG_DIR` (config), never the data
/// dir, so OpenCode auth is host-global and no credential bridge is required
/// (unlike Hermes). Used by the launch wizard to surface a non-blocking
/// "OpenCode has no AI provider configured" hint. SPEC-3151 FR-009.
pub fn opencode_is_configured(data_home: &Path) -> bool {
    let Ok(text) = fs::read_to_string(data_home.join("auth.json")) else {
        return false;
    };
    matches!(
        serde_json::from_str::<Value>(&text),
        Ok(Value::Object(map)) if !map.is_empty()
    )
}

/// `true` when the user's global OpenCode data home has at least one configured
/// provider credential. Resolves the data home as `$XDG_DATA_HOME/opencode`
/// else `~/.local/share/opencode`. Convenience wrapper over
/// [`opencode_is_configured`] for the launch wizard's "OpenCode is not set up"
/// hint. SPEC-3151 FR-009.
pub fn opencode_is_configured_global() -> bool {
    opencode_global_data_home()
        .map(|home| opencode_is_configured(&home))
        .unwrap_or(false)
}

/// The user's global OpenCode data home (`$XDG_DATA_HOME/opencode` else
/// `~/.local/share/opencode`), where `auth.json` holds provider credentials.
fn opencode_global_data_home() -> Option<PathBuf> {
    match env::var_os("XDG_DATA_HOME") {
        Some(value) if !value.is_empty() => Some(PathBuf::from(value).join("opencode")),
        _ => home_dir().map(|home| home.join(".local/share/opencode")),
    }
}

/// Generate Hermes Agent project-local hook config under `.gwt/hermes` and
/// bridge the user's real Hermes setup (credentials + provider config) into
/// the worktree-local HERMES_HOME so the isolated home stays authenticated.
pub fn generate_hermes_hooks(worktree: &Path) -> io::Result<()> {
    let source_home = hermes_source_home(worktree);
    generate_hermes_hooks_with_source(worktree, source_home.as_deref())
}

/// Testable core for [`generate_hermes_hooks`]. `source_home` is the user's
/// real HERMES_HOME to bridge credentials and provider config from; `None`
/// when it cannot be resolved or the user has no global Hermes setup.
pub(crate) fn generate_hermes_hooks_with_source(
    worktree: &Path,
    source_home: Option<&Path>,
) -> io::Result<()> {
    let home = worktree.join(".gwt/hermes");
    let config_path = worktree.join(HERMES_CONFIG_PATH);
    let script_path = worktree.join(HERMES_SCRIPT_PATH);

    write_text_atomically(
        &script_path,
        &hermes_hook_script_content(&gwt_hook_bin_path()),
    )?;
    set_executable(&script_path)?;
    write_text_atomically(
        &worktree.join(HERMES_PLUGIN_MANIFEST_PATH),
        HERMES_PLUGIN_MANIFEST,
    )?;
    write_text_atomically(
        &worktree.join(HERMES_PLUGIN_PATH),
        &hermes_plugin_content(&gwt_hook_bin_path()),
    )?;

    if let Some(src) = source_home {
        bridge_hermes_credentials(src, &home)?;
    }

    let merged = merge_hermes_config(source_home, &script_path)?;
    write_text_atomically(&config_path, &merged)
}

/// `true` when the user's real Hermes home has resolvable credentials
/// (a non-empty `.env` or an `auth.json`). Used by the launch wizard to
/// surface a non-blocking "Hermes is not set up" hint.
pub fn hermes_is_configured(source_home: &Path) -> bool {
    let env_ok = fs::read_to_string(source_home.join(".env"))
        .map(|content| !content.trim().is_empty())
        .unwrap_or(false);
    env_ok || source_home.join("auth.json").exists()
}

/// Enumerate the Hermes providers configured in the user's `config.yaml`:
/// the currently-selected `model.provider` first, then the keys under
/// `providers:`. Used to populate the launch wizard's provider dropdown from
/// real config instead of a stale hardcoded list. Returns an empty vec when
/// the config is absent or unparseable (the wizard then offers only the
/// "use config default" and free-text "Other" entries).
pub fn hermes_provider_choices(source_home: &Path) -> Vec<String> {
    let Ok(text) = fs::read_to_string(source_home.join("config.yaml")) else {
        return Vec::new();
    };
    let Ok(serde_yaml::Value::Mapping(root)) = serde_yaml::from_str::<serde_yaml::Value>(&text)
    else {
        return Vec::new();
    };

    let mut choices: Vec<String> = Vec::new();
    let mut push = |name: &str| {
        let name = name.trim();
        if !name.is_empty() && !choices.iter().any(|p| p == name) {
            choices.push(name.to_string());
        }
    };

    if let Some(serde_yaml::Value::Mapping(model)) = root.get("model") {
        if let Some(serde_yaml::Value::String(provider)) = model.get("provider") {
            push(provider);
        }
    }
    if let Some(serde_yaml::Value::Mapping(providers)) = root.get("providers") {
        for key in providers.keys() {
            if let serde_yaml::Value::String(name) = key {
                push(name);
            }
        }
    }
    choices
}

/// Issue #3863: launch-option candidates enumerated from the user's real
/// Hermes home, extending the provider picker pattern to every field with a
/// finite candidate set. Every list is empty when the config is absent or
/// unparseable; the wizard then degrades to "config default + Other".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HermesLaunchChoices {
    /// `model.provider` first, then `providers:` keys (see
    /// [`hermes_provider_choices`]).
    pub providers: Vec<String>,
    /// `model.provider`, when set. A blank provider selection in the wizard
    /// resolves to this provider's models.
    pub default_provider: Option<String>,
    /// `providers.<id>.models` per provider, with `model.default` prepended
    /// for the default provider (built-in providers have no `providers:`
    /// entry, so the configured default is their only known model).
    pub models_by_provider: BTreeMap<String, Vec<String>>,
    /// `agent.personalities` keys.
    pub profiles: Vec<String>,
    /// Sorted union of `platform_toolsets.cli`, `known_plugin_toolsets.cli`,
    /// top-level `toolsets` and `agent.disabled_toolsets`.
    pub toolsets: Vec<String>,
    /// Directory names under `<home>/skills/**` that contain a `SKILL.md`
    /// (the names `hermes --skills` accepts), sorted.
    pub skills: Vec<String>,
}

impl HermesLaunchChoices {
    /// Model candidates for `provider`; a blank provider means the config
    /// default provider. Unknown providers have no candidates.
    pub fn models_for(&self, provider: &str) -> Vec<String> {
        let provider = provider.trim();
        let key = if provider.is_empty() {
            self.default_provider.as_deref()
        } else {
            Some(provider)
        };
        key.and_then(|key| self.models_by_provider.get(key))
            .cloned()
            .unwrap_or_default()
    }
}

/// Enumerate every Hermes launch-option candidate set from `source_home`.
/// See [`HermesLaunchChoices`] for the per-field sources.
pub fn hermes_launch_choices(source_home: &Path) -> HermesLaunchChoices {
    let mut choices = HermesLaunchChoices {
        providers: hermes_provider_choices(source_home),
        skills: hermes_skill_choices(&source_home.join("skills")),
        ..HermesLaunchChoices::default()
    };
    let Ok(text) = fs::read_to_string(source_home.join("config.yaml")) else {
        return choices;
    };
    let Ok(serde_yaml::Value::Mapping(root)) = serde_yaml::from_str::<serde_yaml::Value>(&text)
    else {
        return choices;
    };

    let model = root.get("model").and_then(serde_yaml::Value::as_mapping);
    choices.default_provider = model
        .and_then(|model| model.get("provider"))
        .and_then(serde_yaml::Value::as_str)
        .map(str::trim)
        .filter(|provider| !provider.is_empty())
        .map(str::to_string);
    if let Some(default_provider) = choices.default_provider.clone() {
        if let Some(default_model) = model
            .and_then(|model| model.get("default"))
            .and_then(serde_yaml::Value::as_str)
        {
            push_unique(
                choices
                    .models_by_provider
                    .entry(default_provider)
                    .or_default(),
                default_model,
            );
        }
    }
    if let Some(providers) = root
        .get("providers")
        .and_then(serde_yaml::Value::as_mapping)
    {
        for (key, entry) in providers {
            let Some(name) = key.as_str().map(str::trim).filter(|name| !name.is_empty()) else {
                continue;
            };
            let models = choices
                .models_by_provider
                .entry(name.to_string())
                .or_default();
            for model in yaml_string_list(entry.get("models")) {
                push_unique(models, &model);
            }
        }
    }

    let agent = root.get("agent").and_then(serde_yaml::Value::as_mapping);
    choices.profiles = agent
        .and_then(|agent| agent.get("personalities"))
        .and_then(serde_yaml::Value::as_mapping)
        .map(|personalities| {
            personalities
                .keys()
                .filter_map(serde_yaml::Value::as_str)
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();

    let cli_toolsets = |section: &str| {
        yaml_string_list(
            root.get(section)
                .and_then(serde_yaml::Value::as_mapping)
                .and_then(|platforms| platforms.get("cli")),
        )
    };
    let mut toolsets: Vec<String> = cli_toolsets("platform_toolsets");
    toolsets.extend(cli_toolsets("known_plugin_toolsets"));
    toolsets.extend(yaml_string_list(root.get("toolsets")));
    toolsets.extend(yaml_string_list(
        agent.and_then(|agent| agent.get("disabled_toolsets")),
    ));
    toolsets.sort();
    toolsets.dedup();
    choices.toolsets = toolsets;
    choices
}

/// Enumerate every Hermes launch-option candidate set from the user's global
/// HERMES_HOME (`$HERMES_HOME` or `~/.hermes`). Convenience wrapper over
/// [`hermes_launch_choices`] for the launch wizard, which only has the
/// global home, not a worktree.
pub fn hermes_launch_choices_global() -> HermesLaunchChoices {
    match hermes_global_home() {
        Some(home) => hermes_launch_choices(&home),
        None => HermesLaunchChoices::default(),
    }
}

fn push_unique(list: &mut Vec<String>, value: &str) {
    let value = value.trim();
    if !value.is_empty() && !list.iter().any(|existing| existing == value) {
        list.push(value.to_string());
    }
}

fn yaml_string_list(value: Option<&serde_yaml::Value>) -> Vec<String> {
    value
        .and_then(serde_yaml::Value::as_sequence)
        .map(|items| {
            items
                .iter()
                .filter_map(serde_yaml::Value::as_str)
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Skill names: directories holding a `SKILL.md`, at most two levels deep
/// (`skills/<name>` or `skills/<category>/<name>`), mirroring
/// `hermes skills list`.
fn hermes_skill_choices(skills_root: &Path) -> Vec<String> {
    fn collect(dir: &Path, depth: u8, out: &mut Vec<String>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            if path.join("SKILL.md").is_file() {
                if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
                    out.push(name.to_string());
                }
            } else if depth > 0 {
                collect(&path, depth - 1, out);
            }
        }
    }
    let mut skills = Vec::new();
    collect(skills_root, 1, &mut skills);
    skills.sort();
    skills.dedup();
    skills
}

/// `true` when the user's global Hermes home has resolvable credentials.
/// Convenience wrapper over [`hermes_is_configured`] for the launch wizard's
/// "Hermes is not set up" hint.
pub fn hermes_is_configured_global() -> bool {
    hermes_global_home()
        .map(|home| hermes_is_configured(&home))
        .unwrap_or(false)
}

/// The user's global HERMES_HOME (`$HERMES_HOME` or `~/.hermes`), without a
/// worktree self-reference guard (the wizard reads global config only).
fn hermes_global_home() -> Option<PathBuf> {
    match gwt_core::env::var_os("HERMES_HOME") {
        Some(value) if !value.is_empty() => Some(PathBuf::from(value)),
        _ => home_dir().map(|home| home.join(".hermes")),
    }
}

/// Resolve the user's real HERMES_HOME to bridge from. Honors an explicit
/// `HERMES_HOME` env var, else falls back to `~/.hermes`. Returns `None`
/// when it cannot be resolved or would point inside the worktree's managed
/// `.gwt/` tree (self-reference guard against a leaked redirect).
pub fn hermes_source_home(worktree: &Path) -> Option<PathBuf> {
    let candidate = match gwt_core::env::var_os("HERMES_HOME") {
        Some(value) if !value.is_empty() => PathBuf::from(value),
        _ => home_dir()?.join(".hermes"),
    };
    if candidate.starts_with(worktree.join(".gwt")) {
        return None;
    }
    Some(candidate)
}

fn home_dir() -> Option<PathBuf> {
    gwt_core::env::var_os("HOME")
        .or_else(|| gwt_core::env::var_os("USERPROFILE"))
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// Symlink the user's Hermes credentials (`.env`, `auth.json`) into the
/// worktree-local HERMES_HOME. Symlinks let OAuth token refreshes flow back
/// to the real home; on platforms/filesystems where symlinks fail we fall
/// back to a copy. Existing entries are replaced so refresh stays idempotent.
fn bridge_hermes_credentials(source_home: &Path, dest_home: &Path) -> io::Result<()> {
    crate::asset_io::create_dir_all(dest_home)?;
    for name in HERMES_CREDENTIAL_FILES {
        let src = source_home.join(name);
        let dst = dest_home.join(name);
        if !src.exists() {
            if fs::symlink_metadata(&dst).is_ok() {
                fs::remove_file(&dst)?;
            }
            continue;
        }
        if fs::symlink_metadata(&dst).is_ok() {
            fs::remove_file(&dst)?;
        }
        if symlink_file(&src, &dst).is_err() {
            crate::asset_io::ensure_safe_mutation(&dst, crate::AssetRoute::Write)?;
            fs::copy(&src, &dst)?;
        }
    }
    Ok(())
}

#[cfg(unix)]
fn symlink_file(src: &Path, dst: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(src, dst)
}

#[cfg(windows)]
fn symlink_file(src: &Path, dst: &Path) -> io::Result<()> {
    std::os::windows::fs::symlink_file(src, dst)
}

#[cfg(not(any(unix, windows)))]
fn symlink_file(_src: &Path, _dst: &Path) -> io::Result<()> {
    Err(io::Error::other("symlinks unsupported on this platform"))
}

/// Build the worktree-local `config.yaml` by merging the user's existing
/// Hermes config (model / provider / terminal / etc.) with gwt's managed
/// hook block. The user's source config is parsed but never modified; the
/// verbatim gwt hook block is appended so its exact shape is preserved.
fn merge_hermes_config(source_home: Option<&Path>, script_path: &Path) -> io::Result<String> {
    let hooks_block = hermes_config_content(script_path);
    let mut mapping = source_home
        .and_then(|home| fs::read_to_string(home.join("config.yaml")).ok())
        .and_then(|text| serde_yaml::from_str::<serde_yaml::Value>(&text).ok())
        .and_then(|value| match value {
            serde_yaml::Value::Mapping(mapping) => Some(mapping),
            _ => None,
        })
        .unwrap_or_default();
    mapping.remove(serde_yaml::Value::from("hooks"));
    mapping.remove(serde_yaml::Value::from("hooks_auto_accept"));
    enable_hermes_plugin(&mut mapping);
    let user_part =
        serde_yaml::to_string(&serde_yaml::Value::Mapping(mapping)).map_err(io::Error::other)?;
    Ok(format!("{user_part}{hooks_block}"))
}

/// Hermes Agent loads a plugin only when `plugins.enabled` names it. What the
/// user enabled stays enabled.
fn enable_hermes_plugin(config: &mut serde_yaml::Mapping) {
    use serde_yaml::Value;
    let plugins = config
        .entry(Value::from("plugins"))
        .or_insert_with(|| Value::Mapping(Default::default()));
    if !plugins.is_mapping() {
        *plugins = Value::Mapping(Default::default());
    }
    let plugins = plugins.as_mapping_mut().expect("made a mapping above");
    let enabled = plugins
        .entry(Value::from("enabled"))
        .or_insert_with(|| Value::Sequence(Vec::new()));
    if !enabled.is_sequence() {
        *enabled = Value::Sequence(Vec::new());
    }
    let enabled = enabled.as_sequence_mut().expect("made a sequence above");
    let gwt = Value::from(HERMES_PLUGIN);
    if !enabled.contains(&gwt) {
        enabled.push(gwt);
    }
    if let Some(disabled) = plugins
        .get_mut("disabled")
        .and_then(|d| d.as_sequence_mut())
    {
        disabled.retain(|name| name.as_str() != Some(HERMES_PLUGIN));
    }
}

/// Generate OpenClaw project-local hook bridge assets under `.gwt/openclaw`.
pub fn generate_openclaw_hooks(worktree: &Path) -> io::Result<()> {
    let config_dir = worktree.join(".gwt/openclaw");
    let plugin_dir = config_dir.join("plugins/gwt-hook-bridge");
    let config_path = worktree.join(OPENCLAW_CONFIG_PATH);

    write_settings_atomically(
        &config_path,
        &openclaw_config(
            &plugin_dir,
            &worktree.join(crate::ManagedAssetTarget::OpenClaw.skills_root()),
        ),
    )?;
    write_text_atomically(
        &worktree.join(OPENCLAW_PACKAGE_PATH),
        &openclaw_package_content(),
    )?;
    write_settings_atomically(&worktree.join(OPENCLAW_MANIFEST_PATH), &openclaw_manifest())?;
    write_text_atomically(
        &worktree.join(OPENCLAW_PLUGIN_PATH),
        &openclaw_plugin_content(&gwt_hook_bin_path()),
    )
}

fn js_string_literal(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"gwtd\"".to_string())
}

fn opencode_plugin_content(bin: &str) -> String {
    let bin = js_string_literal(bin);
    format!(
        r#"import {{ spawnSync }} from "node:child_process";

const GWT_HOOK_BIN = process.env.GWT_BIN_PATH || {bin};

function canonicalPayload(nativeEvent, input = {{}}, output = {{}}, context = {{}}) {{
  const toolName = input.tool ?? input.toolName ?? output.tool ?? output.toolName ?? input.name;
  const toolInput = output.args ?? input.args ?? output.params ?? input.params ?? output.input ?? input.input ?? {{}};
  return {{
    provider: "opencode",
    native_event: nativeEvent,
    tool_name: toolName,
    tool_input: toolInput,
    session_id: input.sessionID ?? input.sessionId ?? input.session_id ?? context.sessionID ?? context.sessionId,
    cwd: input.cwd ?? context.directory ?? context.worktree ?? context.project?.root,
    input,
    output,
  }};
}}

function dispatch(nativeEvent, input, output, context, extra = {{}}) {{
  const result = spawnSync(
    GWT_HOOK_BIN,
    ["hook", "provider-event", "opencode", nativeEvent],
    {{
      input: JSON.stringify({{ ...canonicalPayload(nativeEvent, input, output, context), ...extra }}),
      encoding: "utf8",
      stdio: ["pipe", "pipe", "ignore"],
    }},
  );
  try {{
    return result.stdout ? JSON.parse(result.stdout) : {{}};
  }} catch {{
    return {{}};
  }}
}}

function blockReason(result) {{
  return result.hookSpecificOutput?.permissionDecisionReason ?? result.reason;
}}

// A turn the user stopped stays stopped.
const wasStopped = (message) => message?.info?.error?.name === "MessageAbortedError";
const textOf = (parts) =>
  (parts ?? [])
    .filter((part) => part.type === "text" && !part.synthetic && !part.ignored)
    .map((part) => part.text)
    .join("\n");

export const GwtHooks = async (context) => {{
  const {{ client }} = context;
  const started = new Set();
  // Sessions of subagents. Their turns are not the user's.
  const children = new Set();
  // What gwt asked a session to go on with. It comes back as a message.
  const continued = new Map();

  function start(sessionID) {{
    if (!sessionID || started.has(sessionID)) return;
    started.add(sessionID);
    dispatch("session.created", {{ sessionID }}, {{}}, context);
  }}

  async function idle(sessionID) {{
    if (!sessionID || children.has(sessionID)) return;
    const reply = await client?.session?.messages?.({{ path: {{ id: sessionID }} }});
    const last = (reply?.data ?? []).filter((message) => message.info?.role === "assistant").pop();
    const result = dispatch(
      "session.idle",
      {{ sessionID }},
      {{}},
      context,
      {{
        last_assistant_message: textOf(last?.parts),
        stop_hook_active: continued.has(sessionID),
        interrupted: wasStopped(last),
      }},
    );
    if (result.decision !== "block" || !result.reason || wasStopped(last)) return;
    continued.set(sessionID, result.reason);
    await client.session.promptAsync({{
      path: {{ id: sessionID }},
      body: {{ parts: [{{ type: "text", text: result.reason }}] }},
    }});
  }}

  return {{
    event: async ({{ event }}) => {{
      try {{
        const properties = event?.properties ?? {{}};
        if (event?.type === "session.created") {{
          const session = properties.info ?? {{}};
          if (session.parentID) children.add(session.id);
          else start(session.id);
        }} else if (event?.type === "session.compacted") {{
          if (!children.has(properties.sessionID)) {{
            dispatch("session.compacted", properties, {{}}, context);
          }}
        }} else if (event?.type === "session.idle") {{
          await idle(properties.sessionID);
        }}
      }} catch {{
        // The session goes on without gwt.
      }}
    }},
    "chat.message": async (input, output) => {{
      const sessionID = input?.sessionID;
      if (children.has(sessionID)) return;
      const prompt = textOf(output?.parts);
      if (prompt && continued.get(sessionID) === prompt) return;
      continued.delete(sessionID);
      start(sessionID);
      const result = dispatch("chat.message", {{ sessionID }}, {{}}, context, {{ prompt }});
      const text = result.hookSpecificOutput?.additionalContext;
      const last = output?.parts?.at(-1);
      if (!text || !last) return;
      // Parts are kept in the order of their ids.
      output.parts.push({{
        id: `${{last.id}}0`,
        sessionID: last.sessionID,
        messageID: last.messageID,
        type: "text",
        text,
        synthetic: true,
      }});
    }},
    "tool.execute.before": async (input, output) => {{
      const reason = blockReason(dispatch("tool.execute.before", input, output, context));
      if (reason) throw new Error(reason);
    }},
    "tool.execute.after": async (input, output) => dispatch("tool.execute.after", input, output, context),
  }};
}};
"#
    )
}

fn hermes_hook_command(script_path: &Path, event: &str) -> String {
    js_string_literal(&format!(
        "{} {event}",
        posix_shell_quote(script_path.to_string_lossy().as_ref())
    ))
}

fn hermes_config_content(script_path: &Path) -> String {
    let on_session_start = hermes_hook_command(script_path, "on_session_start");
    let pre_llm_call = hermes_hook_command(script_path, "pre_llm_call");
    let pre_tool_call = hermes_hook_command(script_path, "pre_tool_call");
    let post_tool_call = hermes_hook_command(script_path, "post_tool_call");
    format!(
        r#"hooks:
  on_session_start:
    - command: {on_session_start}
      timeout: 10
  pre_llm_call:
    - command: {pre_llm_call}
      timeout: 10
  pre_tool_call:
    - matcher: ".*"
      command: {pre_tool_call}
      timeout: 10
  post_tool_call:
    - matcher: ".*"
      command: {post_tool_call}
      timeout: 10
hooks_auto_accept: true
"#
    )
}

fn hermes_hook_script_content(bin: &str) -> String {
    let bin = posix_shell_quote(bin);
    r#"#!/bin/sh
set -eu

gwt_bin="${GWT_BIN_PATH:-}"
if [ -z "$gwt_bin" ]; then
  gwt_bin=__GWT_HOOK_BIN__
fi

event="${1:-}"
if [ -z "$event" ]; then
  exit 0
fi

payload="$(cat)"
set +e
output="$(printf '%s' "$payload" | "$gwt_bin" hook provider-event hermes "$event" 2>/dev/null)"
set -e
if [ -n "$output" ]; then
  printf '%s\n' "$output"
fi
exit 0
"#
    .replace("__GWT_HOOK_BIN__", &bin)
}

const HERMES_PLUGIN_MANIFEST: &str = r#"name: gwt-hook-bridge
version: "1.0.0"
description: "Tells gwt when a turn ends, and hands over what gwt has to say."
author: gwt
hooks:
  - post_llm_call
  - on_session_end
"#;

/// What a shell hook of Hermes Agent cannot do: start a turn. The first prompt
/// comes in through it, because `--query` answers once and exits, and so does
/// the reason when gwt keeps a turn open.
fn hermes_plugin_content(bin: &str) -> String {
    // A JSON string is a Python string.
    r#""""Generated by gwt. Changes are overwritten."""

import json
import os
import subprocess
import threading
import time

GWT_HOOK_BIN = os.environ.get("GWT_BIN_PATH") or __GWT_HOOK_BIN__
# Marks a turn that gwt, and not the user, asked for.
CONTINUATION = "[gwt] "
TOP_LEVEL = ("tool_name", "args", "session_id", "parent_session_id")


def ask_gwt(event, kwargs, active):
    payload = {
        "hook_event_name": event,
        "session_id": kwargs.get("session_id") or kwargs.get("parent_session_id") or "",
        "cwd": os.getcwd(),
        "stop_hook_active": active,
        "extra": {key: value for key, value in kwargs.items() if key not in TOP_LEVEL},
    }
    try:
        result = subprocess.run(
            [GWT_HOOK_BIN, "hook", "provider-event", "hermes", event],
            input=json.dumps(payload, ensure_ascii=False, default=str),
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            encoding="utf-8",
            timeout=60,
        )
        answer = json.loads(result.stdout) if result.stdout.strip() else {}
    except (OSError, ValueError, subprocess.SubprocessError):
        return {}
    return answer if isinstance(answer, dict) else {}


def start_turn(ctx, text):
    """Say this once Hermes Agent listens: after its start, or after a turn."""

    def wait():
        for _ in range(120):
            time.sleep(__GWT_WAIT__)
            if ctx.inject_message(text):
                return

    threading.Thread(target=wait, daemon=True).start()


def register(ctx):
    kept_open = False

    def turn_end(event):
        def hook(**kwargs):
            nonlocal kept_open
            if kwargs.get("platform") == "subagent":
                return
            answered = kwargs.get("completed") and not kwargs.get("interrupted")
            if event == "on_session_end" and answered:
                return  # post_llm_call reported it.
            active, kept_open = kept_open, False
            answer = ask_gwt(event, kwargs, active)
            if answer.get("decision") == "block" and not kwargs.get("interrupted"):
                kept_open = True
                start_turn(ctx, CONTINUATION + str(answer.get("reason") or "Continue."))

        return hook

    for event in ("post_llm_call", "on_session_end"):
        ctx.register_hook(event, turn_end(event))
    prompt = os.environ.pop("GWT_INITIAL_PROMPT", "")
    if prompt:
        start_turn(ctx, prompt)
"#
    .replace("__GWT_HOOK_BIN__", &js_string_literal(bin))
    .replace("__GWT_WAIT__", "1")
}

fn openclaw_config(plugin_dir: &Path, skills_dir: &Path) -> Value {
    json!({
        "skills": {
            "load": {
                "extraDirs": [skills_dir.to_string_lossy().to_string()],
            },
        },
        "commands": {
            "native": "auto",
            "nativeSkills": "auto",
            "restart": true,
        },
        "plugins": {
            "enabled": true,
            "load": {
                "paths": [plugin_dir.to_string_lossy().to_string()],
            },
            "entries": {
                "gwt-hook-bridge": {
                    "enabled": true,
                    "hooks": {
                        "allowPromptInjection": true,
                        // The final answer of a turn is part of the conversation.
                        "allowConversationAccess": true,
                    },
                },
            },
        },
    })
}

fn openclaw_manifest() -> Value {
    json!({
        "id": "gwt-hook-bridge",
        "name": "gwt Hook Bridge",
        "description": "Routes OpenClaw plugin hook events into gwtd hook provider-event.",
        "configSchema": {
            "type": "object",
            "additionalProperties": false,
        },
    })
}

fn openclaw_package_content() -> String {
    r#"{
  "name": "gwt-hook-bridge",
  "version": "0.0.0",
  "type": "module",
  "private": true,
  "openclaw": {
    "extensions": ["./plugin.ts"]
  }
}
"#
    .to_string()
}

fn openclaw_plugin_content(bin: &str) -> String {
    let bin = js_string_literal(bin);
    format!(
        r#"import {{ spawnSync }} from "node:child_process";
import {{ definePluginEntry }} from "openclaw/plugin-sdk/plugin-entry";

const GWT_HOOK_BIN = process.env.GWT_BIN_PATH || {bin};

// Turns of subagents, and the ones OpenClaw starts by itself, are not the user's.
const isUsersTurn = (ctx = {{}}) =>
  !String(ctx.sessionKey ?? "").includes(":subagent:") && (ctx.trigger ?? "user") === "user";

function dispatch(nativeEvent, event = {{}}, ctx = {{}}, extra = {{}}) {{
  const payload = {{
    provider: "openclaw",
    native_event: nativeEvent,
    tool_name: event.toolName ?? event.tool_name,
    tool_input: event.params ?? event.args ?? event.toolInput ?? event.tool_input ?? {{}},
    session_id: event.sessionId ?? event.session_id ?? ctx.sessionId ?? ctx.sessionKey,
    cwd: event.cwd ?? ctx.cwd ?? ctx.workspaceDir ?? ctx.workspaceRoot,
    ...extra,
  }};
  const result = spawnSync(
    GWT_HOOK_BIN,
    ["hook", "provider-event", "openclaw", nativeEvent],
    {{
      input: JSON.stringify(payload),
      encoding: "utf8",
      stdio: ["pipe", "pipe", "ignore"],
    }},
  );
  try {{
    return result.stdout ? JSON.parse(result.stdout) : {{}};
  }} catch {{
    return {{}};
  }}
}}

function blockResult(result) {{
  const reason = result.hookSpecificOutput?.permissionDecisionReason ?? result.reason;
  if (!reason) return undefined;
  return {{ block: true, blockReason: reason }};
}}

function promptContextResult(result) {{
  const text = result.hookSpecificOutput?.additionalContext ?? result.context;
  if (!text) return undefined;
  return {{ prependContext: text }};
}}

export default definePluginEntry({{
  id: "gwt-hook-bridge",
  name: "gwt Hook Bridge",
  description: "Routes OpenClaw hook events into gwtd.",
  register(api) {{
    api.on("session_start", async (event, ctx) => {{
      if (isUsersTurn(ctx)) dispatch("session_start", event, ctx);
    }});
    // What gwt asked a session to go on with. The pass it starts builds a prompt too.
    const continued = new Map();
    const sessionOf = (event, ctx) => event?.sessionId ?? ctx?.sessionId ?? ctx?.sessionKey;
    api.on("before_prompt_build", async (event, ctx) => {{
      if (!isUsersTurn(ctx)) return undefined;
      const prompt = event?.currentUserMessage ?? event?.prompt ?? "";
      const reason = continued.get(sessionOf(event, ctx));
      if (reason && String(event?.prompt ?? "").includes(reason)) return undefined;
      continued.delete(sessionOf(event, ctx));
      return promptContextResult(dispatch("before_prompt_build", {{}}, ctx, {{ prompt }}));
    }});
    api.on("before_agent_finalize", async (event, ctx) => {{
      if (!isUsersTurn(ctx)) return undefined;
      const session = sessionOf(event, ctx);
      const result = dispatch("before_agent_finalize", {{}}, ctx, {{
        session_id: session,
        last_assistant_message: event?.lastAssistantMessage,
        stop_hook_active: Boolean(event?.stopHookActive) || continued.has(session),
      }});
      if (result.decision !== "block" || !result.reason) return undefined;
      continued.set(session, result.reason);
      return {{
        action: "revise",
        reason: result.reason,
        retry: {{ instruction: result.reason, idempotencyKey: `gwt:${{result.reason}}`, maxAttempts: 10 }},
      }};
    }});
    // A turn that failed or was stopped never gets to its final answer.
    api.on("agent_end", async (event, ctx) => {{
      if (event?.success === false && isUsersTurn(ctx)) dispatch("agent_end", {{}}, ctx);
    }});
    api.on("before_tool_call", async (event, ctx) => blockResult(dispatch("before_tool_call", event, ctx)));
    api.on("after_tool_call", async (event, ctx) => dispatch("after_tool_call", event, ctx));
    api.on("session_end", async (event, ctx) => {{
      if (isUsersTurn(ctx)) dispatch("session_end", event, ctx);
    }});
  }},
}});
"#
    )
}

#[cfg(test)]
mod runtime_resolution_tests {
    use super::*;
    use gwt_core::process::hidden_command;
    #[cfg(unix)]
    use std::process::Stdio;

    const FALLBACK: &str = "/Applications/GWT.app/Contents/MacOS/gwtd";

    #[test]
    fn javascript_provider_bridges_resolve_runtime_override_before_fallback() {
        for content in [
            opencode_plugin_content(FALLBACK),
            openclaw_plugin_content(FALLBACK),
        ] {
            assert!(
                content.contains(
                    "const GWT_HOOK_BIN = process.env.GWT_BIN_PATH || \"/Applications/GWT.app/Contents/MacOS/gwtd\";"
                ),
                "provider bridge must resolve GWT_BIN_PATH first: {content}"
            );
        }
    }

    #[test]
    fn hermes_bridge_resolves_runtime_override_before_fallback() {
        let content = hermes_hook_script_content(FALLBACK);

        assert!(
            content.contains("gwt_bin=\"${GWT_BIN_PATH:-}\""),
            "Hermes bridge must resolve GWT_BIN_PATH first: {content}"
        );
        assert!(content.contains("gwt_bin='/Applications/GWT.app/Contents/MacOS/gwtd'"));
        assert!(content.contains("\"$gwt_bin\" hook provider-event"));
        assert!(
            !content.contains("gwt-self-improvement-stop"),
            "the retired self-improvement Stop hook must not be generated: {content}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn hermes_bridge_fails_open_when_binary_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("gwt-hook.sh");
        fs::write(
            &script,
            hermes_hook_script_content("/definitely/missing/gwtd"),
        )
        .unwrap();

        let status = hidden_command("sh")
            .arg(&script)
            .arg("on_session_start")
            .env_remove("GWT_BIN_PATH")
            .stdin(Stdio::null())
            .status()
            .unwrap();

        assert!(status.success());
    }

    #[cfg(unix)]
    #[test]
    fn hermes_bridge_invokes_brace_paths_for_runtime_and_fallback() {
        use std::os::unix::fs::PermissionsExt;

        fn write_hook_bin(path: &Path, marker: &str) {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, format!("#!/bin/sh\nprintf '%s' '{marker}'\n")).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }

        let dir = tempfile::tempdir().unwrap();
        let runtime_bin = dir.path().join("runtime}").join("gwtd");
        let fallback_bin = dir.path().join("fallback}").join("gwtd");
        write_hook_bin(&runtime_bin, "runtime");
        write_hook_bin(&fallback_bin, "fallback");

        let script = dir.path().join("gwt-hook.sh");
        fs::write(
            &script,
            hermes_hook_script_content(&fallback_bin.to_string_lossy()),
        )
        .unwrap();

        let runtime = hidden_command("sh")
            .arg(&script)
            .arg("on_session_start")
            .env("GWT_BIN_PATH", &runtime_bin)
            .stdin(Stdio::null())
            .output()
            .expect("run runtime-selected Hermes hook");
        assert!(runtime.status.success());
        assert_eq!(String::from_utf8_lossy(&runtime.stdout).trim(), "runtime");

        let fallback = hidden_command("sh")
            .arg(&script)
            .arg("on_session_start")
            .env_remove("GWT_BIN_PATH")
            .stdin(Stdio::null())
            .output()
            .expect("run fallback-selected Hermes hook");
        assert!(fallback.status.success());
        assert_eq!(String::from_utf8_lossy(&fallback.stdout).trim(), "fallback");
    }

    #[test]
    fn opencode_bridge_fails_open_when_binary_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("gwt-hooks.mjs");
        let mut content = opencode_plugin_content("/definitely/missing/gwtd");
        content.push_str(
            "\nconst hooks = await GwtHooks({});\nawait hooks['tool.execute.before']({}, {});\n",
        );
        fs::write(&script, content).unwrap();

        let status = hidden_command("node")
            .arg(&script)
            .env_remove("GWT_BIN_PATH")
            .status()
            .expect("run OpenCode bridge");

        assert!(status.success());
    }
}

#[cfg(all(test, unix))]
mod turn_tests {
    use super::*;
    use gwt_core::process::hidden_command;
    use std::os::unix::fs::PermissionsExt;

    /// Run a bridge under node against a gwtd that writes down what it gets
    /// and answers from `answers/<native event>`.
    fn run(plugin: &str, answers: &[(&str, &str)], script: &str) -> (Vec<Value>, Value) {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("gwtd");
        fs::write(
            &bin,
            format!(
                "#!/bin/sh\ncd '{}'\ncat >> seen\necho >> seen\ncat \"answers/$4\" 2>/dev/null\nexit 0\n",
                dir.path().display()
            ),
        )
        .unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        fs::create_dir(dir.path().join("answers")).unwrap();
        for (event, answer) in answers {
            fs::write(dir.path().join("answers").join(event), answer).unwrap();
        }
        let module = dir.path().join("bridge.mjs");
        fs::write(&module, format!("{plugin}\n{script}")).unwrap();
        let output = hidden_command("node")
            .arg(&module)
            .env("GWT_BIN_PATH", &bin)
            .output()
            .expect("run the bridge");
        assert!(output.status.success(), "{output:?}");
        let seen = fs::read_to_string(dir.path().join("seen")).unwrap_or_default();
        (
            seen.lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect(),
            serde_json::from_slice(&output.stdout).unwrap_or_default(),
        )
    }

    #[test]
    fn hermes_hands_over_the_first_prompt_and_goes_on_when_gwt_asks() {
        let dir = tempfile::tempdir().unwrap();
        generate_hermes_hooks_with_source(dir.path(), None).unwrap();
        let bin = dir.path().join("gwtd");
        fs::write(
            &bin,
            format!(
                "#!/bin/sh\ncd '{}'\ncat >> seen\necho >> seen\n[ \"$4\" = post_llm_call ] && echo '{BLOCK}'\nexit 0\n",
                dir.path().display()
            ),
        )
        .unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        let plugin = fs::read_to_string(dir.path().join(HERMES_PLUGIN_PATH)).unwrap();
        assert!(plugin.contains("time.sleep(1)"));
        let script = dir.path().join("run.py");
        fs::write(
            &script,
            plugin.replace("time.sleep(1)", "time.sleep(0.001)")
                + r#"
import queue

class Context:
    def __init__(self):
        self.hooks, self.said, self.listening = {}, queue.Queue(), False

    def register_hook(self, name, hook):
        self.hooks[name] = hook

    def inject_message(self, text):
        if self.listening:
            self.said.put(text)
        self.listening = True
        return not self.said.empty()

ctx = Context()
register(ctx)
said = [ctx.said.get(timeout=30)]
end, close = ctx.hooks["post_llm_call"], ctx.hooks["on_session_end"]
end(session_id="s", assistant_response="Fixed.", platform="cli")
close(session_id="s", completed=True, interrupted=False, platform="cli")
said.append(ctx.said.get(timeout=30))
end(session_id="child", assistant_response="Found.", platform="subagent")
end(session_id="s", assistant_response="Reported.", platform="cli")
said.append(ctx.said.get(timeout=30))
close(session_id="s", completed=False, interrupted=True, platform="cli")
print(json.dumps({"said": said, "inherited": "GWT_INITIAL_PROMPT" in os.environ}))
"#,
        )
        .unwrap();
        let output = hidden_command("python3")
            .arg("-I")
            .arg(&script)
            .env("GWT_BIN_PATH", &bin)
            .env("GWT_INITIAL_PROMPT", "Fix it")
            .output()
            .expect("run the plugin");
        assert!(output.status.success(), "{output:?}");
        let out: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            out,
            json!({
                "said": ["Fix it", "[gwt] Report first", "[gwt] Report first"],
                "inherited": false,
            })
        );
        let seen: Vec<Value> = fs::read_to_string(dir.path().join("seen"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let told: Vec<_> = seen
            .iter()
            .map(|payload| {
                (
                    payload["hook_event_name"].as_str().unwrap(),
                    payload["extra"]["assistant_response"].as_str(),
                    payload["stop_hook_active"].as_bool().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            told,
            [
                ("post_llm_call", Some("Fixed."), false),
                ("post_llm_call", Some("Reported."), true),
                ("on_session_end", None, true),
            ]
        );
    }

    #[test]
    fn hermes_keeps_the_plugins_the_user_enabled() {
        let home = tempfile::tempdir().unwrap();
        fs::write(
            home.path().join("config.yaml"),
            "model: m\nplugins:\n  enabled: [mine]\n  disabled: [gwt-hook-bridge, other]\n",
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        generate_hermes_hooks_with_source(dir.path(), Some(home.path())).unwrap();
        let config = fs::read_to_string(dir.path().join(HERMES_CONFIG_PATH)).unwrap();
        let config: Value = serde_yaml::from_str(&config).unwrap();
        assert_eq!(
            config["plugins"],
            json!({"enabled": ["mine", "gwt-hook-bridge"], "disabled": ["other"]})
        );
        assert_eq!(config["model"], "m");
    }

    fn events(seen: &[Value]) -> Vec<&str> {
        seen.iter()
            .map(|payload| payload["native_event"].as_str().unwrap())
            .collect()
    }

    const CONTEXT: &str = r#"{"hookSpecificOutput":{"additionalContext":"Know this"}}"#;
    const BLOCK: &str = r#"{"decision":"block","reason":"Report first"}"#;

    #[test]
    fn opencode_reports_turns_and_goes_on_when_gwt_asks() {
        let (seen, out) = run(
            &opencode_plugin_content("/missing/gwtd"),
            &[("chat.message", CONTEXT), ("session.idle", BLOCK)],
            r#"
const sent = [];
let error;
const client = { session: {
  messages: async () => ({ data: [
    { info: { role: "user" }, parts: [{ type: "text", text: "Fix it" }] },
    { info: { role: "assistant", error }, parts: [{ type: "text", text: "Fixed." }] },
  ] }),
  promptAsync: async (request) => { sent.push(request); },
} };
const hooks = await GwtHooks({ client, directory: "/repo" });
const event = (type, properties) => hooks.event({ event: { type, properties } });
const say = async (sessionID, text) => {
  const output = { parts: [{ id: "prt_1", sessionID, messageID: "msg_1", type: "text", text }] };
  await hooks["chat.message"]({ sessionID }, output);
  return output.parts;
};
await event("session.created", { info: { id: "main" } });
await event("session.created", { info: { id: "helper", parentID: "main" } });
const parts = await say("main", "Fix it");
await say("helper", "Look around");
await event("session.idle", { sessionID: "helper" });
await event("session.idle", { sessionID: "main" });
await say("main", "Report first");
error = { name: "MessageAbortedError" };
await event("session.idle", { sessionID: "main" });
await event("session.compacted", { sessionID: "main" });
await say("resumed", "Hello");
console.log(JSON.stringify({ parts, sent }));
"#,
        );
        assert_eq!(
            events(&seen),
            [
                "session.created",
                "chat.message",
                "session.idle",
                "session.idle",
                "session.compacted",
                "session.created",
                "chat.message",
            ],
            "subagents and gwt's own words are not the user's turns"
        );
        assert_eq!(seen[0]["session_id"], "main");
        assert_eq!(seen[0]["cwd"], "/repo");
        assert_eq!(seen[1]["prompt"], "Fix it");
        assert_eq!(seen[2]["last_assistant_message"], "Fixed.");
        assert_eq!(seen[2]["stop_hook_active"], false);
        assert_eq!(seen[3]["stop_hook_active"], true);
        assert_eq!(out["parts"][1]["text"], "Know this");
        assert_eq!(out["parts"][1]["synthetic"], true);
        assert_eq!(out["parts"][1]["messageID"], "msg_1");
        let sent = out["sent"].as_array().unwrap();
        assert_eq!(sent.len(), 1, "a turn the user stopped stays stopped");
        assert_eq!(sent[0]["path"]["id"], "main");
        assert_eq!(sent[0]["body"]["parts"][0]["text"], "Report first");
    }

    #[test]
    fn openclaw_reports_turns_and_goes_on_when_gwt_asks() {
        let plugin = openclaw_plugin_content("/missing/gwtd").replace(
            r#"import { definePluginEntry } from "openclaw/plugin-sdk/plugin-entry";"#,
            "const definePluginEntry = (entry) => { globalThis.entry = entry; return entry; };",
        );
        let (seen, out) = run(
            &plugin,
            &[
                ("before_prompt_build", CONTEXT),
                ("before_agent_finalize", BLOCK),
            ],
            r#"
const on = {};
globalThis.entry.register({ on: (name, handler) => { on[name] = handler; } });
const ctx = { sessionId: "main", sessionKey: "agent:main:main", trigger: "user", workspaceDir: "/repo" };
const helper = { ...ctx, sessionId: "helper", sessionKey: "agent:main:subagent:1" };
await on.session_start({ sessionId: "main" }, ctx);
const prompt = await on.before_prompt_build({ prompt: "Fix it", currentUserMessage: "Fix it" }, ctx);
await on.before_prompt_build({ prompt: "Look around" }, helper);
await on.before_prompt_build({ prompt: "Check in" }, { ...ctx, trigger: "heartbeat" });
await on.before_agent_finalize({ sessionId: "helper", lastAssistantMessage: "Seen" }, helper);
const final = await on.before_agent_finalize({ sessionId: "main", lastAssistantMessage: "Fixed." }, ctx);
await on.before_prompt_build({ prompt: "Fix it. Report first" }, ctx);
await on.agent_end({ success: true, messages: [] }, ctx);
await on.agent_end({ success: false, messages: [] }, ctx);
console.log(JSON.stringify({ prompt, final }));
"#,
        );
        assert_eq!(
            events(&seen),
            [
                "session_start",
                "before_prompt_build",
                "before_agent_finalize",
                "agent_end",
            ]
        );
        assert_eq!(seen[1]["prompt"], "Fix it");
        assert_eq!(seen[1]["session_id"], "main");
        assert_eq!(seen[1]["cwd"], "/repo");
        assert_eq!(seen[2]["last_assistant_message"], "Fixed.");
        assert_eq!(out["prompt"]["prependContext"], "Know this");
        assert_eq!(out["final"]["action"], "revise");
        assert_eq!(out["final"]["retry"]["instruction"], "Report first");
    }
}

#[cfg(test)]
mod hermes_tests {
    use super::*;
    use std::fs;

    fn write_file(path: &Path, content: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    #[test]
    fn bridges_env_and_auth_via_symlink_when_present() {
        let wt = tempfile::tempdir().unwrap();
        let src = tempfile::tempdir().unwrap();
        write_file(&src.path().join(".env"), "HERMES_API_KEY=secret\n");
        write_file(&src.path().join("auth.json"), "{\"nous\":\"tok\"}\n");

        generate_hermes_hooks_with_source(wt.path(), Some(src.path())).unwrap();

        let dest = wt.path().join(".gwt/hermes");
        let env_link = dest.join(".env");
        let auth_link = dest.join("auth.json");
        assert!(env_link.exists(), ".env must be bridged");
        assert!(auth_link.exists(), "auth.json must be bridged");
        assert_eq!(
            fs::read_to_string(&env_link).unwrap(),
            "HERMES_API_KEY=secret\n"
        );
        #[cfg(unix)]
        {
            assert!(fs::symlink_metadata(&env_link)
                .unwrap()
                .file_type()
                .is_symlink());
            assert!(fs::symlink_metadata(&auth_link)
                .unwrap()
                .file_type()
                .is_symlink());
        }
        generate_hermes_hooks_with_source(wt.path(), Some(src.path())).unwrap();
        assert_eq!(
            fs::read_to_string(&env_link).unwrap(),
            "HERMES_API_KEY=secret\n"
        );
        assert_eq!(
            fs::read_to_string(src.path().join("auth.json")).unwrap(),
            "{\"nous\":\"tok\"}\n"
        );
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn hermes_credential_bridge_rejects_symlink_mutation() {
        let root = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let external = tempfile::tempdir().unwrap();
        write_file(&source.path().join(".env"), "source credential");
        let sentinel = external.path().join(".env");
        fs::write(&sentinel, "sentinel").unwrap();
        let target = root.path().join("hermes");
        #[cfg(unix)]
        std::os::unix::fs::symlink(external.path(), &target).unwrap();
        #[cfg(windows)]
        {
            let output = gwt_core::process::hidden_command("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(target.components().collect::<PathBuf>())
                .arg(external.path().components().collect::<PathBuf>())
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
        }

        let error = bridge_hermes_credentials(source.path(), &target).unwrap_err();
        assert!(error.to_string().contains("write"), "{error}");
        assert!(
            error.to_string().contains(&target.display().to_string()),
            "{error}"
        );
        assert_eq!(fs::read_to_string(sentinel).unwrap(), "sentinel");
    }

    #[test]
    fn skips_missing_credentials_when_source_unconfigured() {
        let wt = tempfile::tempdir().unwrap();
        let src = tempfile::tempdir().unwrap();

        generate_hermes_hooks_with_source(wt.path(), Some(src.path())).unwrap();

        let dest = wt.path().join(".gwt/hermes");
        assert!(!dest.join(".env").exists());
        assert!(!dest.join("auth.json").exists());
        assert!(dest.join("config.yaml").exists());
    }

    #[test]
    fn merges_user_model_with_gwt_hooks_without_touching_source() {
        let wt = tempfile::tempdir().unwrap();
        let src = tempfile::tempdir().unwrap();
        let src_config = src.path().join("config.yaml");
        let original = "model: openrouter/anthropic/claude-sonnet-4\nterminal:\n  backend: pty\n";
        write_file(&src_config, original);

        generate_hermes_hooks_with_source(wt.path(), Some(src.path())).unwrap();

        let dest_config = fs::read_to_string(wt.path().join(".gwt/hermes/config.yaml")).unwrap();
        assert!(dest_config.contains("model:"));
        assert!(dest_config.contains("openrouter/anthropic/claude-sonnet-4"));
        assert!(dest_config.contains("hooks_auto_accept: true"));
        assert!(dest_config.contains("on_session_start"));
        // The user's global config must never be mutated by the merge.
        assert_eq!(fs::read_to_string(&src_config).unwrap(), original);
    }

    #[test]
    fn merge_is_idempotent_and_migrates_old_hooks_only_config() {
        let wt = tempfile::tempdir().unwrap();
        let src = tempfile::tempdir().unwrap();
        write_file(&src.path().join(".env"), "K=v\n");
        write_file(&src.path().join("config.yaml"), "model: nous/hermes-4\n");

        // Simulate a pre-existing hooks-only dest config (older gwt output).
        let dest_config = wt.path().join(".gwt/hermes/config.yaml");
        write_file(
            &dest_config,
            "hooks:\n  on_session_start: []\nhooks_auto_accept: true\n",
        );

        generate_hermes_hooks_with_source(wt.path(), Some(src.path())).unwrap();
        let first = fs::read_to_string(&dest_config).unwrap();
        assert!(first.contains("model: nous/hermes-4"));
        assert!(first.contains("on_session_start"));

        generate_hermes_hooks_with_source(wt.path(), Some(src.path())).unwrap();
        let second = fs::read_to_string(&dest_config).unwrap();
        assert_eq!(first, second, "merge must be byte-identical on refresh");
        assert!(wt.path().join(".gwt/hermes/.env").exists());
    }

    #[test]
    fn provider_choices_reads_model_provider_then_providers_keys() {
        let src = tempfile::tempdir().unwrap();
        fs::write(
            src.path().join("config.yaml"),
            "model:\n  provider: zai\n  default: glm-5.2\nproviders:\n  ollama-launch:\n    base_url: http://x\n  myvault:\n    base_url: http://y\n",
        )
        .unwrap();

        let choices = hermes_provider_choices(src.path());
        // The currently-selected provider comes first, then user-defined keys.
        assert_eq!(choices.first().map(String::as_str), Some("zai"));
        assert!(choices.iter().any(|p| p == "ollama-launch"));
        assert!(choices.iter().any(|p| p == "myvault"));
    }

    #[test]
    fn provider_choices_empty_without_config() {
        let src = tempfile::tempdir().unwrap();
        assert!(hermes_provider_choices(src.path()).is_empty());
    }

    // Issue #3863: launch choices (models / profiles / toolsets / skills)
    // are enumerated from the user's real config, mirroring the provider
    // picker. Absent / unparseable config degrades to empty choices.
    const LAUNCH_CHOICES_CONFIG: &str = "\
model:
  provider: zai
  default: glm-5.2
providers:
  ollama-launch:
    api: http://127.0.0.1:11434/v1
    models:
    - qwen3.5
    - gemma4:latest
  myvault:
    base_url: http://y
toolsets:
- hermes-cli
- web
agent:
  disabled_toolsets:
  - spotify
  personalities:
    concise: You are concise.
    pirate: Arrr.
platform_toolsets:
  cli:
  - browser
  - terminal
  - web
  discord:
  - hermes-discord
known_plugin_toolsets:
  cli:
  - spotify
";

    #[test]
    fn launch_choices_models_are_grouped_per_provider_with_config_default_first() {
        let src = tempfile::tempdir().unwrap();
        write_file(&src.path().join("config.yaml"), LAUNCH_CHOICES_CONFIG);

        let choices = hermes_launch_choices(src.path());
        assert_eq!(choices.providers, vec!["zai", "ollama-launch", "myvault"]);
        assert_eq!(choices.default_provider.as_deref(), Some("zai"));
        // The selected provider's `model.default` is its only known model
        // when it has no `providers.<id>.models` entry.
        assert_eq!(choices.models_for("zai"), vec!["glm-5.2"]);
        assert_eq!(
            choices.models_for("ollama-launch"),
            vec!["qwen3.5", "gemma4:latest"]
        );
        assert!(choices.models_for("myvault").is_empty());
        assert!(choices.models_for("unknown").is_empty());
        // Blank provider means "use config default" → the default provider's models.
        assert_eq!(choices.models_for(""), vec!["glm-5.2"]);
    }

    #[test]
    fn launch_choices_profiles_come_from_agent_personalities() {
        let src = tempfile::tempdir().unwrap();
        write_file(&src.path().join("config.yaml"), LAUNCH_CHOICES_CONFIG);

        let choices = hermes_launch_choices(src.path());
        assert_eq!(choices.profiles, vec!["concise", "pirate"]);
    }

    #[test]
    fn launch_choices_toolsets_union_cli_platform_enabled_and_disabled_sets() {
        let src = tempfile::tempdir().unwrap();
        write_file(&src.path().join("config.yaml"), LAUNCH_CHOICES_CONFIG);

        let choices = hermes_launch_choices(src.path());
        // Sorted, deduped union of platform_toolsets.cli, known_plugin_toolsets.cli,
        // top-level toolsets and agent.disabled_toolsets. Non-cli platforms are
        // not launch candidates.
        assert_eq!(
            choices.toolsets,
            vec!["browser", "hermes-cli", "spotify", "terminal", "web"]
        );
    }

    #[test]
    fn launch_choices_skills_are_skill_md_directories_under_skills() {
        let src = tempfile::tempdir().unwrap();
        write_file(&src.path().join("config.yaml"), LAUNCH_CHOICES_CONFIG);
        write_file(&src.path().join("skills/github/SKILL.md"), "# gh\n");
        write_file(
            &src.path().join("skills/creative/pixel-art/SKILL.md"),
            "# px\n",
        );
        write_file(
            &src.path().join("skills/creative/ascii-art/SKILL.md"),
            "# ascii\n",
        );
        // Not a skill: no SKILL.md.
        write_file(&src.path().join("skills/creative/notes.txt"), "x\n");

        let choices = hermes_launch_choices(src.path());
        assert_eq!(choices.skills, vec!["ascii-art", "github", "pixel-art"]);
    }

    #[test]
    fn launch_choices_are_empty_without_config_or_with_invalid_yaml() {
        let src = tempfile::tempdir().unwrap();
        assert_eq!(
            hermes_launch_choices(src.path()),
            HermesLaunchChoices::default()
        );

        write_file(&src.path().join("config.yaml"), "model: [unclosed\n");
        let choices = hermes_launch_choices(src.path());
        assert!(choices.providers.is_empty());
        assert!(choices.profiles.is_empty());
        assert!(choices.toolsets.is_empty());
        assert!(choices.models_for("").is_empty());
    }

    #[test]
    fn none_source_writes_hooks_only_config() {
        let wt = tempfile::tempdir().unwrap();

        generate_hermes_hooks_with_source(wt.path(), None).unwrap();

        let dest = wt.path().join(".gwt/hermes");
        assert!(dest.join("config.yaml").exists());
        assert!(!dest.join(".env").exists());
        let config = fs::read_to_string(dest.join("config.yaml")).unwrap();
        assert!(config.contains("hooks_auto_accept: true"));
    }
}

#[cfg(test)]
mod opencode_tests {
    use super::*;
    use std::fs;

    #[test]
    fn is_configured_false_when_auth_absent() {
        let data_home = tempfile::tempdir().unwrap();
        assert!(!opencode_is_configured(data_home.path()));
    }

    #[test]
    fn is_configured_false_when_auth_is_empty_object() {
        let data_home = tempfile::tempdir().unwrap();
        fs::write(data_home.path().join("auth.json"), "{}").unwrap();
        assert!(!opencode_is_configured(data_home.path()));
    }

    #[test]
    fn is_configured_true_with_at_least_one_credential() {
        let data_home = tempfile::tempdir().unwrap();
        fs::write(
            data_home.path().join("auth.json"),
            "{\"anthropic\":{\"type\":\"api\",\"key\":\"sk-x\"}}",
        )
        .unwrap();
        assert!(opencode_is_configured(data_home.path()));
    }
}
