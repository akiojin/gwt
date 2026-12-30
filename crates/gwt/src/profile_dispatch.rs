use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
};

use gwt_config::{Profile, Settings};

use crate::protocol::{ProfileEntryView, ProfileEnvEntryView, ProfileSnapshotView};

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ProfileServiceError {
    #[error("storage error: {0}")]
    Storage(String),
    #[error("duplicate entry: {0}")]
    Duplicate(String),
    #[error("invalid input: {0}")]
    InvalidInput(String),
    #[error("profile not found: {0}")]
    NotFound(String),
}

impl From<gwt_config::ConfigError> for ProfileServiceError {
    fn from(value: gwt_config::ConfigError) -> Self {
        Self::Storage(value.to_string())
    }
}

pub fn config_path() -> Result<PathBuf, ProfileServiceError> {
    Settings::global_config_path().ok_or_else(|| {
        ProfileServiceError::Storage(
            "unable to resolve home directory (`~/.gwt/config.toml`); set HOME/USERPROFILE before managing profiles"
                .to_string(),
        )
    })
}

pub fn migrate_environment_assignments<'a>(
    path: &Path,
    registered_projects: impl IntoIterator<Item = &'a Path>,
) -> Result<(), ProfileServiceError> {
    if load_settings_or_default(path)?
        .profiles
        .project_environments
        .is_some()
    {
        return Ok(());
    }
    let keys: Vec<_> = registered_projects
        .into_iter()
        .map(|root| gwt_core::paths::project_scope_hash(root).to_string())
        .collect();
    if keys.is_empty() {
        return Ok(());
    }
    Settings::update_project_environment_assignments(path, |profiles| {
        profiles.migrate_environment_assignments(keys.iter().map(String::as_str));
        Ok(())
    })?;
    Ok(())
}

pub fn register_environment_project(path: &Path, root: &Path) -> Result<(), ProfileServiceError> {
    let key = gwt_core::paths::project_scope_hash(root).to_string();
    let settings = load_settings_or_default(path)?;
    if settings
        .profiles
        .project_environments
        .as_ref()
        .is_some_and(|assignments| assignments.contains_key(&key))
    {
        return Ok(());
    }
    Settings::update_project_environment_assignments(path, |profiles| {
        profiles.migrate_environment_assignments([]);
        profiles.register_environment_project(&key);
        Ok(())
    })?;
    Ok(())
}

pub fn project_environment_set(
    root: &Path,
    change: Option<Option<String>>,
) -> crate::protocol::BackendEvent {
    let key = gwt_core::paths::project_scope_hash(root).to_string();
    let result = config_path().and_then(|path| {
        let error = change.and_then(|name| {
            Settings::update_project_environment_assignments(&path, |profiles| {
                profiles
                    .assign_environment(&key, name.as_deref())
                    .map_err(|reason| gwt_config::ConfigError::ValidationError { reason })
            })
            .err()
        });
        let mut settings = load_settings_or_default(&path)?;
        settings.profiles.normalize_active_profile();
        Ok((settings, error))
    });
    let (names, assigned, error) = match result {
        Ok((settings, error)) => (
            settings
                .profiles
                .profiles
                .iter()
                .map(|profile| profile.name.clone())
                .collect(),
            settings
                .profiles
                .environment_profile(Some(&key))
                .map(|profile| profile.name.clone()),
            error.map(|error| error.to_string()),
        ),
        Err(error) => (Vec::new(), None, Some(error.to_string())),
    };
    crate::protocol::BackendEvent::ProjectEnvironmentSet {
        project_root: root.to_string_lossy().into_owned(),
        names,
        assigned,
        error,
    }
}

pub fn load_snapshot(
    selected_profile: Option<&str>,
) -> Result<ProfileSnapshotView, ProfileServiceError> {
    let path = config_path()?;
    load_snapshot_at(&path, selected_profile, &BTreeMap::new())
}

/// `project_names` holds the name of each project gwt lists, by project key.
pub fn load_snapshot_at(
    path: &Path,
    selected_profile: Option<&str>,
    project_names: &BTreeMap<String, String>,
) -> Result<ProfileSnapshotView, ProfileServiceError> {
    let mut settings = load_settings_or_default(path)?;
    let mut snapshot = snapshot_from_settings(&mut settings, selected_profile, std::env::vars())?;
    for entry in &mut snapshot.profiles {
        entry.assigned_projects = settings
            .profiles
            .project_environments
            .iter()
            .flatten()
            .filter(|(_, name)| **name == entry.name)
            .filter_map(|(key, _)| project_names.get(key).cloned())
            .collect();
        entry.assigned_projects.sort();
    }
    Ok(snapshot)
}

/// The sets by name, without any variable of theirs or of this machine.
pub fn environment_set_names_at(path: &Path) -> Result<ProfileSnapshotView, ProfileServiceError> {
    let mut settings = load_settings_or_default(path)?;
    let mut snapshot = snapshot_from_settings(&mut settings, None, std::iter::empty())?;
    snapshot.merged_preview.clear();
    for profile in &mut snapshot.profiles {
        profile.env_vars.clear();
        profile.disabled_env.clear();
    }
    Ok(snapshot)
}

/// Whether the machine's default can become `name`, or `name` can be deleted.
pub fn check_change(name: &str, delete: bool) -> Result<(), ProfileServiceError> {
    let settings = load_settings_or_default(&config_path()?)?;
    if delete {
        deletable(&settings, name)
    } else {
        known(&settings, name)
    }
}

fn known(settings: &Settings, name: &str) -> Result<(), ProfileServiceError> {
    if name == "default" || settings.profiles.get(name).is_some() {
        Ok(())
    } else {
        Err(ProfileServiceError::NotFound(name.to_string()))
    }
}

fn deletable(settings: &Settings, name: &str) -> Result<(), ProfileServiceError> {
    if name == "default" {
        return Err(ProfileServiceError::InvalidInput(
            "default profile cannot be deleted".to_string(),
        ));
    }
    if settings.profiles.project_environments.is_some()
        && settings.profiles.active.as_deref() == Some(name)
    {
        return Err(ProfileServiceError::InvalidInput(
            "Choose another device default before deleting this environment variable set."
                .to_string(),
        ));
    }
    known(settings, name)
}

pub fn create_profile(name: &str) -> Result<(), ProfileServiceError> {
    let path = config_path()?;
    create_profile_at(&path, name)
}

pub fn create_profile_at(path: &Path, name: &str) -> Result<(), ProfileServiceError> {
    Settings::try_update_at_path(path, |settings| {
        let name = require_non_empty("profile name", name)?;
        if settings
            .profiles
            .profiles
            .iter()
            .any(|profile| profile.name == name)
        {
            return Err(ProfileServiceError::Duplicate(name.to_string()));
        }
        settings
            .profiles
            .add(Profile::new(name))
            .map_err(ProfileServiceError::InvalidInput)?;
        Ok(())
    })
}

pub fn switch_active_profile(name: &str) -> Result<(), ProfileServiceError> {
    let path = config_path()?;
    switch_active_profile_at(&path, name)
}

pub fn switch_active_profile_at(path: &Path, name: &str) -> Result<(), ProfileServiceError> {
    Settings::try_update_at_path(path, |settings| {
        let name = require_non_empty("profile name", name)?;
        if settings
            .profiles
            .profiles
            .iter()
            .all(|profile| profile.name != name)
        {
            return Err(ProfileServiceError::NotFound(name.to_string()));
        }
        settings
            .profiles
            .switch(name)
            .map_err(ProfileServiceError::InvalidInput)?;
        Ok(())
    })
}

pub fn save_profile(
    current_name: &str,
    name: &str,
    description: &str,
    env_vars: &[ProfileEnvEntryView],
    disabled_env: &[String],
) -> Result<(), ProfileServiceError> {
    let path = config_path()?;
    save_profile_at(
        &path,
        current_name,
        name,
        description,
        env_vars,
        disabled_env,
    )
}

pub fn save_profile_at(
    path: &Path,
    current_name: &str,
    name: &str,
    description: &str,
    env_vars: &[ProfileEnvEntryView],
    disabled_env: &[String],
) -> Result<(), ProfileServiceError> {
    Settings::try_update_at_path(path, |settings| {
        let current_name = require_non_empty("profile name", current_name)?;
        if settings
            .profiles
            .profiles
            .iter()
            .all(|profile| profile.name != current_name)
        {
            return Err(ProfileServiceError::NotFound(current_name.to_string()));
        }

        let name = require_non_empty("profile name", name)?;
        if current_name == "default" && name != "default" {
            return Err(ProfileServiceError::InvalidInput(
                "default profile cannot be renamed".to_string(),
            ));
        }
        if current_name != name
            && settings
                .profiles
                .profiles
                .iter()
                .any(|profile| profile.name == name)
        {
            return Err(ProfileServiceError::Duplicate(name.to_string()));
        }

        let env_vars = normalize_env_vars(env_vars)?;
        let disabled_env = normalize_disabled_env(disabled_env)?;

        settings
            .profiles
            .update_profile(current_name, name, description.trim())
            .map_err(ProfileServiceError::InvalidInput)?;

        let Some(profile) = settings
            .profiles
            .profiles
            .iter_mut()
            .find(|profile| profile.name == name)
        else {
            return Err(ProfileServiceError::NotFound(name.to_string()));
        };
        profile.env_vars = env_vars;
        profile.disabled_env = disabled_env;

        Ok(())
    })
}

pub fn delete_profile(name: &str) -> Result<(), ProfileServiceError> {
    let path = config_path()?;
    delete_profile_at(&path, name)
}

pub fn delete_profile_at(path: &Path, name: &str) -> Result<(), ProfileServiceError> {
    Settings::try_update_at_path(path, |settings| {
        let name = require_non_empty("profile name", name)?;
        deletable(settings, name)?;
        settings
            .profiles
            .delete_profile(name)
            .map_err(ProfileServiceError::InvalidInput)?;
        Ok(())
    })
}

fn load_settings_or_default(path: &Path) -> Result<Settings, ProfileServiceError> {
    if path.exists() {
        Settings::load_from_path(path).map_err(ProfileServiceError::from)
    } else {
        Ok(Settings::default())
    }
}

fn require_non_empty<'a>(field: &str, value: &'a str) -> Result<&'a str, ProfileServiceError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        Err(ProfileServiceError::InvalidInput(format!(
            "{field} cannot be empty"
        )))
    } else {
        Ok(trimmed)
    }
}

fn normalize_env_vars(
    env_vars: &[ProfileEnvEntryView],
) -> Result<std::collections::HashMap<String, String>, ProfileServiceError> {
    let mut map = std::collections::HashMap::new();
    for entry in env_vars {
        let key = require_non_empty("environment variable key", &entry.key)?;
        if map.contains_key(key) {
            return Err(ProfileServiceError::Duplicate(key.to_string()));
        }
        map.insert(key.to_string(), entry.value.clone());
    }
    Ok(map)
}

fn normalize_disabled_env(disabled_env: &[String]) -> Result<Vec<String>, ProfileServiceError> {
    let mut seen = HashSet::new();
    let mut values = Vec::new();
    for entry in disabled_env {
        let key = require_non_empty("disabled environment variable key", entry)?;
        if !seen.insert(key.to_string()) {
            return Err(ProfileServiceError::Duplicate(key.to_string()));
        }
        values.push(key.to_string());
    }
    values.sort();
    Ok(values)
}

fn snapshot_from_settings<I>(
    settings: &mut Settings,
    selected_profile: Option<&str>,
    base_env: I,
) -> Result<ProfileSnapshotView, ProfileServiceError>
where
    I: IntoIterator<Item = (String, String)>,
{
    let active_profile = settings.profiles.normalize_active_profile().name;
    let selected_profile = selected_profile
        .filter(|name| settings.profiles.get(name).is_some())
        .unwrap_or(active_profile.as_str())
        .to_string();

    let Some(selected) = settings.profiles.get(&selected_profile) else {
        return Err(ProfileServiceError::NotFound(selected_profile));
    };

    let profiles = settings
        .profiles
        .profiles
        .iter()
        .map(|profile| ProfileEntryView {
            name: profile.name.clone(),
            description: profile.description.clone(),
            env_vars: sorted_env_entries(&profile.env_vars),
            disabled_env: sorted_disabled_env(&profile.disabled_env),
            is_default: profile.name == "default",
            is_active: profile.name == active_profile,
            assigned_project_count: settings.profiles.project_environments.as_ref().map_or(
                0,
                |assignments| {
                    assignments
                        .values()
                        .filter(|name| *name == &profile.name)
                        .count()
                },
            ),
            assigned_projects: Vec::new(),
        })
        .collect();

    let os_env = sorted_env_pairs(base_env);
    let merged_preview = selected
        .merged_env_pairs(
            os_env
                .iter()
                .map(|entry| (entry.key.clone(), entry.value.clone())),
        )
        .into_iter()
        .map(mask_preview_entry)
        .collect();

    Ok(ProfileSnapshotView {
        active_profile,
        selected_profile: selected.name.clone(),
        profiles,
        os_env,
        merged_preview,
    })
}

fn sorted_env_entries(
    env_vars: &std::collections::HashMap<String, String>,
) -> Vec<ProfileEnvEntryView> {
    env_vars
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect::<BTreeMap<_, _>>()
        .into_iter()
        .map(|(key, value)| ProfileEnvEntryView { key, value })
        .collect()
}

fn sorted_env_pairs<I>(env_vars: I) -> Vec<ProfileEnvEntryView>
where
    I: IntoIterator<Item = (String, String)>,
{
    env_vars
        .into_iter()
        .collect::<BTreeMap<_, _>>()
        .into_iter()
        .map(|(key, value)| ProfileEnvEntryView { key, value })
        .collect()
}

fn sorted_disabled_env(disabled_env: &[String]) -> Vec<String> {
    let mut values = disabled_env.to_vec();
    values.sort();
    values
}

fn mask_preview_entry((key, value): (String, String)) -> ProfileEnvEntryView {
    let value = if is_sensitive_env_key(&key) {
        "<redacted>".to_string()
    } else {
        value
    };
    ProfileEnvEntryView { key, value }
}

fn is_sensitive_env_key(key: &str) -> bool {
    let key = key.to_ascii_uppercase();
    key.starts_with("AWS_")
        || [
            "TOKEN",
            "SECRET",
            "PASSWORD",
            "PASS",
            "API_KEY",
            "APIKEY",
            "CREDENTIAL",
            "PRIVATE_KEY",
            "ACCESS_KEY",
        ]
        .iter()
        .any(|marker| key.contains(marker))
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::*;

    fn config_path(temp: &tempfile::TempDir) -> PathBuf {
        temp.path().join("config.toml")
    }

    #[test]
    fn load_snapshot_at_missing_file_returns_default_profile_snapshot() {
        let temp = tempdir().expect("tempdir");
        let snapshot = load_snapshot_at(&config_path(&temp), None, &BTreeMap::new())
            .expect("default snapshot");

        assert_eq!(snapshot.active_profile, "default");
        assert_eq!(snapshot.selected_profile, "default");
        assert_eq!(snapshot.profiles.len(), 1);
        assert!(snapshot.profiles[0].is_default);
        assert!(snapshot.profiles[0].is_active);
    }

    #[test]
    fn a_set_names_the_listed_projects_that_use_it_and_counts_the_others() {
        let temp = tempdir().expect("tempdir");
        let path = config_path(&temp);
        create_profile_at(&path, "review").expect("create set");
        Settings::update_project_environment_assignments(&path, |profiles| {
            profiles.migrate_environment_assignments([]);
            for (key, set) in [
                ("a", "review"),
                ("b", "review"),
                ("gone", "review"),
                ("c", "default"),
            ] {
                profiles.register_environment_project(key);
                profiles.assign_environment(key, Some(set)).expect("assign");
            }
            Ok(())
        })
        .expect("assignments");
        let names = [
            ("a", "Shop"),
            ("b", "Atelier"),
            ("c", "Site"),
            ("d", "Unassigned"),
        ]
        .map(|(key, name)| (key.to_string(), name.to_string()))
        .into();

        let snapshot = load_snapshot_at(&path, None, &names).expect("snapshot");

        let set = |name: &str| {
            let entry = snapshot.profiles.iter().find(|entry| entry.name == name);
            let entry = entry.expect("listed set");
            (
                entry.assigned_projects.join(", "),
                entry.assigned_project_count,
            )
        };
        assert_eq!(set("review"), ("Atelier, Shop".to_string(), 3));
        assert_eq!(set("default"), ("Site".to_string(), 1));
    }

    #[test]
    fn create_switch_and_save_profile_persists_metadata_and_preview_contract() {
        let temp = tempdir().expect("tempdir");
        let path = config_path(&temp);

        create_profile_at(&path, "dev").expect("create profile");
        switch_active_profile_at(&path, "dev").expect("switch active profile");
        save_profile_at(
            &path,
            "dev",
            "dev",
            "Repo development",
            &[
                ProfileEnvEntryView {
                    key: "API_KEY".to_string(),
                    value: "override".to_string(),
                },
                ProfileEnvEntryView {
                    key: "CI".to_string(),
                    value: "0".to_string(),
                },
            ],
            &["SECRET".to_string()],
        )
        .expect("save profile");

        let mut settings = load_settings_or_default(&path).expect("load settings");
        let snapshot = snapshot_from_settings(
            &mut settings,
            Some("dev"),
            [
                ("SECRET".to_string(), "hidden".to_string()),
                ("PATH".to_string(), "/bin".to_string()),
            ],
        )
        .expect("snapshot");

        assert_eq!(snapshot.active_profile, "dev");
        assert_eq!(snapshot.selected_profile, "dev");
        assert!(snapshot.profiles.iter().any(|profile| {
            profile.name == "dev"
                && profile.description == "Repo development"
                && profile.disabled_env == vec!["SECRET".to_string()]
                && profile.env_vars
                    == vec![
                        ProfileEnvEntryView {
                            key: "API_KEY".to_string(),
                            value: "override".to_string(),
                        },
                        ProfileEnvEntryView {
                            key: "CI".to_string(),
                            value: "0".to_string(),
                        },
                    ]
        }));
        assert!(snapshot
            .merged_preview
            .iter()
            .any(|entry| entry.key == "API_KEY" && entry.value == "<redacted>"));
        assert!(!snapshot
            .merged_preview
            .iter()
            .any(|entry| entry.key == "SECRET"));
        assert!(snapshot
            .merged_preview
            .iter()
            .any(|entry| entry.key == "PATH" && entry.value == "/bin"));
    }

    #[test]
    fn save_profile_at_rejects_duplicate_env_keys() {
        let temp = tempdir().expect("tempdir");
        let path = config_path(&temp);
        create_profile_at(&path, "dev").expect("create profile");

        let error = save_profile_at(
            &path,
            "dev",
            "dev",
            "",
            &[
                ProfileEnvEntryView {
                    key: "API_KEY".to_string(),
                    value: "first".to_string(),
                },
                ProfileEnvEntryView {
                    key: "API_KEY".to_string(),
                    value: "second".to_string(),
                },
            ],
            &[],
        )
        .expect_err("duplicate env key should fail");

        assert_eq!(error, ProfileServiceError::Duplicate("API_KEY".to_string()));
    }

    #[test]
    fn delete_profile_at_rejects_default_and_resets_active_to_default() {
        let temp = tempdir().expect("tempdir");
        let path = config_path(&temp);
        create_profile_at(&path, "dev").expect("create profile");
        switch_active_profile_at(&path, "dev").expect("switch active");

        let error =
            delete_profile_at(&path, "default").expect_err("default profile delete should fail");
        assert_eq!(
            error,
            ProfileServiceError::InvalidInput("default profile cannot be deleted".to_string())
        );

        delete_profile_at(&path, "dev").expect("delete profile");
        let snapshot =
            load_snapshot_at(&path, Some("dev"), &BTreeMap::new()).expect("load snapshot");
        assert_eq!(snapshot.active_profile, "default");
        assert_eq!(snapshot.selected_profile, "default");
    }

    #[test]
    fn save_profile_at_renames_active_profile() {
        let temp = tempdir().expect("tempdir");
        let path = config_path(&temp);
        create_profile_at(&path, "dev").expect("create profile");
        switch_active_profile_at(&path, "dev").expect("switch active");

        save_profile_at(&path, "dev", "review", "Review profile", &[], &[])
            .expect("rename profile");

        let snapshot = load_snapshot_at(&path, Some("review"), &BTreeMap::new())
            .expect("load renamed snapshot");
        assert_eq!(snapshot.active_profile, "review");
        assert_eq!(snapshot.selected_profile, "review");
        assert!(snapshot
            .profiles
            .iter()
            .any(|profile| profile.name == "review" && profile.is_active));
    }

    #[test]
    fn snapshot_from_settings_masks_sensitive_merged_preview_values() {
        let mut settings = Settings::default();
        let snapshot = snapshot_from_settings(
            &mut settings,
            Some("default"),
            [
                ("GITHUB_TOKEN".to_string(), "ghp_secret".to_string()),
                (
                    "AWS_SECRET_ACCESS_KEY".to_string(),
                    "aws-secret".to_string(),
                ),
                ("PATH".to_string(), "/usr/bin".to_string()),
            ],
        )
        .expect("snapshot");

        assert!(snapshot
            .merged_preview
            .iter()
            .any(|entry| entry.key == "GITHUB_TOKEN" && entry.value == "<redacted>"));
        assert!(snapshot
            .merged_preview
            .iter()
            .any(|entry| entry.key == "AWS_SECRET_ACCESS_KEY" && entry.value == "<redacted>"));
        assert!(snapshot
            .merged_preview
            .iter()
            .any(|entry| entry.key == "PATH" && entry.value == "/usr/bin"));
    }

    #[test]
    fn snapshot_from_settings_exposes_plaintext_os_env_and_empty_override() {
        let temp = tempdir().expect("tempdir");
        let path = config_path(&temp);

        save_profile_at(
            &path,
            "default",
            "default",
            "",
            &[ProfileEnvEntryView {
                key: "EMPTY_OVERRIDE".to_string(),
                value: String::new(),
            }],
            &["SECRET".to_string()],
        )
        .expect("save empty override");

        let mut settings = load_settings_or_default(&path).expect("load settings");
        let snapshot = snapshot_from_settings(
            &mut settings,
            Some("default"),
            [
                ("PATH".to_string(), "/usr/bin".to_string()),
                ("SECRET".to_string(), "plain-secret".to_string()),
                ("GITHUB_TOKEN".to_string(), "plain-token".to_string()),
            ],
        )
        .expect("snapshot");

        assert_eq!(
            snapshot.os_env,
            vec![
                ProfileEnvEntryView {
                    key: "GITHUB_TOKEN".to_string(),
                    value: "plain-token".to_string(),
                },
                ProfileEnvEntryView {
                    key: "PATH".to_string(),
                    value: "/usr/bin".to_string(),
                },
                ProfileEnvEntryView {
                    key: "SECRET".to_string(),
                    value: "plain-secret".to_string(),
                },
            ]
        );
        assert!(snapshot.profiles.iter().any(|profile| {
            profile.name == "default"
                && profile.env_vars
                    == vec![ProfileEnvEntryView {
                        key: "EMPTY_OVERRIDE".to_string(),
                        value: String::new(),
                    }]
                && profile.disabled_env == vec!["SECRET".to_string()]
        }));
    }
}
