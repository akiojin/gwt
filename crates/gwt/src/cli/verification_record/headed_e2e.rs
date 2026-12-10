//! Command-local Playwright evidence captured by the verification executor.

use std::{fs, io, path::PathBuf, process::Command};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeadedE2eEvidence {
    pub chromium_dark_passed: u64,
    pub chromium_light_passed: u64,
    pub failed: u64,
    pub status: String,
    /// Absolute paths to files attached by the measured Playwright run.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<String>,
}

impl HeadedE2eEvidence {
    pub fn passed(&self) -> bool {
        self.status == "passed"
            && (self.chromium_dark_passed > 0 || self.chromium_light_passed > 0)
            && self.failed == 0
    }
}

/// Environment variable opting a local verification run into headed mode.
pub const HEADED_OPT_IN_ENV: &str = "GWT_HEADED_E2E";

fn headed_opted_in() -> bool {
    std::env::var(HEADED_OPT_IN_ENV)
        .map(|value| matches!(value.trim(), "1" | "true"))
        .unwrap_or(false)
}

/// Beside the reporter, tells it to accept headless Chromium runs.
const HEADLESS_MARKER: &str = "accept-headless";

pub struct Capture {
    directory: tempfile::TempDir,
    report_path: PathBuf,
}

impl Capture {
    pub fn new() -> io::Result<Self> {
        let directory = tempfile::tempdir()?;
        fs::write(
            directory.path().join("reporter.cjs"),
            include_str!("headed_e2e_reporter.cjs"),
        )?;
        fs::write(
            directory.path().join("headed_e2e_runtime.cjs"),
            include_str!("headed_e2e_runtime.cjs"),
        )?;
        // Issue #8121: a local run stays headless, so the copy of the reporter
        // in this directory counts headless Chromium passes. The reporter CI
        // loads from the repository has no marker and still requires a window.
        fs::write(directory.path().join(HEADLESS_MARKER), "")?;
        let report_path = directory.path().join("report.json");
        Ok(Self {
            directory,
            report_path,
        })
    }

    /// Evidence arguments for a verification command.
    ///
    /// Split out from [`Self::configure`] because a verification command is
    /// not always launched from a [`Command`]: Issue #4409 delegates it to the
    /// daemon as an explicit program/args/env request, and that path has to
    /// attach the same reporter by hand. Keeping both halves here means the
    /// two launch paths cannot drift into configuring different reporters.
    ///
    /// The run is headless by default (Issue #8121, applying the local
    /// headless policy of Issue #7855): a headed Chromium steals focus and
    /// pops windows over the operator's other work. A local headed run is
    /// an explicit opt-in via the `GWT_HEADED_E2E` environment variable
    /// (`1` or `true`).
    pub fn arguments(&self) -> Vec<String> {
        let mut arguments = Vec::new();
        if headed_opted_in() {
            arguments.push("--headed".to_string());
        }
        arguments.push("--trace=on".to_string());
        arguments.push(format!(
            "--reporter=list,{}",
            self.directory.path().join("reporter.cjs").display()
        ));
        arguments
    }

    /// The environment variable telling the reporter where to write, as a
    /// `(key, value)` pair. See [`Self::arguments`] for why it is exposed.
    pub fn environment(&self) -> (String, String) {
        (
            "GWT_HEADED_E2E_REPORT".to_string(),
            self.report_path.display().to_string(),
        )
    }

    pub fn configure(&self, command: &mut Command) {
        command.args(self.arguments());
        let (key, value) = self.environment();
        command.env(key, value);
    }

    pub fn evidence(&self) -> Option<HeadedE2eEvidence> {
        serde_json::from_slice(&fs::read(&self.report_path).ok()?).ok()
    }

    /// Playwright tried to load only the drive letter after a wrapper split
    /// our reporter argument. This is a launch defect, before any test ran.
    pub fn reporter_argument_was_split(&self, output: &str) -> bool {
        let path = self.directory.path().display().to_string();
        let bytes = path.as_bytes();
        bytes.len() > 1
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && output.contains(&format!("Cannot find module '{}'", bytes[0] as char))
            && output.contains("at resolveReporter (")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_successful_headed_browser_runs_pass() {
        let pass = HeadedE2eEvidence {
            chromium_dark_passed: 1,
            chromium_light_passed: 1,
            failed: 0,
            status: "passed".to_string(),
            artifacts: Vec::new(),
        };
        assert!(pass.passed());
        assert!(HeadedE2eEvidence {
            chromium_dark_passed: 0,
            ..pass.clone()
        }
        .passed());
        assert!(HeadedE2eEvidence {
            chromium_light_passed: 0,
            ..pass.clone()
        }
        .passed());
        assert!(!HeadedE2eEvidence {
            chromium_dark_passed: 0,
            chromium_light_passed: 0,
            ..pass.clone()
        }
        .passed());
        assert!(!HeadedE2eEvidence {
            failed: 1,
            ..pass.clone()
        }
        .passed());
        assert!(!HeadedE2eEvidence {
            status: "failed".to_string(),
            ..pass
        }
        .passed());
    }

    #[test]
    fn artifact_paths_roundtrip_without_changing_legacy_serialization() {
        let legacy =
            r#"{"chromium_dark_passed":1,"chromium_light_passed":1,"failed":0,"status":"passed"}"#;
        let evidence: HeadedE2eEvidence = serde_json::from_str(legacy).unwrap();
        assert!(evidence.artifacts.is_empty());
        assert_eq!(serde_json::to_string(&evidence).unwrap(), legacy);

        let mut with_artifacts: serde_json::Value = serde_json::from_str(legacy).unwrap();
        with_artifacts["artifacts"] =
            serde_json::json!(["/output/screenshot.png", "/output/trace.zip"]);
        let evidence: HeadedE2eEvidence = serde_json::from_value(with_artifacts.clone()).unwrap();
        assert_eq!(serde_json::to_value(evidence).unwrap(), with_artifacts);
    }

    #[test]
    fn capture_reads_only_its_fresh_report() {
        let capture = Capture::new().unwrap();
        let other = Capture::new().unwrap();
        assert!(capture
            .directory
            .path()
            .join("headed_e2e_runtime.cjs")
            .is_file());
        assert!(capture.evidence().is_none());
        let report =
            br#"{"chromium_dark_passed":1,"chromium_light_passed":1,"failed":0,"status":"passed"}"#;
        fs::write(&capture.report_path, report).unwrap();
        assert!(capture.evidence().unwrap().passed());
        assert!(other.evidence().is_none());
        fs::write(&capture.report_path, "incomplete").unwrap();
        assert!(capture.evidence().is_none());

        let mut command = gwt_core::process::hidden_command("playwright");
        capture.configure(&mut command);
        // Headless by default: no --headed unless GWT_HEADED_E2E opts in.
        assert!(!command.get_args().any(|arg| arg == "--headed"));
        assert_eq!(command.get_args().next().unwrap(), "--trace=on");
        assert!(capture.directory.path().join(HEADLESS_MARKER).is_file());
        assert!(command.get_envs().any(|(key, value)| {
            key == "GWT_HEADED_E2E_REPORT" && value == Some(capture.report_path.as_os_str())
        }));
    }

    #[test]
    fn missing_application_module_is_not_a_reporter_split() {
        let capture = Capture::new().unwrap();
        assert!(!capture
            .reporter_argument_was_split("Cannot find module 'C'\n at loadConfig (config.js:1:1)"));
    }
}
