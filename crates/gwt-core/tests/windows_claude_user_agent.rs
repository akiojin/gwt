//! Issue #4750: live probes against a real Windows Bun fixture.
//! Each test pins PATH, PATHEXT, and USERPROFILE for its own thread
//! (SPEC #4072); the resolver and the spawned probe both receive the pin.
#![cfg(windows)]

use gwt_core::usage::claude::claude_version;

#[test]
fn live_version_probe_resolves_real_bun_global_placeholder_fixture() {
    let _env = gwt_core::test_support::env_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let temp = tempfile::tempdir().expect("tempdir");
    let fixture = gwt_core::test_support::WindowsBunClaudeFixture::create(temp.path(), "2.1.210")
        .expect("create real Windows Bun fixture");
    let _path = gwt_core::test_support::ScopedEnvOverride::set("PATH", &fixture.bun_bin);
    let _path_ext =
        gwt_core::test_support::ScopedEnvOverride::set("PATHEXT", ".COM;.EXE;.BAT;.CMD");
    let _profile = gwt_core::test_support::ScopedEnvOverride::set("USERPROFILE", &fixture.profile);

    assert_eq!(claude_version(), Ok(semver::Version::new(2, 1, 210)));
}

#[test]
fn live_version_probe_rejects_real_bun_global_placeholder_fixture_without_safe_target() {
    let _env = gwt_core::test_support::env_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let temp = tempfile::tempdir().expect("tempdir");
    let fixture = gwt_core::test_support::WindowsBunClaudeFixture::create(temp.path(), "2.1.210")
        .expect("create real Windows Bun fixture");
    fixture
        .remove_safe_targets()
        .expect("remove safe redirect targets");
    let _path = gwt_core::test_support::ScopedEnvOverride::set("PATH", &fixture.bun_bin);
    let _path_ext =
        gwt_core::test_support::ScopedEnvOverride::set("PATHEXT", ".COM;.EXE;.BAT;.CMD");
    let _profile = gwt_core::test_support::ScopedEnvOverride::set("USERPROFILE", &fixture.profile);

    let error = claude_version().expect_err("unsafe placeholder must be rejected");
    assert!(error.contains("native-binary placeholder"));
}
