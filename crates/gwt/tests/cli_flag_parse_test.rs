//! SPEC #2920 Phase 4 partial (T-025) — integration test for the
//! tray-route argv parser that restores `--bind` / `--port`. The unit
//! tests in `crates/gwt/src/cli/tray/mod.rs` cover individual cases; this
//! integration test pins the public surface (`parse_tray_argv`,
//! `TrayArgs`, `TrayArgParseError`) so removing or renaming any of them
//! is a visible change.

use std::net::{IpAddr, Ipv4Addr};

use gwt::cli::tray::{parse_tray_argv, TrayArgParseError, TrayArgs};

#[test]
fn parse_tray_argv_matches_default_with_no_flags() {
    let args = parse_tray_argv(&[String::from("gwt")]).expect("empty argv parses");
    assert_eq!(args, TrayArgs::default());
}

#[test]
fn parse_tray_argv_distinguishes_omitted_port_from_explicit_zero() {
    let omitted = parse_tray_argv(&[String::from("gwt")]).expect("empty argv parses");
    let explicit_zero = parse_tray_argv(&[
        String::from("gwt"),
        String::from("--port"),
        String::from("0"),
    ])
    .expect("explicit ephemeral port parses");

    assert_ne!(
        omitted.port, explicit_zero.port,
        "omitted --port must remain distinguishable from explicit --port 0"
    );
}

#[test]
fn parse_tray_argv_restores_external_bind_and_fixed_port() {
    // Exact shape a VPN-reachable remote host should be able to run after
    // SPEC #2920 Phase 4 partial lands. The browser URL emitted to stderr
    // becomes `http://0.0.0.0:60745/` once main.rs forwards these values
    // to `EmbeddedServer::start_with_bind`.
    let argv: Vec<String> = ["gwt", "--bind", "0.0.0.0", "--port", "60745"]
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    let args = parse_tray_argv(&argv).expect("external bind parses");
    assert_eq!(args.bind, IpAddr::V4(Ipv4Addr::UNSPECIFIED));
    assert_eq!(args.port, Some(60745));
}

#[test]
fn parse_tray_argv_surfaces_invalid_input_as_typed_errors() {
    let bad_ip: Vec<String> = ["gwt", "--bind", "not-an-ip"]
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    let err = parse_tray_argv(&bad_ip).expect_err("invalid IP must error");
    assert!(
        matches!(err, TrayArgParseError::InvalidIp(ref v) if v == "not-an-ip"),
        "unexpected error: {err:?}"
    );

    let bad_port: Vec<String> = ["gwt", "--port", "99999"]
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    let err = parse_tray_argv(&bad_port).expect_err("port out of range must error");
    assert!(
        matches!(err, TrayArgParseError::InvalidPort(ref v) if v == "99999"),
        "unexpected error: {err:?}"
    );
}

/// Issue #2791: run the real `gwt` front door with one info flag.
fn run_gwt_front_door(flag: &str) -> std::process::Output {
    gwt_core::process::hidden_command(env!("CARGO_BIN_EXE_gwt"))
        .arg(flag)
        .output()
        .expect("gwt binary runs")
}

#[test]
fn gwt_help_flags_print_usage_to_stdout_and_exit_zero() {
    for flag in ["--help", "-h"] {
        let output = run_gwt_front_door(flag);
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert_eq!(
            output.status.code(),
            Some(0),
            "`gwt {flag}` must exit 0; stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        for expected in [
            "usage: gwt",
            "--bind",
            "--port",
            "--no-tray",
            "--no-open",
            "gwt open",
            "gwtd",
        ] {
            assert!(
                stdout.contains(expected),
                "`gwt {flag}` help must mention `{expected}`; stdout: {stdout}"
            );
        }
    }
}

#[test]
fn gwt_version_flags_print_version_to_stdout_and_exit_zero() {
    for flag in ["--version", "-V"] {
        let output = run_gwt_front_door(flag);
        assert_eq!(
            output.status.code(),
            Some(0),
            "`gwt {flag}` must exit 0; stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim_end(),
            format!("gwt {}", env!("CARGO_PKG_VERSION")),
            "`gwt {flag}` must print `gwt <version>`"
        );
    }
}
