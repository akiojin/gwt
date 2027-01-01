//! Hides the folders of a person in what a tool says of its own failure.
//!
//! A folder can have spaces in its name, and then nothing tells for sure where
//! it ends. Between quotes it ends at the quote. Without them every word up to
//! a later part of the folder belongs to it. What could be either a name or the
//! rest of the sentence is hidden, but for reasons and codes from a fixed list:
//! they name nobody (pm-conversation-home FR-074).

use std::sync::OnceLock;

use regex::Regex;

/// Without a space, so that a rule for `NAME=value` takes it whole.
const MARK: &str = "[REDACTED_PATH]";
const SHOWN: &str = "[REDACTED PATH]";

fn re(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("a fixed pattern"))
}

/// Where a folder of a person begins, up to the name in it.
fn begins() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    re(
        &RE,
        concat!(
            // A reply inside a reply writes the end of a line as `\n`.
            r"(?:^|[^A-Za-z0-9_./~\\-]|\\[nrt])(?P<path>(?:file://)?(?:",
            r"[A-Za-z]:[\\/]+Users[\\/]+",
            // The name of another computer, also as a reply inside a reply
            // writes it: every `\` twice.
            r"|\\{2,4}[\p{L}\p{N}_.$-]+\\{1,2}",
            // A Windows disk as WSL and Git Bash name it.
            r"|/(?:mnt/)?[A-Za-z]/Users/",
            r"|/(?:Users|home|Volumes|private|root|var/folders)/",
            r"|~[\p{L}\p{N}_.-]*[\\/]))",
        ),
    )
}

/// Reasons and codes that say nothing of a person, wherever they stand.
fn reasons() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    re(
        &RE,
        concat!(
            r"(?i)\(?(?-u:\b)(?:os error \d+\)?|(?:http|status|code|error|exit)(?: code)?[ :]+\d{1,3}",
            r"|[45]\d\d|permission denied|access (?:is )?denied|operation not permitted",
            r"|no such file or directory|(?:is )?not found|does not exist|file exists",
            r"|(?:is |not )a directory|read-only file system|no space left on device",
            r"|too many open files|timed out|timeout|connection (?:refused|reset|closed|lost)",
            r"|stream disconnected|unauthorized|forbidden|failed|denied)(?-u:\b)\)?",
            r"|[をがはにへの]?(?:開けません|読めません|書けません|書き込めません|見つかりません",
            r"|存在しません|ありません|できません|失敗しました|拒否されました)",
        ),
    )
}

/// Words with which the sentence goes on after a folder.
fn goes_on() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    re(
        &RE,
        concat!(
            r"^(?:(?:is|was|are|were|has|had|does|did|cannot|can|could|must|should|exists|already",
            r"|because|while|when|after|before|to|from|with|for|at|on|in|by)(?:n't)?",
            r"(?:[^\p{L}\p{N}]|$)|を)",
        ),
    )
}

/// The words of `text` with where each begins.
fn words(text: &str) -> impl Iterator<Item = (usize, &str)> {
    (text.split_whitespace())
        .map(move |word| (word.as_ptr() as usize - text.as_ptr() as usize, word))
}

fn is_separator(c: char) -> bool {
    matches!(c, '/' | '\\')
}

/// Whether `word` is a folder or an address of its own.
fn begins_another(word: &str) -> bool {
    let word = word.trim_start_matches(['(', '[', '{', '<']);
    word.contains("://")
        || ["/", "\\", "~/", "./", "../"]
            .iter()
            .any(|start| word.starts_with(start))
        || matches!(word.as_bytes(), [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic())
}

/// Whether `word` ends with the name of a file.
fn names_a_file(word: &str) -> bool {
    let name = word.rsplit(is_separator).next().unwrap_or(word);
    name.trim_end_matches('.')
        .rsplit_once('.')
        .is_some_and(|(name, kind)| {
            !name.is_empty()
                && (1..=8).contains(&kind.len())
                && kind.bytes().all(|b| b.is_ascii_alphanumeric())
        })
}

/// Whether the next word of `rest` is a later part of the same folder.
fn goes_on_as_a_folder(rest: &str) -> bool {
    (words(rest).next())
        .is_some_and(|(_, word)| word.contains(is_separator) && !begins_another(word))
}

/// Where the folder surely is over, whatever its name: `: `, `:10`, `; `, `, `,
/// a quote, the end of a Japanese sentence, or where the text was cut.
fn surely_over(text: &str) -> usize {
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let next = chars.peek().map(|(_, next)| *next);
        let over = match c {
            ':' => next.is_none_or(|next| next.is_whitespace() || next.is_ascii_digit()),
            ';' => next.is_none_or(char::is_whitespace),
            // `Last, First/…`: the folder goes on behind the comma.
            ',' => next.is_none_or(char::is_whitespace) && !goes_on_as_a_folder(&text[at + 1..]),
            // The name can have one: O'Hara.
            '\'' | '’' => !next.is_some_and(char::is_alphanumeric),
            '"' | '`' | '“' | '”' | '「' | '」' | '『' | '』' | '。' | '、' | '：' | '；' | '…' => {
                true
            }
            _ => false,
        };
        if over {
            return at;
        }
    }
    text.len()
}

/// Where a sentence ends. An initial and a title end none.
fn sentence_end(text: &str) -> Option<usize> {
    words(text).find_map(|(at, word)| {
        let said = word.strip_suffix(['.', '!', '?'])?;
        let title =
            said.chars().count() < 2 || ["Dr", "Mr", "Ms", "Mrs", "St", "Jr", "Sr"].contains(&said);
        (!title).then_some(at + said.len())
    })
}

/// How much of `text`, which goes on after where a folder begins, is hidden,
/// and the reasons in it.
fn hidden(text: &str, before: Option<char>) -> (usize, Vec<&str>) {
    let told =
        |part: std::ops::Range<usize>| reasons().find_iter(&text[part]).map(|found| found.as_str());
    let closes = match before {
        Some(quote @ ('"' | '\'' | '`')) => Some(quote),
        Some('“') => Some('”'),
        Some('‘') => Some('’'),
        Some('「') => Some('」'),
        Some('『') => Some('』'),
        Some('<') => Some('>'),
        _ => None,
    };
    if let Some(closes) = closes {
        let close = text.char_indices().find(|(at, c)| {
            let next = text[at + c.len_utf8()..].chars().next();
            *c == closes && !(matches!(c, '\'' | '’') && next.is_some_and(char::is_alphanumeric))
        });
        if let Some((close, _)) = close {
            return (close, Vec::new());
        }
        // The quote was cut away.
        let end = text.find('…').unwrap_or(text.len());
        let end = text[..end].trim_end().len();
        return (end, told(0..end).collect());
    }

    let text = &text[..surely_over(text)];
    let mut kept = Vec::new();
    // A space can stand right after where the folders begin.
    let (mut from, mut word) = words(text).next().unwrap_or_default();
    loop {
        let end = from + word.len();
        // `)` without its `(` closes what stands before the folder.
        if word.ends_with(')') && !word.contains('(') {
            return (end - 1, kept);
        }
        let file = word.contains(is_separator) && names_a_file(word);
        let rest = &text[end..];
        let next = words(rest).next().map(|(_, next)| next);
        let sentence = |next: &str| {
            goes_on().is_match(next)
                || next.contains("://")
                || reasons()
                    .find(rest.trim_start())
                    .is_some_and(|found| found.start() == 0)
        };
        if file && next.is_none_or(|next| word.ends_with('.') || sentence(next)) {
            return (from + word.trim_end_matches('.').len(), kept);
        }
        // A later part of the same folder.
        let later = words(rest)
            .take_while(|(_, word)| !begins_another(word))
            .find(|(_, word)| word.contains(is_separator));
        if let Some((at, part)) = later {
            kept.extend(told(end..end + at));
            (from, word) = (end + at, part);
            continue;
        }
        if file && !next.is_some_and(names_a_file) {
            return (end, kept);
        }
        // It can end anywhere from here on. Japanese puts no space before the
        // rest of the sentence.
        let name = word.rfind(is_separator).map_or(0, |at| at + 1);
        let in_name = reasons()
            .find_iter(&word[name..])
            .find(|found| !found.as_str().is_ascii());
        if let Some(found) = in_name {
            let end = from + name + found.start();
            return (text[..end].trim_end().len(), kept);
        }
        let over = [
            reasons().find(rest).map(|found| found.start()),
            words(rest)
                .find(|(_, word)| goes_on().is_match(word) || begins_another(word))
                .map(|(at, _)| at),
            sentence_end(rest),
        ];
        let over = over.into_iter().flatten().min().unwrap_or(rest.len());
        let end = text[..end + over].trim_end().len();
        return (from + text[from..end].trim_end_matches('.').len(), kept);
    }
}

pub(super) fn without_folders(text: &str) -> String {
    let mut shown = String::new();
    let mut rest = text;
    while let Some(found) = begins().captures(rest) {
        let path = found.name("path").expect("always there");
        shown.push_str(&rest[..path.start()]);
        let before = rest[..path.start()].chars().next_back();
        let line = rest[path.end()..]
            .split(['\n', '\r'])
            .next()
            .unwrap_or_default();
        let (len, reasons) = hidden(line, before);
        shown.push_str(MARK);
        for reason in reasons {
            shown.push(' ');
            shown.push_str(reason);
        }
        rest = &rest[path.end() + len..];
    }
    shown + rest
}

/// The mark as a person reads it.
pub(super) fn readable(text: &str) -> String {
    text.replace(MARK, SHOWN)
}

#[cfg(test)]
mod tests {
    use super::super::masked_failure;

    const PATH: &str = "[REDACTED PATH]";

    /// What is told, and what a person reads. `*` stands for a hidden folder.
    /// Every name is made up.
    fn check(cases: &[(&str, &str)]) {
        let wrong: Vec<_> = cases
            .iter()
            .filter_map(|(told, shown)| {
                let (now, shown) = (masked_failure(told), shown.replace('*', PATH));
                (now != shown).then(|| format!("{told}\n  is     {now}\n  not    {shown}"))
            })
            .collect();
        assert!(
            wrong.is_empty(),
            "{} of {}:\n{}",
            wrong.len(),
            cases.len(),
            wrong.join("\n")
        );
    }

    #[test]
    fn a_folder_with_a_space_is_hidden_whole_between_quotes() {
        check(&[
            (
                r#"open "/Users/Foo Bar/.codex/auth.json": denied"#,
                r#"open "*": denied"#,
            ),
            ("open '/Users/Foo Bar/x y.json' failed", "open '*' failed"),
            ("open '/Users/Foo O'Bar/x' failed", "open '*' failed"),
            ("open `/home/Foo Bar` failed", "open `*` failed"),
            (
                r#"{"path":"C:\\Users\\Foo Bar\\x","code":13}"#,
                r#"{"path":"*","code":13}"#,
            ),
            (
                "「/Users/山田 太郎/設定.json」を開けません",
                "「*」を開けません",
            ),
            ("see “/Users/Foo Bar/x” now", "see “*” now"),
            // Without the quotes these would end earlier.
            (
                r#"open "/Users/Foo, Bar/x: y.json" failed"#,
                r#"open "*" failed"#,
            ),
            ("open '/Users/Foo to Bar': gone", "open '*': gone"),
            ("「/Users/山田、太郎」が開けません", "「*」が開けません"),
        ]);
    }

    #[test]
    fn a_folder_with_a_space_is_hidden_whole_without_quotes() {
        check(&[
            (
                "/Users/Foo Bar/.codex/auth.json: Permission denied (os error 13)",
                "*: Permission denied (os error 13)",
            ),
            (
                "cannot read /home/Foo Bar Baz/a b/c.toml, try again",
                "cannot read *, try again",
            ),
            (
                r"C:\Users\Foo Bar\.codex\auth.json is in use",
                "* is in use",
            ),
            (r"C:/Users/Foo Bar/x.json; stopped", "*; stopped"),
            (
                "/Volumes/Foo Bar/x.json Permission denied",
                "* Permission denied",
            ),
            ("file:///Users/Foo Bar/x.json: denied", "*: denied"),
            (
                "CODEX_HOME=/Users/Foo Bar/.codex: denied",
                "CODEX_HOME=[REDACTED] denied",
            ),
            ("/Users/O'Bar/x.json: denied", "*: denied"),
            ("/Users/F. Bar/x.json: denied", "*: denied"),
            ("/Users/Foo Bar (Work)/x.json: denied", "*: denied"),
            ("(/Users/Foo Bar/x) is missing", "(*) is missing"),
            (
                "moved /Users/Foo Bar/a.txt to /Users/Foo Bar/b.txt: denied",
                "moved * to *: denied",
            ),
            (
                "/Users/Foo Bar/src/lib.rs:10:5: unknown name",
                "*:10:5: unknown name",
            ),
            (
                "/Users/Foo Bar/x.json\nThe next line stays.",
                "*\nThe next line stays.",
            ),
        ]);
    }

    #[test]
    fn a_japanese_folder_is_hidden_whole() {
        check(&[
            ("/Users/山田 太郎/設定.json を開けません", "* を開けません"),
            (
                "/Users/山田　太郎/設定.json：権限がありません",
                "*：権限がありません",
            ),
            (
                "場所/Users/山田 太郎/設定.json。やり直してください",
                "場所*。やり直してください",
            ),
            ("/Users/山田 太郎が見つかりません", "*が見つかりません"),
            ("/Users/山田太郎を開けません", "*を開けません"),
            ("/Users/山田 はるか", "*"),
        ]);
    }

    /// Nothing tells where the name ends. What is known to be a reason stays,
    /// and what could be a name goes.
    #[test]
    fn where_the_end_of_a_folder_is_unclear_the_reason_stays() {
        check(&[
            (
                "/Users/Foo Bar Permission denied (os error 13)",
                "* Permission denied (os error 13)",
            ),
            (
                "/Users/Foo Bar: No such file or directory",
                "*: No such file or directory",
            ),
            ("/Users/Foo Bar is not readable", "* is not readable"),
            ("/Users/Foo Bar HTTP 503", "* HTTP 503"),
            (
                "/Users/Foo Bar status 401 Unauthorized",
                "* status 401 Unauthorized",
            ),
            ("/Users/Foo Bar. Try again", "*. Try again"),
            ("/Users/Foo Bar", "*"),
            ("/Users/Foo Bar Baz qux", "*"),
            // A later part of a folder hides what is between. Its reason stays.
            ("/Users/Foo Bar timed out near a/b", "* timed out"),
        ]);
    }

    #[test]
    fn a_folder_that_was_cut_is_hidden_to_the_end() {
        check(&[
            (
                "500 connection lost /Users/Foo Bar …",
                "500 connection lost * …",
            ),
            (
                "500 connection lost /Users/Foo …",
                "500 connection lost * …",
            ),
            (r#"500 open "/Users/Foo Bar/.co"#, r#"500 open "*"#),
            (
                "500 open '/Users/Foo Bar/x timed out",
                "500 open '* timed out",
            ),
            (r"500 open C:\Users\Foo Ba", "500 open *"),
        ]);
    }

    /// Nothing but a space stands behind where the folders of people begin.
    /// The word after it can still be a name.
    #[test]
    fn a_space_right_after_the_start_of_a_folder_is_no_reason_to_fall() {
        check(&[
            ("/Users/ 山田", "*"),
            (r"C:\Users\ 山田", "*"),
            ("~/ を開けません", "* を開けません"),
            ("/home/ が見つかりません", "* が見つかりません"),
            ("/home/\u{3000}>", "*"),
            ("write to ~/ · check", "write to *"),
            ("(/Users/ foo)", "(*)"),
            ("/Users/ a/x.json", "*"),
            ("/Users/ ", "* "),
            ("/Users/", "*"),
        ]);
    }

    /// `Last, First` is a name of a person's folder on Windows. The comma ends
    /// nothing where the next word is a later part of the same folder.
    #[test]
    fn a_comma_in_a_name_ends_no_folder_that_goes_on_behind_it() {
        check(&[
            (
                r"C:\Users\Smith, John\.codex\auth.json: Access is denied. (os error 5)",
                "*: Access is denied. (os error 5)",
            ),
            ("open /Users/Smith, John/x.json: denied", "open *: denied"),
            ("/home/Smith, John/notes and more/x.toml, try again", "*, try again"),
            // What comes after this comma is the sentence.
            ("cannot read /Users/Foo Bar/x.toml, try again", "cannot read *, try again"),
            ("/Users/Foo Bar, see https://example.test/help", "*, see https://example.test/help"),
        ]);
    }

    /// A reply inside a reply writes the end of a line as two signs, and a
    /// Windows folder is told in more than one way.
    #[test]
    fn a_folder_is_found_after_a_written_line_end_and_on_windows_in_every_form() {
        check(&[
            (
                r"failed\n/Users/someone/.codex/auth.json",
                r"failed\n*",
            ),
            (r"failed\r\n\t/home/someone/x.json: denied", r"failed\r\n\t*: denied"),
            ("/mnt/c/Users/Foo Bar/x.json: denied", "*: denied"),
            ("/c/Users/someone/x.json: denied", "*: denied"),
            (
                r#"{"path":"\\\\fileserver\\home\\Foo Bar\\x"}"#,
                r#"{"path":"*"}"#,
            ),
            (r"\\fileserver\home\Foo Bar\x.json: denied", "*: denied"),
        ]);
    }

    /// Every made-up name in every place of a sentence: no part of a name is
    /// left, and the reason is.
    #[test]
    fn no_part_of_a_name_is_left_and_the_reason_is() {
        let names = [
            "Foo Quux",
            "Foo van der Quux",
            "Foo  Quux",
            "F. Quux",
            "Foo O'Quux",
            "Foo Quux (Work)",
            "Foo and Quux",
            "Foo.Bar Quux",
            "フー クックス",
            "フー　クックス",
        ];
        let roots = [
            "/Users/",
            "/home/",
            "/Volumes/",
            "file:///Users/",
            r"C:\Users\",
            r"C:\\Users\\",
            "~",
        ];
        let inside = ["", "/.codex/auth.json", "/a b/c d.toml", "/a b"];
        let around = [
            ("open ", ": Permission denied"),
            ("open ", " Permission denied"),
            ("open \"", "\": Permission denied"),
            ("open '", "' (Permission denied)"),
            ("open \"", " Permission denied"),
            ("(", ") Permission denied"),
            ("HTTP 503 ", " is not there: Permission denied"),
            ("「", "」: Permission denied"),
            ("場所", "。Permission denied"),
        ];
        let mut tried = 0;
        for name in names {
            for root in roots {
                for inside in inside {
                    for (before, after) in around {
                        if root == "~" && inside.is_empty() {
                            continue;
                        }
                        let (name, inside) = match root {
                            "~" => ("foo", format!("/{name}{inside}")),
                            _ => (name, inside.to_owned()),
                        };
                        let inside = match root.contains('\\') {
                            true => inside.replace('/', "\\"),
                            false => inside,
                        };
                        let told = format!("{before}{root}{name}{inside}{after}");
                        let shown = masked_failure(&told);
                        tried += 1;
                        assert!(shown.contains("Permission denied"), "{told}\n{shown}");
                        assert!(shown.contains(PATH), "{told}\n{shown}");
                        assert!(shown.starts_with(before), "{told}\n{shown}");
                        for part in [
                            "Foo",
                            "foo",
                            "Quux",
                            "der",
                            "フー",
                            "クックス",
                            "auth",
                            ".toml",
                        ] {
                            assert!(!shown.contains(part), "{told}\n{shown}");
                        }
                    }
                }
            }
        }
        assert_eq!(tried, 10 * (6 * 4 + 3) * 9);
    }

    #[test]
    fn ordinary_words_of_a_failure_stay() {
        for told in [
            "stream disconnected before completion: a b c d",
            "Either a or b is off. See docs/perf/README.md and crates/gwt/src/lib.rs",
            "GET https://example.test/home/status returned 503 Service Unavailable",
            "/usr/local/bin/codex is not in /opt/a b/c",
            "The home folder / the Users folder is full: 1 / 2",
            "設定を開けません。もう一度 試してください",
            "You've hit your usage limit. Upgrade to Pro or try again at 3:45 PM.",
        ] {
            assert_eq!(masked_failure(told), told);
        }
        check(&[
            ("/Users/foo/x.json exploded, a b c", "* exploded, a b c"),
            (
                "/Users/foo/x.json is not in docs/list",
                "* is not in docs/list",
            ),
            ("a b /Users/foo/x.json: c d e", "a b *: c d e"),
        ]);
    }
}
