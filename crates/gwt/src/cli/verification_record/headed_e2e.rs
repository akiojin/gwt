//! Command-local Playwright evidence captured by the verification executor.

use std::{fs, io, path::PathBuf, process::Command};

use serde::{Deserialize, Serialize};

/// Issue #9937: in the gwt repository browser evidence is headless only. The
/// type, its fields and the `headed_e2e` names keep the word for the records
/// and the requests that already use them; what they count there is passing
/// tests in a Chromium that was measured headless.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeadedE2eEvidence {
    pub chromium_dark_passed: u64,
    pub chromium_light_passed: u64,
    pub failed: u64,
    pub status: String,
    /// Tests whose browser was measured with a window. A record written
    /// before the mode was measured has none, and keeps its verdict.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub headed_launches: u64,
    /// Absolute paths to files attached by the measured Playwright run.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<String>,
}

fn is_zero(count: &u64) -> bool {
    *count == 0
}

impl HeadedE2eEvidence {
    pub fn passed(&self) -> bool {
        self.status == "passed"
            && (self.chromium_dark_passed > 0 || self.chromium_light_passed > 0)
            && self.failed == 0
            && self.headed_launches == 0
    }
}

/// Command-line switches that ask Playwright for a browser window.
const WINDOW_ARGUMENTS: [&str; 5] = ["--headed", "--debug", "--ui", "--ui-host", "--ui-port"];
/// Variables that do: Playwright's debugger, and gwtd's retired opt-in.
const WINDOW_VARIABLES: [&str; 2] = ["PWDEBUG", "GWT_HEADED_E2E"];

/// The switch of a nominated browser command that asks for a window, if any.
/// `variable` reads the environment that the command would start with.
pub fn window_request(
    args: &[String],
    variable: impl Fn(&str) -> Option<String>,
) -> Option<String> {
    args.iter()
        .map(|argument| argument.split('=').next().unwrap_or_default())
        .find(|name| WINDOW_ARGUMENTS.contains(name))
        .or_else(|| {
            WINDOW_VARIABLES.into_iter().find(|name| {
                variable(name).is_some_and(|value| {
                    !matches!(
                        value.trim().to_ascii_lowercase().as_str(),
                        "" | "0" | "false"
                    )
                })
            })
        })
        .map(str::to_string)
}

/// Beside the reporter, tells it to count a Chromium in either mode.
const ANY_MODE_MARKER: &str = "any-mode";

pub struct Capture {
    directory: tempfile::TempDir,
    report_path: PathBuf,
}

impl Capture {
    /// `headless_only` is true in the gwt repository, whose Playwright runs
    /// are headless on every route. The browser mode of another project's
    /// tests is that project's to decide: its copy of the reporter counts a
    /// Chromium in either mode, as it did before Issue #9937.
    pub fn new(headless_only: bool) -> io::Result<Self> {
        let directory = tempfile::tempdir()?;
        fs::write(
            directory.path().join("reporter.cjs"),
            include_str!("headed_e2e_reporter.cjs"),
        )?;
        fs::write(
            directory.path().join("headed_e2e_runtime.cjs"),
            include_str!("headed_e2e_runtime.cjs"),
        )?;
        if !headless_only {
            fs::write(directory.path().join(ANY_MODE_MARKER), "")?;
        }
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
    /// gwtd adds no window to the run (Issue #8121, Issue #7855): Issue #9937
    /// retired the `GWT_HEADED_E2E` opt-in. In the gwt repository
    /// [`window_request`] also refuses a command that asks for one.
    pub fn arguments(&self) -> Vec<String> {
        vec![
            "--trace=on".to_string(),
            format!(
                "--reporter=list,{}",
                self.directory.path().join("reporter.cjs").display()
            ),
        ]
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
    fn only_successful_headless_browser_runs_pass() {
        let pass = HeadedE2eEvidence {
            chromium_dark_passed: 1,
            chromium_light_passed: 1,
            failed: 0,
            status: "passed".to_string(),
            headed_launches: 0,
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
        // Issue #9937: a browser that opened a window is not evidence, even
        // when every other number of the report says pass.
        assert!(!HeadedE2eEvidence {
            headed_launches: 1,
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
        // A record written before the mode was measured keeps its verdict and
        // its bytes: it is read, not classified again.
        assert_eq!(evidence.headed_launches, 0);
        assert!(evidence.passed());
        assert_eq!(serde_json::to_string(&evidence).unwrap(), legacy);

        let mut with_artifacts: serde_json::Value = serde_json::from_str(legacy).unwrap();
        with_artifacts["artifacts"] =
            serde_json::json!(["/output/screenshot.png", "/output/trace.zip"]);
        let evidence: HeadedE2eEvidence = serde_json::from_value(with_artifacts.clone()).unwrap();
        assert_eq!(serde_json::to_value(evidence).unwrap(), with_artifacts);

        let mut with_window: serde_json::Value = serde_json::from_str(legacy).unwrap();
        with_window["headed_launches"] = serde_json::json!(2);
        let evidence: HeadedE2eEvidence = serde_json::from_value(with_window.clone()).unwrap();
        assert!(!evidence.passed());
        assert_eq!(serde_json::to_value(evidence).unwrap(), with_window);
    }

    #[test]
    fn capture_reads_only_its_fresh_report() {
        let capture = Capture::new(true).unwrap();
        let other = Capture::new(true).unwrap();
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

        // Issue #9937: the retired opt-in cannot add --headed any more.
        let _opt_in = gwt_core::test_support::ScopedEnvOverride::set("GWT_HEADED_E2E", "1");
        let mut command = gwt_core::process::hidden_command("playwright");
        capture.configure(&mut command);
        assert!(!command.get_args().any(|arg| arg == "--headed"));
        assert_eq!(command.get_args().next().unwrap(), "--trace=on");
        assert!(
            !capture.directory.path().join("accept-headless").exists()
                && !capture.directory.path().join(ANY_MODE_MARKER).exists(),
            "in the gwt repository the reporter counts headless runs only, without a marker"
        );
        // Another project's tests are that project's: its reporter counts
        // either mode, as before.
        let elsewhere = Capture::new(false).unwrap();
        assert!(elsewhere.directory.path().join(ANY_MODE_MARKER).is_file());
        assert!(command.get_envs().any(|(key, value)| {
            key == "GWT_HEADED_E2E_REPORT" && value == Some(capture.report_path.as_os_str())
        }));
    }

    #[test]
    fn a_nominated_command_that_asks_for_a_window_names_the_switch() {
        let args = |line: &str| -> Vec<String> { line.split(' ').map(str::to_string).collect() };
        let none = |_: &str| None;
        // What verify.run adds and what a wrapper forwards is not a window.
        for unrelated in [
            "bash scripts/run-visual-tests.sh kanban.spec.ts --trace=on --reporter=list,/tmp/reporter.cjs",
            "npx playwright test --workers=1 --grep=--headed --project=chromium-dark --ui-mode --debugger",
        ] {
            assert_eq!(window_request(&args(unrelated), none), None, "{unrelated}");
        }
        for (line, switch) in [
            ("npx playwright test --headed", "--headed"),
            ("npx playwright test --debug", "--debug"),
            ("npx playwright test --debug=cli", "--debug"),
            ("npx playwright test --ui", "--ui"),
            ("npx playwright test --ui-host=127.0.0.1", "--ui-host"),
            ("npx playwright test --ui-port 0", "--ui-port"),
        ] {
            assert_eq!(window_request(&args(line), none).as_deref(), Some(switch));
        }
        let plain = args("npx playwright test");
        for (name, value, asks) in [
            ("PWDEBUG", "1", true),
            ("PWDEBUG", "console", true),
            ("GWT_HEADED_E2E", "true", true),
            ("GWT_HEADED_E2E", "0", false),
            ("PWDEBUG", "false", false),
            ("GWT_HEADED_E2E", "", false),
            ("GWT_HEADED_E2E_REPORT", "/tmp/report.json", false),
        ] {
            let variable = |asked: &str| (asked == name).then(|| value.to_string());
            assert_eq!(
                window_request(&plain, variable).as_deref(),
                asks.then_some(name),
                "{name}={value}"
            );
        }
    }

    #[test]
    fn missing_application_module_is_not_a_reporter_split() {
        let capture = Capture::new(true).unwrap();
        assert!(!capture
            .reporter_argument_was_split("Cannot find module 'C'\n at loadConfig (config.js:1:1)"));
    }
}
