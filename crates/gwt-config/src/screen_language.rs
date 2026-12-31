//! The language of gwt's own screens, menus and notifications (SPEC
//! screen-languages). It is not the language agents write in, which is
//! [`crate::AISettings::effective_language`].

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum ScreenLanguage {
    #[default]
    English,
    Japanese,
    SimplifiedChinese,
}

impl ScreenLanguage {
    /// As a page names it in `lang`.
    pub fn tag(self) -> &'static str {
        match self {
            Self::English => "en",
            Self::Japanese => "ja",
            Self::SimplifiedChinese => "zh-Hans",
        }
    }

    pub fn from_tag(tag: &str) -> Option<Self> {
        [Self::English, Self::Japanese, Self::SimplifiedChinese]
            .into_iter()
            .find(|language| language.tag().eq_ignore_ascii_case(tag.trim()))
    }

    /// The first of a person's languages that gwt has. All of Chinese is read
    /// in the one form gwt has of it.
    pub fn preferred<'a>(wanted: impl IntoIterator<Item = &'a str>) -> Self {
        wanted
            .into_iter()
            .find_map(|name| {
                let name = name.trim().to_ascii_lowercase();
                match name.split(['_', '-', '.', '@']).next()? {
                    "ja" => Some(Self::Japanese),
                    "zh" => Some(Self::SimplifiedChinese),
                    "en" => Some(Self::English),
                    _ => None,
                }
            })
            .unwrap_or_default()
    }

    /// The language of this computer, read once: changing it there takes a new
    /// sign-in or a new start of its programs too.
    pub fn of_this_computer() -> Self {
        static FOUND: std::sync::OnceLock<ScreenLanguage> = std::sync::OnceLock::new();
        *FOUND.get_or_init(|| Self::preferred(system_languages().iter().map(String::as_str)))
    }
}

/// `defaults` prints a list as `(\n    "ja-JP",\n    "en-JP"\n)`.
#[cfg(any(target_os = "macos", test))]
fn listed(printed: &str) -> Vec<String> {
    printed
        .lines()
        .map(|line| line.trim().trim_end_matches(',').trim_matches('"'))
        .filter(|name| name.starts_with(|letter: char| letter.is_ascii_alphabetic()))
        .map(str::to_owned)
        .collect()
}

#[cfg(target_os = "macos")]
// macOS-only lookup; the `defaults` binary does not exist on Windows so no console window can appear.
#[allow(clippy::disallowed_methods)]
fn system_languages() -> Vec<String> {
    std::process::Command::new("defaults")
        .args(["read", "-g", "AppleLanguages"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| listed(&String::from_utf8_lossy(&output.stdout)))
        .unwrap_or_default()
}

#[cfg(windows)]
fn system_languages() -> Vec<String> {
    use windows::{
        core::PWSTR,
        Win32::Globalization::{GetUserPreferredUILanguages, MUI_LANGUAGE_NAME},
    };
    let (mut count, mut length) = (0, 0);
    // SAFETY: without a buffer the call only answers how long one has to be.
    if unsafe { GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, None, &mut length) }
        .is_err()
    {
        return Vec::new();
    }
    let mut names = vec![0_u16; length as usize];
    // SAFETY: `names` holds `length` units, as the call asked for.
    if unsafe {
        GetUserPreferredUILanguages(
            MUI_LANGUAGE_NAME,
            &mut count,
            Some(PWSTR(names.as_mut_ptr())),
            &mut length,
        )
    }
    .is_err()
    {
        return Vec::new();
    }
    names
        .split(|unit| *unit == 0)
        .filter(|name| !name.is_empty())
        .map(String::from_utf16_lossy)
        .collect()
}

#[cfg(not(any(target_os = "macos", windows)))]
fn system_languages() -> Vec<String> {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .filter_map(|name| std::env::var(name).ok())
        .find(|value| !value.is_empty())
        .into_iter()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_computer_gets_the_first_of_its_languages_that_gwt_has() {
        use ScreenLanguage::*;
        for (wanted, language) in [
            (vec!["ja-JP", "en-JP"], Japanese),
            (vec!["fr-FR", "zh-Hans-CN", "en"], SimplifiedChinese),
            (vec!["zh_TW.UTF-8"], SimplifiedChinese),
            (vec!["en-US", "ja-JP"], English),
            (vec!["C.UTF-8"], English),
            (vec!["de-DE"], English),
            (vec![], English),
        ] {
            assert_eq!(ScreenLanguage::preferred(wanted.clone()), language, "{wanted:?}");
        }
    }

    #[test]
    fn the_languages_of_a_mac_are_read_in_their_order() {
        assert_eq!(
            listed("(\n    \"ja-JP\",\n    \"en-JP\",\n    fr\n)\n"),
            ["ja-JP", "en-JP", "fr"]
        );
    }

    #[test]
    fn a_tag_names_one_language() {
        for language in [
            ScreenLanguage::English,
            ScreenLanguage::Japanese,
            ScreenLanguage::SimplifiedChinese,
        ] {
            assert_eq!(ScreenLanguage::from_tag(language.tag()), Some(language));
        }
        assert_eq!(ScreenLanguage::from_tag("auto"), None);
    }
}
