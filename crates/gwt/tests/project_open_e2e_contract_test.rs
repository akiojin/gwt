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
        "[data-open-project]",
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
fn playwright_is_headless_on_every_route() {
    let config = read("crates/gwt/playwright/playwright.config.ts");
    let runner = read("scripts/run-visual-tests.sh");
    let workflow = read(".github/workflows/test.yml");

    assert!(
        config.contains("headless: true")
            && !config.contains("headless: false")
            && !runner
                .lines()
                .chain(workflow.lines())
                .filter(|line| !line.trim_start().starts_with('#'))
                .any(|line| line.contains("--headed")),
        "no Playwright run selects headed mode, in CI or on a workstation (#7855, #8636, #9937)"
    );
    // Issue #9937: a request for a window is refused before a browser starts,
    // and every browser start is made headless.
    assert!(
        config.contains("refuseWindow(process.argv, process.env);")
            && config.contains("headlessOnly(browserType)")
            && config.contains("process.env.PLAYWRIGHT_HTML_OPEN = \"never\";"),
        "the Playwright config must refuse window requests and keep the HTML report closed"
    );
}

#[test]
fn no_window_is_moved_off_screen_or_minimized_in_place_of_headless() {
    let config = read("crates/gwt/playwright/playwright.config.ts");
    let options = read("crates/gwt/playwright/launch-options.cjs");

    assert!(
        config.contains("launchOptions: desktop") && config.contains("./launch-options.cjs"),
        "every project keeps the shared launch options and their owner marker"
    );
    // Issue #9937: a window that is off the screen, minimized or on a virtual
    // display is still a window (#6977, #7755 hid one; nothing opens one now).
    for hidden_window in [
        "--window-position",
        "--start-minimized",
        "Browser.setWindowBounds",
    ] {
        assert!(
            !config.contains(hidden_window) && !options.contains(hidden_window),
            "`{hidden_window}` hides a window; Playwright runs headless only"
        );
    }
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
        !frontend_job.contains("--headed") && !frontend_job.contains("xvfb-run"),
        "WebView CI measures its visual evidence headless, without a display (#9937)"
    );
    assert!(
        !runner.contains("playwright/snapshots"),
        "the Playwright runner must not keep dead snapshot-directory plumbing"
    );
}
