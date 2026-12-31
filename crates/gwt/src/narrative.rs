//! The language of what gwt itself writes to GitHub and the board: the one
//! chosen in the settings, as for the names and the board posts of its agents.
//! A project in English used to get Japanese comments.

/// Whether gwt writes Japanese. Every other language gets English.
pub(crate) fn in_japanese() -> bool {
    #[cfg(test)]
    if let Some(chosen) = tests::CHOSEN.get() {
        return chosen;
    }
    gwt_config::Settings::load().is_ok_and(|settings| settings.ai.effective_language() == "ja")
}

#[cfg(test)]
pub(crate) mod tests {
    use std::cell::Cell;

    thread_local! {
        /// The machine's own language must not decide a test.
        pub(super) static CHOSEN: Cell<Option<bool>> = const { Cell::new(Some(true)) };
    }

    /// `None` reads the settings.
    pub(crate) fn with_japanese<T>(chosen: Option<bool>, body: impl FnOnce() -> T) -> T {
        let before = CHOSEN.replace(chosen);
        let result = body();
        CHOSEN.set(before);
        result
    }

    #[test]
    fn gwt_writes_in_the_language_of_the_settings() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let path = gwt_core::paths::gwt_config_path();
        for (language, japanese) in [("ja", true), ("en", false), ("fr", false)] {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, format!("[ai]\nlanguage = \"{language}\"\n")).unwrap();
            assert_eq!(with_japanese(None, super::in_japanese), japanese);
        }
    }
}
