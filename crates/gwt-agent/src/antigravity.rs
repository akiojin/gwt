//! What Antigravity CLI (`agy`) says about its Google account: whether it is
//! signed in, and the models that account can use (tools-and-accounts FR-049).
//!
//! gwt asks only the commands Google documents, `agy login --status` and
//! `agy models`, and never reads the sign-in itself. The last answers are kept
//! in a file, because a start or a screen cannot wait for the CLI.

use std::{
    io,
    path::PathBuf,
    sync::{Arc, Mutex, PoisonError},
    time::SystemTime,
};

use gwt_core::timestamp::UtcTimestamp;
use serde::{Deserialize, Serialize};

/// Reasoning steps a model's name can end with, lowest first.
const EFFORTS: [&str; 6] = ["minimal", "low", "medium", "high", "xhigh", "max"];

/// The first agy release with `agy models` and `--model`.
const MODEL_FLAG_MIN_VERSION: semver::Version = semver::Version::new(1, 0, 5);

/// One model of the account. `agy models` lists every reasoning step as a
/// model of its own (`gemini-4-hydrogen-high`); gwt keeps them together.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AntigravityModel {
    /// The name `agy --model` takes, without its reasoning step.
    pub id: String,
    pub name: String,
    /// Lowest first. Empty for a model without steps.
    #[serde(default)]
    pub efforts: Vec<String>,
}

impl AntigravityModel {
    /// The step used when none is chosen.
    pub fn default_effort(&self) -> Option<&str> {
        let medium = self.efforts.iter().find(|effort| *effort == "medium");
        medium.or(self.efforts.first()).map(String::as_str)
    }
}

/// The last answers of the CLI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AntigravityAccount {
    pub asked_at: UtcTimestamp,
    pub signed_in: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default)]
    pub models: Vec<AntigravityModel>,
}

fn path() -> PathBuf {
    gwt_core::paths::gwt_cache_dir().join("antigravity-account.json")
}

type Memo = Option<((PathBuf, SystemTime, u64), Arc<AntigravityAccount>)>;
static MEMO: Mutex<Memo> = Mutex::new(None);

/// What the CLI said last, or `None` when it was never asked here.
pub fn antigravity_account() -> Option<Arc<AntigravityAccount>> {
    let path = path();
    let metadata = std::fs::metadata(&path).ok()?;
    let key = (path.clone(), metadata.modified().ok()?, metadata.len());
    let mut memo = MEMO.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, account)) = memo.as_ref().filter(|(known, _)| *known == key) {
        return Some(account.clone());
    }
    let account: AntigravityAccount = serde_json::from_slice(&std::fs::read(&path).ok()?).ok()?;
    let account = Arc::new(account);
    *memo = Some((key, account.clone()));
    Some(account)
}

pub fn save_antigravity_account(account: &AntigravityAccount) -> io::Result<()> {
    let path = path();
    std::fs::create_dir_all(gwt_core::paths::gwt_cache_dir())?;
    let body = serde_json::to_vec(account).map_err(io::Error::other)?;
    gwt_core::atomic_file::write_atomic_private(&path, &body)?;
    *MEMO.lock().unwrap_or_else(PoisonError::into_inner) = None;
    Ok(())
}

/// The models the signed-in account can use, in the order the CLI lists them.
pub fn antigravity_models() -> Vec<AntigravityModel> {
    antigravity_account()
        .filter(|account| account.signed_in)
        .map(|account| account.models.clone())
        .unwrap_or_default()
}

pub fn antigravity_model(id: &str) -> Option<AntigravityModel> {
    antigravity_models()
        .into_iter()
        .find(|model| model.id == id)
}

/// Read `agy models`: on each line the name `--model` takes, then the name
/// people see. A release that prints only the latter gives no model.
pub fn parse_antigravity_models(listed: &str) -> Vec<AntigravityModel> {
    let mut models: Vec<AntigravityModel> = Vec::new();
    for line in listed.lines() {
        let line = line.trim().trim_start_matches(['*', '-', ' ']);
        let Some((id, name)) = line.split_once(char::is_whitespace) else {
            continue;
        };
        let is_id = id.contains('-')
            && id.bytes().all(|byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"-._".contains(&byte)
            });
        if !is_id {
            continue;
        }
        let name = name.trim();
        let (id, effort) = split_effort(id);
        // `Gemini Hydrogen (High)`: the step is chosen on its own.
        let name = match effort.and(name.rfind(" (")) {
            Some(at) if name.ends_with(')') => &name[..at],
            _ => name,
        };
        let index = models.iter().position(|model| model.id == id);
        let index = index.unwrap_or_else(|| {
            models.push(AntigravityModel {
                id: id.to_string(),
                name: name.to_string(),
                efforts: Vec::new(),
            });
            models.len() - 1
        });
        let efforts = &mut models[index].efforts;
        if let Some(effort) = effort.filter(|effort| !efforts.iter().any(|known| known == effort)) {
            efforts.push(effort.to_string());
            efforts.sort_by_key(|effort| EFFORTS.iter().position(|known| known == effort));
        }
    }
    models
}

fn split_effort(id: &str) -> (&str, Option<&str>) {
    match id.rsplit_once('-') {
        Some((base, effort)) if EFFORTS.contains(&effort) => (base, Some(effort)),
        _ => (id, None),
    }
}

/// The value of `agy --model`: the model with the chosen reasoning step, or
/// with the model's own when it does not have that one.
pub(crate) fn antigravity_model_arg(model: &str, effort: Option<&str>) -> String {
    let id = model.trim();
    let Some(model) = antigravity_model(id) else {
        return id.to_string();
    };
    let effort = effort
        .filter(|effort| model.efforts.iter().any(|known| known == effort))
        .or_else(|| model.default_effort());
    match effort {
        Some(effort) => format!("{id}-{effort}"),
        None => id.to_string(),
    }
}

/// Why an Antigravity launch with `model` must not start, if it must not. The
/// CLI starts its own default model for a name it does not know, and says
/// nothing about it.
pub(crate) fn antigravity_model_launch_error(model: &str, version: Option<&str>) -> Option<String> {
    let model = model.trim();
    if model.is_empty() {
        return None;
    }
    let installed = version.and_then(|raw| {
        raw.split_whitespace()
            .find_map(|token| semver::Version::parse(token.strip_prefix('v').unwrap_or(token)).ok())
    });
    if let Some(installed) = installed.filter(|installed| *installed < MODEL_FLAG_MIN_VERSION) {
        return Some(format!(
            "Antigravity CLI {installed} cannot select a model (`--model` needs {MODEL_FLAG_MIN_VERSION} or later). Update it, or clear the model to use the one set in Antigravity CLI."
        ));
    }
    let models = antigravity_models();
    let known = |id: &str| models.iter().any(|model| model.id == id);
    let listed = known(model) || known(split_effort(model).0);
    // Before the CLI said what it has, only a name of another shape is wrong.
    let wrong = if models.is_empty() {
        model.contains(char::is_whitespace)
    } else {
        !listed
    };
    wrong.then(|| {
        format!(
            "Antigravity CLI does not list the model {model} for its Google account. Choose another model and start again."
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What agy 1.6.5 printed on the plan without neon and the paid models, with
    /// one of another maker.
    const LISTED: &str = "\
Fetching available models...
gemini-helium-low          Gemini Helium (Low)
gemini-helium-high         Gemini Helium (High)
gemini-helium-medium       Gemini Helium (Medium)
gemini-4-hydrogen-medium\tGemini Hydrogen (Medium)
gemini-4-hydrogen-xhigh\tGemini Hydrogen (XHigh)
claude-opus-5-6            Claude Opus 5.6
";

    fn signed_in(models: &str) -> AntigravityAccount {
        AntigravityAccount {
            asked_at: UtcTimestamp::now(),
            signed_in: true,
            email: None,
            models: parse_antigravity_models(models),
        }
    }

    #[test]
    fn the_steps_of_a_model_are_one_model() {
        let models = parse_antigravity_models(LISTED);
        let said: Vec<_> = models
            .iter()
            .map(|model| {
                (
                    model.id.as_str(),
                    model.name.as_str(),
                    model.efforts.join(" "),
                )
            })
            .collect();
        assert_eq!(
            said,
            [
                (
                    "gemini-helium",
                    "Gemini Helium",
                    "low medium high".to_string()
                ),
                (
                    "gemini-4-hydrogen",
                    "Gemini Hydrogen",
                    "medium xhigh".to_string()
                ),
                ("claude-opus-5-6", "Claude Opus 5.6", String::new()),
            ]
        );
        assert_eq!(models[0].default_effort(), Some("medium"));
        assert_eq!(models[2].default_effort(), None);
        // What an earlier release and an error print.
        for other in [
            "",
            "Gemini 3.1 Pro (High)\n",
            "Error: not signed in\n",
            "Available models:\n",
        ] {
            assert_eq!(parse_antigravity_models(other), [], "{other}");
        }
    }

    #[test]
    fn a_start_takes_only_what_the_account_lists() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        assert_eq!(antigravity_account(), None);
        let error = |model, version| antigravity_model_launch_error(model, version);
        // Nothing is known yet, so the name goes on as it is.
        assert_eq!(
            antigravity_model_arg("gemini-4-neon-high", Some("low")),
            "gemini-4-neon-high"
        );
        assert_eq!(error("gemini-4-neon", Some("1.6.5")), None);
        assert!(
            error("Gemini 3.1 Pro", None).is_some(),
            "a name of an earlier gwt"
        );
        assert!(error("gemini-4-neon", Some("agy v1.0.4"))
            .unwrap()
            .contains("1.0.5"));

        save_antigravity_account(&signed_in(LISTED)).unwrap();
        for (effort, arg) in [
            (Some("xhigh"), "gemini-4-hydrogen-xhigh"),
            (Some("low"), "gemini-4-hydrogen-medium"),
            (None, "gemini-4-hydrogen-medium"),
        ] {
            assert_eq!(antigravity_model_arg("gemini-4-hydrogen", effort), arg);
        }
        assert_eq!(
            antigravity_model_arg("claude-opus-5-6", Some("high")),
            "claude-opus-5-6"
        );
        assert_eq!(error("gemini-4-hydrogen", Some("1.6.5")), None);
        assert_eq!(error("gemini-4-hydrogen-medium", None), None);
        assert_eq!(error("", Some("1.0.0")), None);
        assert!(error("gemini-4-neon", None)
            .unwrap()
            .contains("gemini-4-neon"));

        let signed_out = AntigravityAccount {
            signed_in: false,
            ..signed_in(LISTED)
        };
        save_antigravity_account(&signed_out).unwrap();
        assert_eq!(antigravity_models(), []);
    }
}
