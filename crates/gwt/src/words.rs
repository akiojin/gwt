//! The words of gwt's own language for what no page shows: the tray menu, the
//! notifications of the computer and the pages GitHub returns to (SPEC
//! screen-languages FR-006). The pages have the same table and the same rules in
//! `web/say.js`; an English sentence without a translation stays English.

use std::{collections::HashMap, sync::OnceLock};

/// The tables as `embedded_web` serves them to the pages.
pub const JAPANESE: &str = include_str!("../web/words/ja.js");
pub const CHINESE: &str = include_str!("../web/words/zh.js");

/// A form with fewer letters fits only numbers, as in `say.js`.
const FEW: usize = 8;

struct Form {
    key: String,
    letters: usize,
    /// The longest piece of text says at once that most sentences are another.
    hint: String,
}

struct Words {
    exact: HashMap<String, String>,
    forms: Vec<Form>,
}

/// The one language of the screens and of what the agents write, `en`,
/// `ja` or `zh` (the simplified script).
pub fn language() -> &'static str {
    gwt_config::Settings::load()
        .map(|settings| settings.ai.effective_language())
        .unwrap_or("en")
}

/// A sentence of gwt in the language it is shown in.
pub fn said(text: &str) -> String {
    match language() {
        "ja" => japanese().look(text),
        "zh" => chinese().look(text),
        _ => text.to_string(),
    }
}

fn japanese() -> &'static Words {
    static WORDS: OnceLock<Words> = OnceLock::new();
    WORDS.get_or_init(|| Words::read(JAPANESE))
}

fn chinese() -> &'static Words {
    static WORDS: OnceLock<Words> = OnceLock::new();
    WORDS.get_or_init(|| Words::read(CHINESE))
}

/// `{0}` and `{0!}`: the text around the slots, and which slot it is.
enum Part<'a> {
    Text(&'a str),
    Slot { number: usize, own: bool },
}

fn parts_of(text: &str) -> Vec<Part<'_>> {
    static SLOT: OnceLock<regex::Regex> = OnceLock::new();
    let slot = SLOT.get_or_init(|| regex::Regex::new(r"\{(\d+)(!?)\}").expect("a fixed pattern"));
    let mut parts = Vec::new();
    let mut end = 0;
    for found in slot.captures_iter(text) {
        let whole = found.get(0).expect("a match has a whole");
        parts.push(Part::Text(&text[end..whole.start()]));
        parts.push(Part::Slot {
            number: found[1].parse().unwrap_or_default(),
            own: !found[2].is_empty(),
        });
        end = whole.end();
    }
    parts.push(Part::Text(&text[end..]));
    parts
}

fn letters(text: &str) -> usize {
    text.chars().filter(|letter| letter.is_alphabetic()).count()
}

impl Words {
    fn read(source: &str) -> Self {
        let section = |from: &str, to: &str| -> HashMap<String, String> {
            let lines = source
                .split_once(from)
                .and_then(|(_, rest)| rest.split_once(to))
                .map_or("", |(lines, _)| lines.trim_end().trim_end_matches(','));
            serde_json::from_str(&format!("{{{lines}}}")).unwrap_or_default()
        };
        let mut exact = section("words: {\n", "\n}, sent: {\n");
        let sent = section("}, sent: {\n", "\n} };");
        let mut forms: Vec<Form> = sent
            .keys()
            .filter_map(|key| {
                let parts = parts_of(key);
                let texts = || {
                    parts.iter().filter_map(|part| match part {
                        Part::Text(text) => Some(*text),
                        Part::Slot { .. } => None,
                    })
                };
                (parts.len() > 1).then(|| Form {
                    letters: texts().map(letters).sum(),
                    hint: texts()
                        .max_by_key(|text| text.len())
                        .unwrap_or_default()
                        .to_string(),
                    key: key.clone(),
                })
            })
            .collect();
        forms.sort_by(|left, right| (right.letters, &left.key).cmp(&(left.letters, &right.key)));
        exact.extend(sent);
        Self { exact, forms }
    }

    fn sentence(&self, text: &str) -> Option<String> {
        if let Some(found) = self.exact.get(text) {
            return Some(found.clone());
        }
        self.forms
            .iter()
            .filter(|form| text.contains(&form.hint))
            .find_map(|form| self.fits(form, text))
    }

    fn fits(&self, form: &Form, text: &str) -> Option<String> {
        let parts = parts_of(&form.key);
        let value = if form.letters < FEW {
            r"([\d.,]+)"
        } else {
            "(.+?)"
        };
        let pattern: String = parts
            .iter()
            .map(|part| match part {
                Part::Text(text) => regex::escape(text),
                Part::Slot { .. } => value.to_string(),
            })
            .collect();
        let found = regex::Regex::new(&format!("(?s)^{pattern}$"))
            .ok()?
            .captures(text)?;
        let mut values = HashMap::new();
        let slots = parts.iter().filter_map(|part| match part {
            Part::Slot { number, .. } => Some(*number),
            Part::Text(_) => None,
        });
        for (index, number) in slots.enumerate() {
            values.insert(number, found[index + 1].to_string());
        }
        Some(
            parts_of(&self.exact[&form.key])
                .into_iter()
                .map(|part| match part {
                    Part::Text(text) => text.to_string(),
                    Part::Slot { number, own } => {
                        let value = values.get(&number).cloned().unwrap_or_default();
                        if own {
                            self.look(&value)
                        } else {
                            value
                        }
                    }
                })
                .collect(),
        )
    }

    /// The last value of a form would take every sentence after it, so a text is
    /// read as one form only when its sentences are not all known by themselves.
    fn look(&self, text: &str) -> String {
        let parts = self.sentences(text);
        match parts {
            Some((parts, true)) => parts,
            parts => self
                .sentence(text)
                .or(parts.map(|(parts, _)| parts))
                .unwrap_or_else(|| text.to_string()),
        }
    }

    /// Several sentences in one text, and whether each of them is known.
    fn sentences(&self, text: &str) -> Option<(String, bool)> {
        static GAP: OnceLock<regex::Regex> = OnceLock::new();
        let gap = GAP
            .get_or_init(|| regex::Regex::new(r"[.!?…](?P<gap> |\n+)").expect("a fixed pattern"));
        let gaps: Vec<_> = gap
            .captures_iter(text)
            .filter_map(|found| found.name("gap"))
            .collect();
        let end = gaps.first()?.start();
        let mut read = self.sentence(&text[..end])?;
        let (mut all, mut translated) = (true, true);
        for (index, gap) in gaps.iter().enumerate() {
            let piece =
                &text[gap.end()..gaps.get(index + 1).map_or(text.len(), |next| next.start())];
            let next = self.sentence(piece);
            // Japanese and Chinese set no space after their own full stop.
            if gap.as_str() != " " || next.is_none() || !translated {
                read.push_str(gap.as_str());
            }
            translated = next.is_some();
            all &= translated;
            read.push_str(next.as_deref().unwrap_or(piece));
        }
        Some((read, all))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn few() -> Words {
        Words::read(
            "globalThis.gwtWords = { lang: \"ja\", words: {\n  \"Home\": \"ホーム\",\n  \"Open the log\": \"ログを開く\",\n}, sent: {\n  \"It stopped: {0}.\": \"止まりました：{0!}。\",\n  \"Needs you ({0})\": \"対応待ち（{0}）\",\n  \"Quit\": \"終了\",\n  \"Try again.\": \"もう一度試してください。\",\n  \"{0} days\": \"{0}日\",\n} };\n",
        )
    }

    #[test]
    fn a_sentence_is_found_as_the_pages_find_it() {
        let words = few();
        for (text, japanese) in [
            ("Quit", "終了"),
            ("Open the log", "ログを開く"),
            ("Home", "ホーム"),
            ("Needs you (3+)", "対応待ち（3+）"),
            ("3 days", "3日"),
            ("Two sunny days", "Two sunny days"),
            ("It stopped: Quit.", "止まりました：終了。"),
            (
                "It stopped: no route. Try again.",
                "止まりました：no route。もう一度試してください。",
            ),
            ("Written by a person", "Written by a person"),
            ("", ""),
        ] {
            assert_eq!(words.look(text), japanese, "{text}");
        }
    }

    #[test]
    fn the_whole_table_is_read() {
        for (words, read) in [(japanese(), "対応待ち（2）"), (chinese(), "待你处理（2）")] {
            assert!(words.exact.len() > 5_000, "{}", words.exact.len());
            assert!(words.forms.len() > 500, "{}", words.forms.len());
            assert_eq!(words.look("Needs you (2)"), read);
        }
    }
}
