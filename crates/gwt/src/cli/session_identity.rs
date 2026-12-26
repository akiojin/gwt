//! What an operation answers when its caller has no gwt session identity
//! (session-start FR-005): that it has none, and how to get one inside gwt.

/// `operation` is what was refused; `variable` is the part of the identity it
/// did not find.
pub(crate) fn missing(operation: &str, variable: &str) -> String {
    format!(
        "{operation} requires {variable}, and this terminal has none, so nothing was changed. \
         Only gwt gives an agent its session. To get one, end this agent and choose \
         \"Restart agent\" in its gwt window, which continues its conversation, or start the \
         task again from its Issue. Do not set the variable by hand."
    )
}

#[cfg(test)]
mod tests {
    use crate::cli::TestEnv;
    use gwt_core::test_support::ScopedEnvOverride;

    /// session-start AC-003: the refusal names what is missing and a step
    /// that ends inside gwt.
    #[test]
    fn a_terminal_without_a_session_is_told_how_to_get_one() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _session = ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_ID_ENV);
        let _pane = ScopedEnvOverride::unset(gwt_agent::GWT_PANE_WS_URL_ENV);
        let dir = tempfile::tempdir().unwrap();
        let session = gwt_agent::GWT_SESSION_ID_ENV;
        for (operation, params, variable) in [
            ("verify.run", r#"{"commands":["git --version"]}"#, session),
            ("verify.status", "{}", session),
            ("execution.complete", "{}", session),
            ("execution.continue", r#"{"operation_id":"op-1"}"#, session),
            ("intake.outcome.record", r#"{"kind":"no_action"}"#, session),
            ("workflow.bypass", r#"{"mode":"chore"}"#, session),
            (
                "pane.send",
                r#"{"text":"hello"}"#,
                gwt_agent::GWT_PANE_WS_URL_ENV,
            ),
        ] {
            let mut env = TestEnv::new(dir.path().to_path_buf());
            env.stdin =
                format!(r#"{{"schema_version":1,"operation":"{operation}","params":{params}}}"#);
            let code = crate::cli::json_envelope::dispatch(&mut env, "gwtd");
            let answer = String::from_utf8_lossy(&env.stdout).into_owned();
            assert_ne!(code, 0, "{operation}: {answer}");
            for said in [variable, "Restart agent", "from its Issue"] {
                assert!(answer.contains(said), "{operation}: {said}: {answer}");
            }
        }
    }
}
