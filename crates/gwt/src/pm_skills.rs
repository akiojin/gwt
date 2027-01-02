//! A Project Manager starts without the skills its tool would add by itself:
//! the ones the user keeps for their own work, and the ones that come with the
//! tool (pm-agent FR-228). It hands work on and never builds, so they only
//! lead it away and fill its conversation. Nothing of the user is changed, and
//! every other agent starts with them as before.

use std::{
    collections::BTreeSet,
    io,
    path::{Path, PathBuf},
};

use gwt_agent::{AgentId, LaunchConfig};

/// The bundled skills of Claude Code have a switch of their own.
const CLAUDE_BUNDLED_SKILLS_OFF: &str = "CLAUDE_CODE_DISABLE_BUNDLED_SKILLS";

/// Tell the start of a Project Manager which skills to leave out. Claude Code
/// reads the names from the settings that [`write_claude_settings`] leaves in
/// the PM's own folder.
pub fn leave_out_other_skills(config: &mut LaunchConfig) {
    match config.agent_id {
        AgentId::Codex => config.disable_codex_skills(&other_skills(&codex_skill_roots())),
        AgentId::ClaudeCode => {
            config
                .env_vars
                .entry(CLAUDE_BUNDLED_SKILLS_OFF.into())
                .or_insert_with(|| "1".into());
        }
        _ => {}
    }
}

/// The settings of the PM's own folder, which no other agent reads.
pub(crate) fn write_claude_settings(pm_runtime: &Path) -> io::Result<()> {
    let roots: Vec<_> = gwt_core::usage::claude::claude_home()
        .map(|home| home.join("skills"))
        .into_iter()
        .collect();
    let off: serde_json::Map<_, _> = other_skills(&roots)
        .into_iter()
        .map(|name| (name, "off".into()))
        .collect();
    let settings = serde_json::to_vec_pretty(&serde_json::json!({ "skillOverrides": off }))
        .map_err(io::Error::other)?;
    let path = pm_runtime.join(".claude/settings.json");
    if std::fs::read(&path).is_ok_and(|current| current == settings) {
        return Ok(());
    }
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    gwt_core::atomic_file::write_atomic(&path, &settings)
}

/// Where Codex looks for skills outside the folder it works in. The ones that
/// come with it lie under `.system`.
fn codex_skill_roots() -> Vec<PathBuf> {
    let skills = gwt_core::usage::codex::codex_home().map(|home| home.join("skills"));
    let shared = gwt_core::paths::home_dir().map(|home| home.join(".agents/skills"));
    let bundled = skills.as_ref().map(|skills| skills.join(".system"));
    [skills, bundled, shared].into_iter().flatten().collect()
}

/// The names of the skills in `roots` that are not the PM's own. A folder that
/// cannot be read adds none: the PM then starts as it did before.
fn other_skills(roots: &[PathBuf]) -> BTreeSet<String> {
    roots
        .iter()
        .filter_map(|root| std::fs::read_dir(root).ok())
        .flatten()
        .flatten()
        .filter_map(|folder| skill_name(&folder.path()))
        .filter(|name| !gwt_skills::is_pm_skill(name))
        .collect()
}

/// A skill is called what its file says, and by its folder when that is silent.
fn skill_name(folder: &Path) -> Option<String> {
    let text = std::fs::read_to_string(folder.join("SKILL.md")).ok()?;
    let named = text
        .strip_prefix("---")
        .and_then(|rest| rest.split_once("\n---"))
        .and_then(|(head, _)| head.lines().find_map(|line| line.strip_prefix("name:")))
        .map(|name| name.trim().trim_matches(['"', '\'']).to_owned())
        .filter(|name| !name.is_empty());
    named.or_else(|| Some(folder.file_name()?.to_str()?.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skill(root: &Path, folder: &str, head: &str) {
        let folder = root.join(folder);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("SKILL.md"), format!("---\n{head}\n---\nbody")).unwrap();
    }

    /// AC-152: the user's own and the tool's skills are left out by name, and
    /// the PM's stay.
    #[test]
    fn the_skills_of_others_are_named_and_the_pms_own_are_not() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("skills");
        skill(&root, "slides", "name: \"make-slides\"\ndescription: x");
        skill(&root, "notes", "description: no name here");
        skill(&root, "gwt-pm", "name: gwt-pm");
        skill(&root, "gwt-execute", "name: gwt-execute");
        skill(&root.join(".system"), "imagegen", "name: imagegen");
        std::fs::create_dir_all(root.join("empty")).unwrap();

        let names = other_skills(&[
            root.clone(),
            root.join(".system"),
            home.path().join("missing"),
        ]);

        assert_eq!(
            names.into_iter().collect::<Vec<_>>(),
            ["gwt-execute", "imagegen", "make-slides", "notes"]
        );
    }

    #[test]
    fn claude_reads_the_names_from_the_pms_own_folder() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        skill(&home.path().join(".claude/skills"), "slides", "name: slides");
        let runtime = home.path().join("runtime");
        write_claude_settings(&runtime).unwrap();
        let settings: serde_json::Value =
            serde_json::from_slice(&std::fs::read(runtime.join(".claude/settings.json")).unwrap())
                .unwrap();
        assert_eq!(settings["skillOverrides"]["slides"], "off");

        // A skill that the user removed is not named any more.
        std::fs::remove_dir_all(home.path().join(".claude/skills")).unwrap();
        write_claude_settings(&runtime).unwrap();
        let settings = std::fs::read_to_string(runtime.join(".claude/settings.json")).unwrap();
        assert!(!settings.contains("slides"), "{settings}");
    }
}
