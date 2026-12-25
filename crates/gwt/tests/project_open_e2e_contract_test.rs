//! Issue #3754 — project-open browser coverage must exercise the real
//! rendered entry surfaces instead of hiding them in the shared harness.

use std::fs;
use std::path::PathBuf;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|path| path.parent())
        .expect("gwt crate must be nested under crates/")
        .to_path_buf()
}

fn read(relative: &str) -> String {
    let path = repo_root().join(relative);
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

#[test]
fn live_harness_requires_explicit_project_surface_suppression() {
    let helper = read("crates/gwt/playwright/tests/_helpers/live-gwt.ts");

    assert!(
        helper.contains("suppressProjectSurfaces?: boolean"),
        "the shared live helper must expose an explicit opt-in for tests that intentionally hide project entry surfaces"
    );
    let (before, rest) = helper
        .split_once("  if (options.suppressProjectSurfaces) {\n")
        .expect("picker/onboarding suppression must be conditional");
    let (conditional, after) = rest
        .split_once("\n  }\n")
        .expect("the conditional block ends inside the helper");
    for hiding in ["page.addStyleTag(", "element.hidden = true"] {
        assert!(
            conditional.contains(hiding),
            "the explicit option hides the project entry surfaces: {hiding}"
        );
        assert!(
            !before.contains(hiding) && !after.contains(hiding),
            "the default goto path hides nothing: {hiding}"
        );
    }
}

#[test]
fn project_open_surfaces_have_ci_runnable_browser_coverage() {
    let spec = read("crates/gwt/playwright/tests/project-open-surfaces.spec.ts");
    let (deterministic, live) = spec
        .split_once(
            "test('live backend-only context refuses a shell until a visible Project receipt'",
        )
        .expect("project-open coverage retains its isolated-backend receipt scenario");

    assert!(
        spec.contains("gotoLiveGwt(page, APP_URL"),
        "the project-open spec must exercise the shared live harness against the rendered frontend"
    );
    assert!(
        !deterministic.contains("test.skip("),
        "the deterministic project-open spec must run in the existing CI browser job"
    );
    assert!(
        live.contains("test.skip(!base || !checkHome"),
        "only the real-backend scenario requires an isolated server and HOME"
    );
    for contract in [
        "#project-picker",
        "#picker-open-project",
        "#picker-clone-project",
        "open_project_dialog",
        "non_repo",
        "#project-onboarding",
        "elementFromPoint",
        "pageerror",
        "message.type() === \"error\"",
    ] {
        assert!(
            spec.contains(contract),
            "project-open browser coverage must include `{contract}`"
        );
    }
}

#[test]
fn playwright_config_does_not_claim_unused_visual_snapshots() {
    let config = read("crates/gwt/playwright/playwright.config.ts");

    for dead_contract in ["snapshotDir", "snapshotPathTemplate", "toHaveScreenshot"] {
        assert!(
            !config.contains(dead_contract),
            "unused visual-regression setting `{dead_contract}` must not remain in the Playwright config"
        );
    }
}

#[test]
fn playwright_defaults_to_headless_for_local_runs() {
    let config = read("crates/gwt/playwright/playwright.config.ts");
    let runner = read("scripts/run-visual-tests.sh");

    assert!(
        config.contains("headless: true")
            && !config.contains("headless: false")
            && !runner
                .lines()
                .filter(|line| !line.trim_start().starts_with('#'))
                .any(|line| line.contains("--headed")),
        "local Playwright runs must leave headed mode to the caller (#7855, #8636)"
    );
}

#[test]
fn explicitly_headed_chromium_opens_off_screen_without_minimizing() {
    let config = read("crates/gwt/playwright/playwright.config.ts");
    let options = read("crates/gwt/playwright/launch-options.cjs");

    assert!(
        config.contains("launchOptions: desktop")
            && config.contains("./launch-options.cjs")
            && options.contains("--window-position=-32000,-32000")
            && options
                .split(';')
                .any(|statement| statement.contains("exports.desktop")
                    && statement.contains("offscreen")),
        "explicitly headed Chromium must use the off-screen desktop launch options (#6977)"
    );
    assert!(
        !config.contains("--start-minimized") && !options.contains("--start-minimized"),
        "a minimized window reports document.visibilityState hidden and breaks focus specs (#6977)"
    );
    // macOS clamps --window-position back onto the display, where the real
    // cursor and other workers' windows deliver native mouse events (#7755).
    assert!(
        config.contains("process.platform === \"darwin\"")
            && config.contains("options?.headless !== false")
            && config.contains("Browser.setWindowBounds"),
        "headed Chromium on macOS must be moved off the display after launch (#7755)"
    );
}

#[test]
fn frontend_ci_runs_the_project_open_browser_spec() {
    let workflow = read(".github/workflows/test.yml");
    let runner = read("scripts/run-visual-tests.sh");
    let frontend_job = workflow
        .split("\n  test-frontend:")
        .nth(1)
        .expect("test.yml must keep the test-frontend job")
        .split("\n  test-")
        .next()
        .expect("split always yields a first segment");

    assert!(
        frontend_job.contains("bash scripts/run-visual-tests.sh"),
        "the frontend CI job must execute every non-skipped Playwright spec"
    );
    assert!(
        frontend_job.contains("--headed"),
        "WebView CI must explicitly select headed mode for visual evidence (#7855)"
    );
    assert!(
        !runner.contains("playwright/snapshots"),
        "the Playwright runner must not keep dead snapshot-directory plumbing"
    );
}
