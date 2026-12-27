//! One JSON envelope handed to the gwt command from PowerShell.
//!
//! PowerShell has no heredoc, so an agent on Windows pipes a literal string
//! into the command instead (Issue #8509). Only a whole command text of that
//! one shape is read here: a literal, a pipe, the command and nothing else.
//! Everything a gate would have to judge — a second command, an argument, a
//! redirection, an expansion — makes it unreadable, so the gates keep
//! refusing it. The shell that will run the text is not known here, so the
//! literal must be one for a POSIX shell as well.

use std::borrow::Cow;

/// PowerShell reads the typographic single quotes as quotes too.
const SINGLE_QUOTES: [char; 5] = ['\'', '\u{2018}', '\u{2019}', '\u{201a}', '\u{201b}'];

/// What the documented form sets first: Windows PowerShell otherwise pipes
/// every character outside ASCII as `?`.
pub(super) const UTF8_PIPE: &str = "$OutputEncoding = [System.Text.UTF8Encoding]::new($false)";

/// The text a PowerShell command pipes into the gwt command, when that is all
/// the command does.
pub(super) fn payload(command: &str) -> Option<Cow<'_, str>> {
    let command = command.trim();
    let command = match command.strip_prefix(UTF8_PIPE) {
        Some(rest) => rest
            .trim_start_matches([' ', '\t', '\r'])
            .strip_prefix([';', '\n'])?
            .trim_start(),
        None => command,
    };
    let (payload, rest) = here_string(command).or_else(|| single_quoted(command))?;
    let receiver = rest.trim_start_matches([' ', '\t']).strip_prefix('|')?;
    // A line may end after a pipe.
    is_gwt_command(receiver.trim_start()).then_some(payload)
}

/// `@'`, the lines as they are, `'@` at the start of a line.
fn here_string(command: &str) -> Option<(Cow<'_, str>, &str)> {
    let rest = command.strip_prefix("@'")?;
    let (header, body) = rest.split_once('\n')?;
    if !header.trim().is_empty() {
        return None;
    }
    let mut start = 0;
    for line in body.split_inclusive('\n') {
        if let Some(rest) = line.strip_prefix("'@") {
            let payload = body[..start].trim_end_matches(['\r', '\n']);
            return Some((payload.into(), &body[start + line.len() - rest.len()..]));
        }
        // A lone carriage return ends a line for PowerShell, a typographic
        // quote can close there as well, and any plain quote ends the literal
        // for a POSIX shell.
        if line.trim_end_matches(['\r', '\n']).contains(['\r', '\''])
            || line.starts_with(SINGLE_QUOTES)
        {
            return None;
        }
        start += line.len();
    }
    None
}

/// `'…'`, where a doubled quote is one quote.
fn single_quoted(command: &str) -> Option<(Cow<'_, str>, &str)> {
    let body = command.strip_prefix('\'')?;
    let mut text = String::new();
    let mut chars = body.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        if !SINGLE_QUOTES.contains(&ch) {
            text.push(ch);
        } else if chars
            .peek()
            .is_some_and(|(_, next)| SINGLE_QUOTES.contains(next))
        {
            text.push(ch);
            chars.next();
        } else {
            return Some((text.into(), &body[index + ch.len_utf8()..]));
        }
    }
    None
}

/// The command by name, by its literal full path, or by the variable gwt sets
/// for its agents. Only the call operator runs a quoted path or a variable.
fn is_gwt_command(text: &str) -> bool {
    let (called, name) = match text.strip_prefix('&') {
        Some(name) => (true, name.trim_start_matches([' ', '\t'])),
        None => (false, text),
    };
    if called && matches!(name, "$env:GWT_BIN_PATH" | "\"$env:GWT_BIN_PATH\"") {
        return true;
    }
    let quoted = ['\'', '"']
        .into_iter()
        .find_map(|quote| name.strip_prefix(quote)?.strip_suffix(quote));
    if quoted.is_some() && !called {
        return false;
    }
    let path = quoted.unwrap_or(name);
    let literal = path.chars().all(|ch| {
        ch.is_alphanumeric()
            || matches!(ch, '/' | '\\' | ':' | '.' | '_' | '-')
            || (matches!(ch, ' ' | '(' | ')') && quoted.is_some())
    });
    let bare = !path.contains(['/', '\\', ':']);
    let mut drive = path.chars();
    let absolute = path.starts_with('/')
        || (drive.next().is_some_and(|ch| ch.is_ascii_alphabetic())
            && drive.next() == Some(':')
            && matches!(drive.next(), Some('/' | '\\')));
    literal
        && (bare || absolute)
        && super::executed_commands::command_name(&path.to_ascii_lowercase()) == "gwtd"
}

/// How `binary` is called with one envelope from PowerShell, as [`payload`]
/// reads it back.
pub(super) fn example(binary: Option<&str>, envelope: &str) -> String {
    let form = |receiver: &str| format!("{UTF8_PIPE}\n@'\n{envelope}\n'@ | {receiver}");
    binary
        .map(|path| form(&format!("& '{path}'")))
        .filter(|command| payload(command).is_some())
        .unwrap_or_else(|| form("gwtd"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const JSON: &str = r#"{"operation":"workspace.ensure"}"#;

    #[test]
    fn reads_the_literal_that_is_piped_into_the_command() {
        for receiver in [
            "gwtd",
            "gwtd.exe",
            "gwtctl",
            "& gwtd",
            "& $env:GWT_BIN_PATH",
            "& \"$env:GWT_BIN_PATH\"",
            r"C:\GWT\gwtd.exe",
            r"& 'C:\Users\some one\AppData\Local\Programs\GWT\gwtd.exe'",
            r#"& "C:\Program Files (x86)\GWT\GWTD.EXE""#,
            "& 'E:/GWT/gwtctl.exe'",
        ] {
            for command in [
                format!("'{JSON}' | {receiver}"),
                format!("'{JSON}'|{receiver}\r\n"),
                format!("@'\n{JSON}\n'@ | {receiver}"),
                format!("@'\r\n{JSON}\r\n'@ |\r\n{receiver}\r\n"),
                format!("{UTF8_PIPE}\n@'\n{JSON}\n'@ | {receiver}"),
                format!("{UTF8_PIPE}; '{JSON}' | {receiver}"),
            ] {
                assert_eq!(payload(&command).as_deref(), Some(JSON), "{command}");
            }
        }
        assert_eq!(payload("'it''s' | gwtd").as_deref(), Some("it's"));
        assert_eq!(
            payload("@'\nit\u{2019}s $(this); `that`\n'@ | gwtd").as_deref(),
            Some("it\u{2019}s $(this); `that`")
        );
    }

    #[test]
    fn refuses_a_command_that_does_anything_else() {
        for command in [
            // Another command, an argument or a file.
            format!("'{JSON}' | gwtd; cargo test"),
            format!("'{JSON}' | gwtd\ncargo test"),
            format!("'{JSON}' | gwtd | Set-Content a.rs"),
            format!("'{JSON}' | gwtd > a.rs"),
            format!("'{JSON}' | gwtd workspace update"),
            format!("'{JSON}' | gwtd & cargo test"),
            format!("cargo test; '{JSON}' | gwtd"),
            format!("'{JSON}' > a.rs | gwtd"),
            format!("'{JSON}' -replace 'a','b' | gwtd"),
            format!("@'\n{JSON}\n'@ | gwtd\ncargo test"),
            format!("@'\n{JSON}\n'@; cargo test | gwtd"),
            format!("{UTF8_PIPE} cargo test\n'{JSON}' | gwtd"),
            format!("{UTF8_PIPE}\ncargo test\n'{JSON}' | gwtd"),
            // The typographic quotes end a literal as well.
            "'{\u{2019}; cargo test; \u{2018}}' | gwtd".to_string(),
            "@'\n{\n\u{2019}@; cargo test; @'\n}\n'@ | gwtd".to_string(),
            "@'\n{\r'@; cargo test; @'\n}\n'@ | gwtd".to_string(),
            // A literal for PowerShell, a command for a POSIX shell.
            "@'\n{'; cargo test; '}\n'@ | gwtd".to_string(),
            // Not a literal, or not this command.
            format!("\"{JSON}\" | gwtd"),
            format!("@\"\n{JSON}\n\"@ | gwtd"),
            "Get-Content a.json | gwtd".to_string(),
            format!("'{JSON}' | cargo"),
            format!("'{JSON}' | & 'C:\\tools\\cargo.exe'"),
            format!("'{JSON}' | & $env:OTHER"),
            format!("'{JSON}' | $env:GWT_BIN_PATH"),
            format!("'{JSON}' | 'C:\\GWT\\gwtd.exe'"),
            format!("'{JSON}' | .\\gwtd.exe"),
            format!("'{JSON}' | & \"$(cargo test)\\gwtd\""),
            format!("'{JSON}' | & 'C:\\a' 'gwtd'"),
            format!("'{JSON}' |"),
            format!("'{JSON}"),
            "@'".to_string(),
            "'".to_string(),
            String::new(),
        ] {
            assert_eq!(payload(&command), None, "{command}");
        }
    }

    #[test]
    fn an_example_can_be_read_back() {
        let path = r"C:\Users\me\GWT\gwtd.exe";
        assert!(example(Some(path), JSON).ends_with(&format!("'@ | & '{path}'")));
        for binary in [None, Some("C:\\it's\\gwtd.exe"), Some("C:\\a\\other.exe")] {
            assert!(example(binary, JSON).ends_with("'@ | gwtd"), "{binary:?}");
        }
        assert_eq!(payload(&example(Some(path), JSON)).as_deref(), Some(JSON));
    }
}
