//! The language of this computer, which `[ai].language = "auto"` follows.
//!
//! See SPEC-1933 (Phase: System Settings — Output Language) FR-009.
//! Used by `AISettings::effective_language()`, for gwt's own screens as well as
//! for what the agents write.

/// The language of this computer: `Some("ja")` when it is shown in Japanese,
/// `Some("zh")` in Simplified Chinese, `Some("en")` for any other language, and
/// `None` when it says none.
///
/// macOS and Windows keep a list of the languages a person chose. It comes
/// before the environment, which a terminal can set to something else.
pub fn detect_user_locale() -> Option<String> {
    detect_user_locale_from(system_language().as_deref()).or_else(|| {
        let env_values = ["LC_ALL", "LC_MESSAGES", "LANG"].map(std::env::var);
        detect_user_locale_from_env_and_system(
            env_values.iter().map(|value| value.as_deref().ok()),
            None,
        )
    })
}

/// Resolve a preferred language from environment locale candidates first,
/// then a platform/system locale fallback. `C` / `POSIX` values are treated
/// as unavailable so app launch environments like `C.UTF-8` can still use
/// the user's OS language.
pub fn detect_user_locale_from_env_and_system<'a>(
    env_values: impl IntoIterator<Item = Option<&'a str>>,
    system_locale: Option<&str>,
) -> Option<String> {
    for value in env_values {
        if let Some(language) = detect_user_locale_from(value) {
            return Some(language);
        }
    }
    detect_user_locale_from(system_locale)
}

/// Pure: parse a raw locale string into a `"ja"` / `"zh"` / `"en"` / `None`
/// decision. Exposed for testing and for callers that already hold a
/// detected locale string.
pub fn detect_user_locale_from(value: Option<&str>) -> Option<String> {
    let raw = value?.trim();
    if raw.is_empty() {
        return None;
    }
    let lower = raw.to_ascii_lowercase();
    if lower == "c" || lower == "posix" || lower.starts_with("c.") {
        return None;
    }
    let parts: Vec<_> = lower.split(['_', '-', '.', '@']).collect();
    if parts[0] == "ja" {
        return Some("ja".to_string());
    }
    // gwt has the simplified script. `zh-Hans-HK` says it, `zh-TW` does not.
    let traditional = || {
        parts
            .iter()
            .any(|part| matches!(*part, "hant" | "tw" | "hk" | "mo"))
    };
    if parts[0] == "zh" && (parts.contains(&"hans") || !traditional()) {
        return Some("zh".to_string());
    }
    Some("en".to_string())
}

/// The language a person put first on this computer, read once: gwt and its
/// programs start anew after a change there.
fn system_language() -> Option<String> {
    static FOUND: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    FOUND.get_or_init(read_system_language).clone()
}

/// `defaults` prints a list as `(\n    "ja-JP",\n    "en-JP"\n)`.
#[cfg(any(target_os = "macos", test))]
fn first_listed(printed: &str) -> Option<String> {
    printed
        .lines()
        .map(|line| line.trim().trim_end_matches(',').trim_matches('"'))
        .find(|name| name.starts_with(|letter: char| letter.is_ascii_alphabetic()))
        .map(str::to_owned)
}

#[cfg(target_os = "macos")]
// macOS-only lookup; the `defaults` binary does not exist on Windows so no console window can appear.
#[allow(clippy::disallowed_methods)]
fn read_system_language() -> Option<String> {
    let output = std::process::Command::new("defaults")
        .args(["read", "-g", "AppleLanguages"])
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    first_listed(&String::from_utf8_lossy(&output.stdout))
}

#[cfg(windows)]
fn read_system_language() -> Option<String> {
    use windows::{
        core::PWSTR,
        Win32::Globalization::{GetUserPreferredUILanguages, MUI_LANGUAGE_NAME},
    };
    let (mut count, mut length) = (0, 0);
    // SAFETY: without a buffer the call only answers how long one has to be.
    unsafe { GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, None, &mut length) }
        .ok()?;
    let mut names = vec![0_u16; length as usize];
    // SAFETY: `names` holds `length` units, as the call asked for.
    unsafe {
        GetUserPreferredUILanguages(
            MUI_LANGUAGE_NAME,
            &mut count,
            Some(PWSTR(names.as_mut_ptr())),
            &mut length,
        )
    }
    .ok()?;
    names
        .split(|unit| *unit == 0)
        .find(|name| !name.is_empty())
        .map(String::from_utf16_lossy)
}

#[cfg(not(any(target_os = "macos", windows)))]
fn read_system_language() -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simplified_chinese_is_chinese_and_the_traditional_script_is_not() {
        for name in [
            "zh",
            "zh-CN",
            "zh_CN.UTF-8",
            "zh-Hans-JP",
            "zh-Hans-HK",
            "zh-SG",
        ] {
            assert_eq!(
                detect_user_locale_from(Some(name)).as_deref(),
                Some("zh"),
                "{name}"
            );
        }
        for name in ["zh-TW", "zh_HK.UTF-8", "zh-Hant-JP", "zh-MO"] {
            assert_eq!(
                detect_user_locale_from(Some(name)).as_deref(),
                Some("en"),
                "{name}"
            );
        }
    }

    #[test]
    fn the_first_language_of_a_mac_counts() {
        let first = first_listed("(\n    \"ja-JP\",\n    \"en-JP\"\n)\n");
        assert_eq!(
            detect_user_locale_from(first.as_deref()).as_deref(),
            Some("ja")
        );
        let first = first_listed("(\n    \"en-JP\",\n    \"ja-JP\"\n)\n");
        assert_eq!(
            detect_user_locale_from(first.as_deref()).as_deref(),
            Some("en")
        );
        assert_eq!(first_listed("(\n)\n"), None);
    }

    #[test]
    fn ja_jp_utf8_resolves_to_ja() {
        assert_eq!(
            detect_user_locale_from(Some("ja_JP.UTF-8")).as_deref(),
            Some("ja")
        );
    }

    #[test]
    fn ja_dash_jp_resolves_to_ja() {
        assert_eq!(
            detect_user_locale_from(Some("ja-JP")).as_deref(),
            Some("ja")
        );
    }

    #[test]
    fn bare_ja_resolves_to_ja() {
        assert_eq!(detect_user_locale_from(Some("ja")).as_deref(), Some("ja"));
    }

    #[test]
    fn en_us_resolves_to_en() {
        assert_eq!(
            detect_user_locale_from(Some("en_US.UTF-8")).as_deref(),
            Some("en")
        );
    }

    #[test]
    fn c_locale_returns_none() {
        assert_eq!(detect_user_locale_from(Some("C")).as_deref(), None);
        assert_eq!(detect_user_locale_from(Some("c")).as_deref(), None);
        assert_eq!(detect_user_locale_from(Some("C.UTF-8")).as_deref(), None);
    }

    #[test]
    fn posix_locale_returns_none() {
        assert_eq!(detect_user_locale_from(Some("POSIX")).as_deref(), None);
        assert_eq!(detect_user_locale_from(Some("posix")).as_deref(), None);
    }

    #[test]
    fn empty_or_none_returns_none() {
        assert_eq!(detect_user_locale_from(Some("")).as_deref(), None);
        assert_eq!(detect_user_locale_from(Some("   ")).as_deref(), None);
        assert_eq!(detect_user_locale_from(None).as_deref(), None);
    }

    #[test]
    fn other_languages_resolve_to_en() {
        assert_eq!(
            detect_user_locale_from(Some("ko_KR.UTF-8")).as_deref(),
            Some("en")
        );
        assert_eq!(
            detect_user_locale_from(Some("fr_FR")).as_deref(),
            Some("en")
        );
        assert_eq!(
            detect_user_locale_from(Some("de-DE")).as_deref(),
            Some("en")
        );
    }

    #[test]
    fn ja_with_modifier_resolves_to_ja() {
        assert_eq!(
            detect_user_locale_from(Some("ja_JP@cjknarrow")).as_deref(),
            Some("ja")
        );
    }

    #[test]
    fn c_utf8_env_can_fall_back_to_system_locale() {
        assert_eq!(
            detect_user_locale_from_env_and_system(
                [Some("C.UTF-8"), None, Some("C.UTF-8")],
                Some("ja_JP")
            )
            .as_deref(),
            Some("ja")
        );
    }
}
