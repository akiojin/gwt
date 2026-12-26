//! The simple commands a shell text would execute, shared by the block hooks.
//!
//! [`super::segments`] splits on control operators and keeps text. This module
//! resolves executable positions: words are unquoted, redirections are removed
//! without dropping the words after them, and commands behind subshells,
//! substitutions, wrappers (`env`, `timeout`, ...) and interpreter bodies
//! (`bash -c`) are returned as commands of their own. Quoted arguments of any
//! other command stay data.
//!
//! It is a workflow guard, not a shell or an OS sandbox: scripts on disk,
//! aliases and other languages are out of reach.

use super::segments::parse_heredoc_delimiter;

/// Nesting beyond this is data. It bounds recursion on hostile input.
const MAX_DEPTH: usize = 32;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Word {
    /// The word after quote removal.
    pub(super) text: String,
    /// The word as written, for callers that must know what was quoted.
    pub(super) raw: String,
}

/// Every command the text executes, in reading order.
pub(super) fn executed_commands(command: &str) -> Vec<Vec<Word>> {
    let mut out = Vec::new();
    collect_script(command, 0, &mut out);
    out
}

/// Unquoted words only, for callers that match on argv.
pub(super) fn executed_argvs(command: &str) -> Vec<Vec<String>> {
    executed_commands(command)
        .into_iter()
        .map(|words| words.into_iter().map(|word| word.text).collect())
        .collect()
}

pub(super) fn command_name(word: &str) -> String {
    let word = word.trim_matches(|ch| ch == '\'' || ch == '"');
    let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
    let name = name.strip_suffix(".exe").unwrap_or(name);
    canonical_gwt_command(name).to_string()
}

/// The command has two names, and a policy must not depend on which is used
/// (SPEC core/runtime-daemon FR-054).
pub(super) fn canonical_gwt_command(name: &str) -> &str {
    match name {
        "gwtctl" | "gwtctl.cmd" | "gwtctl.exe" | "gwtd.exe" => "gwtd",
        name => name,
    }
}

pub(super) fn is_env_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty()
            && !name.starts_with(|ch: char| ch.is_ascii_digit())
            && name
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
    })
}

fn collect_script(script: &str, depth: usize, out: &mut Vec<Vec<Word>>) {
    if depth > MAX_DEPTH {
        return;
    }
    Lexer {
        source: script,
        position: 0,
        depth,
        heredocs_end: false,
        out,
    }
    .list(false);
}

struct Lexer<'a, 'o> {
    source: &'a str,
    position: usize,
    depth: usize,
    /// An unterminated heredoc was seen; later markers are plain words.
    heredocs_end: bool,
    out: &'o mut Vec<Vec<Word>>,
}

struct Heredoc {
    delimiter: String,
    strip_tabs: bool,
    /// Whether the command it feeds reads its script from stdin. Decided when
    /// that command is complete.
    is_script: Option<bool>,
}

/// The command being read.
#[derive(Default)]
struct Pending {
    words: Vec<Word>,
    word: Word,
    started: bool,
    /// The next word is a redirection target.
    redirect: bool,
    /// The next word is a here-string, which feeds stdin.
    here_string: bool,
    stdin: Option<String>,
}

impl Pending {
    fn push(&mut self, ch: char) {
        self.word.text.push(ch);
        self.started = true;
    }

    fn finish_word(&mut self) {
        if !std::mem::take(&mut self.started) {
            return;
        }
        let word = std::mem::take(&mut self.word);
        if !std::mem::take(&mut self.redirect) {
            self.words.push(word);
        } else if std::mem::take(&mut self.here_string) {
            self.stdin = Some(word.text);
        }
    }
}

impl Lexer<'_, '_> {
    fn peek(&self) -> Option<char> {
        self.source[self.position..].chars().next()
    }

    fn rest(&self) -> &str {
        &self.source[self.position..]
    }

    fn take(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.position += ch.len_utf8();
        Some(ch)
    }

    /// Read commands up to the end of input, or, inside a substitution, up to
    /// and including its closing parenthesis.
    fn list(&mut self, substitution: bool) {
        let mut pending = Pending::default();
        let mut heredocs: Vec<Heredoc> = Vec::new();
        let mut subshells = 0usize;
        loop {
            let start = self.position;
            let Some(ch) = self.take() else {
                break;
            };
            match ch {
                '\\' => {
                    // `C:\tools\git.exe` is a path, not a run of escapes.
                    let windows_path = pending.word.text.as_bytes().get(1) == Some(&b':');
                    if windows_path {
                        pending.push(ch);
                    } else {
                        match self.take() {
                            Some('\n') => {}
                            Some(escaped) => pending.push(escaped),
                            None => pending.push(ch),
                        }
                    }
                }
                '\'' => {
                    pending.started = true;
                    let rest = self.rest();
                    let end = rest.find('\'').unwrap_or(rest.len());
                    pending.word.text.push_str(&rest[..end]);
                    self.position += end;
                    self.take();
                }
                '"' => {
                    pending.started = true;
                    self.double_quoted(&mut pending);
                }
                '$' if self.peek() == Some('\'') => {
                    self.take();
                    pending.started = true;
                    while let Some(ch) = self.take() {
                        match ch {
                            '\'' => break,
                            '\\' => {
                                if let Some(escaped) = self.take() {
                                    pending.push(escaped);
                                }
                            }
                            _ => pending.push(ch),
                        }
                    }
                }
                '$' if self.peek() == Some('(') => self.substitution(start, &mut pending),
                '`' => self.backticks(start, &mut pending),
                '#' if !pending.started => {
                    let rest = self.rest();
                    self.position += rest.find('\n').unwrap_or(rest.len());
                }
                '<' | '>' if self.peek() == Some('(') => self.substitution(start, &mut pending),
                '<' | '>' => {
                    // A leading descriptor (`2>`) belongs to the operator.
                    if pending.word.raw.chars().all(|ch| ch.is_ascii_digit()) {
                        pending.word = Word::default();
                        pending.started = false;
                    }
                    pending.finish_word();
                    if ch == '<' && self.rest().starts_with('<') && !self.rest().starts_with("<<") {
                        let marker = (!self.heredocs_end)
                            .then(|| parse_heredoc_delimiter(self.source, self.position + 1))
                            .flatten();
                        if let Some(marker) = marker {
                            self.position = marker.delimiter_end;
                            heredocs.push(Heredoc {
                                delimiter: marker.delimiter,
                                strip_tabs: marker.strip_tabs,
                                is_script: None,
                            });
                            continue;
                        }
                    }
                    let rest = self.rest();
                    pending.here_string = ch == '<' && rest.starts_with("<<");
                    self.position +=
                        rest.len() - rest.trim_start_matches(['<', '>', '&', '|']).len();
                    pending.redirect = true;
                }
                '&' if self.peek() == Some('>') => pending.finish_word(),
                ';' | '|' | '&' => self.finish_command(&mut pending, &mut heredocs),
                '\n' => {
                    self.finish_command(&mut pending, &mut heredocs);
                    self.heredoc_bodies(&mut heredocs, substitution);
                }
                '(' => {
                    if pending.word.text.ends_with('=') {
                        // An array literal holds words, not commands.
                        self.skip_array();
                    } else {
                        self.finish_command(&mut pending, &mut heredocs);
                        subshells += 1;
                    }
                }
                ')' => {
                    self.finish_command(&mut pending, &mut heredocs);
                    if substitution && subshells == 0 {
                        return;
                    }
                    subshells = subshells.saturating_sub(1);
                }
                _ if ch.is_whitespace() => {
                    pending.finish_word();
                    continue;
                }
                _ => pending.push(ch),
            }
            if pending.started {
                pending
                    .word
                    .raw
                    .push_str(&self.source[start..self.position]);
            }
        }
        self.finish_command(&mut pending, &mut heredocs);
    }

    fn double_quoted(&mut self, pending: &mut Pending) {
        while let Some(ch) = self.take() {
            match ch {
                '"' => return,
                '\\' => match self.peek() {
                    Some(next @ ('"' | '\\' | '$' | '`' | '\n')) => {
                        self.take();
                        if next != '\n' {
                            pending.push(next);
                        }
                    }
                    _ => pending.push(ch),
                },
                '$' if self.peek() == Some('(') => {
                    self.substitution(self.position - 1, pending);
                }
                '`' => self.backticks(self.position - 1, pending),
                _ => pending.push(ch),
            }
        }
    }

    /// `$(...)`, `<(...)` or `>(...)`: collect its commands and keep the text
    /// in the word, where it stays an unresolved expansion.
    fn substitution(&mut self, start: usize, pending: &mut Pending) {
        pending.started = true;
        self.take();
        if self.depth < MAX_DEPTH {
            self.depth += 1;
            self.list(true);
            self.depth -= 1;
        }
        pending
            .word
            .text
            .push_str(&self.source[start..self.position]);
    }

    fn backticks(&mut self, start: usize, pending: &mut Pending) {
        pending.started = true;
        let mut body = String::new();
        while let Some(ch) = self.take() {
            match ch {
                '`' => break,
                '\\' => match self.take() {
                    Some(escaped @ ('`' | '\\' | '$')) => body.push(escaped),
                    Some(other) => {
                        body.push(ch);
                        body.push(other);
                    }
                    None => body.push(ch),
                },
                _ => body.push(ch),
            }
        }
        collect_script(&body, self.depth + 1, self.out);
        pending
            .word
            .text
            .push_str(&self.source[start..self.position]);
    }

    fn skip_array(&mut self) {
        let mut quote = None;
        while let Some(ch) = self.take() {
            match ch {
                '\\' if quote != Some('\'') => {
                    self.take();
                }
                _ if Some(ch) == quote => quote = None,
                '\'' | '"' if quote.is_none() => quote = Some(ch),
                ')' if quote.is_none() => return,
                _ => {}
            }
        }
    }

    fn finish_command(&mut self, pending: &mut Pending, heredocs: &mut [Heredoc]) {
        pending.finish_word();
        pending.redirect = false;
        let words = std::mem::take(&mut pending.words);
        let reads_script = resolve(words, self.depth, self.out);
        if let Some(script) = pending.stdin.take().filter(|_| reads_script) {
            collect_script(&script, self.depth + 1, self.out);
        }
        for heredoc in heredocs.iter_mut() {
            heredoc.is_script.get_or_insert(reads_script);
        }
    }

    fn heredoc_bodies(&mut self, heredocs: &mut Vec<Heredoc>, substitution: bool) {
        for heredoc in heredocs.drain(..) {
            let body_start = self.position;
            let mut line_start = body_start;
            let end = loop {
                let line_end = self.source[line_start..]
                    .find('\n')
                    .map_or(self.source.len(), |offset| line_start + offset);
                let line = &self.source[line_start..line_end];
                let trimmed = if heredoc.strip_tabs {
                    line.trim_start_matches('\t')
                } else {
                    line
                };
                if trimmed == heredoc.delimiter {
                    break Some((line_start, (line_end + 1).min(self.source.len())));
                }
                // `$(cat <<EOF ... EOF)` closes on the terminator line.
                if substitution
                    && trimmed
                        .strip_prefix(heredoc.delimiter.as_str())
                        .is_some_and(|tail| tail.trim_start().starts_with(')'))
                {
                    let indent = line.len() - trimmed.len();
                    break Some((line_start, line_start + indent + heredoc.delimiter.len()));
                }
                if line_end == self.source.len() {
                    break None;
                }
                line_start = line_end + 1;
            };
            let Some((body_end, next)) = end else {
                // Outside a substitution the raw text stays visible, like
                // `mask_heredoc_bodies`: nothing after it can be classified.
                self.heredocs_end = true;
                if substitution {
                    self.position = self.source.len();
                }
                return;
            };
            self.position = next;
            if heredoc.is_script == Some(true) {
                collect_script(&self.source[body_start..body_end], self.depth + 1, self.out);
            }
        }
    }
}

/// Unwrap `words` to the command it runs and add it to `out`. Returns whether
/// that command is a shell reading its script from stdin.
fn resolve(mut words: Vec<Word>, depth: usize, out: &mut Vec<Vec<Word>>) -> bool {
    let mut index = 0;
    while let Some(word) = words.get_mut(index) {
        // PowerShell script blocks may touch their brace: `& {gh pr merge 1}`.
        word.text = word.text.trim_start_matches(['(', '{']).to_string();
        if word.text.is_empty()
            || word.text == "}"
            || is_env_assignment(&word.text)
            || matches!(
                word.text.as_str(),
                "do" | "then" | "if" | "elif" | "else" | "while" | "until" | "!"
            )
        {
            index += 1;
            continue;
        }
        let name = command_name(&word.text);
        match name.as_str() {
            "bash" | "sh" | "zsh" | "dash" | "ksh" | "pwsh" | "powershell" => {
                let command = words.split_off(index);
                let powershell = matches!(name.as_str(), "pwsh" | "powershell");
                // The interpreter itself stays visible to sink checks.
                out.push(command.clone());
                return match interpreter_script(&command, powershell) {
                    Interpreter::Script(script) => {
                        collect_script(&script, depth + 1, out);
                        false
                    }
                    Interpreter::Stdin => true,
                    Interpreter::File => false,
                };
            }
            "cmd" => {
                let command = words.split_off(index);
                out.push(command.clone());
                if let Some(flag) = command.iter().position(|word| {
                    matches!(word.text.to_ascii_lowercase().as_str(), "/c" | "/k" | "/r")
                }) {
                    collect_script(&joined(&command[flag + 1..]), depth + 1, out);
                }
                return false;
            }
            "eval" => {
                let command = words.split_off(index);
                out.push(command.clone());
                collect_script(&joined(&command[1..]), depth + 1, out);
                return false;
            }
            "time" | "timeout" | "env" | "nice" | "command" | "builtin" | "exec" | "nohup"
            | "xargs" | "sudo" | "doas" | "setsid" | "stdbuf" | "ionice" | "wsl" => {
                let Some(next) = skip_wrapper_options(&mut words, index + 1, &name) else {
                    return false;
                };
                index = next;
            }
            _ => {
                let mut command = words.split_off(index);
                if let Some(last) = command.last_mut() {
                    if last.text.len() > 1 && !last.text.contains(['{', '$']) {
                        last.text = last.text.trim_end_matches('}').to_string();
                    }
                }
                out.push(command);
                return false;
            }
        }
    }
    false
}

fn joined(words: &[Word]) -> String {
    words
        .iter()
        .map(|word| word.text.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

enum Interpreter {
    Script(String),
    File,
    Stdin,
}

fn interpreter_script(command: &[Word], powershell: bool) -> Interpreter {
    let mut has_script_flag = false;
    let mut index = 1;
    while let Some(word) = command.get(index) {
        let arg = word.text.as_str();
        let lowered = arg.to_ascii_lowercase();
        if powershell {
            // Windows PowerShell also reads a bare argument as a command.
            let flag = matches!(lowered.as_str(), "-c" | "-command");
            if flag || !arg.starts_with('-') {
                let script = joined(&command[index + usize::from(flag)..]);
                return Interpreter::Script(powershell_policy_script(&script));
            }
            index += 1 + usize::from(matches!(
                lowered.as_str(),
                "-executionpolicy"
                    | "-workingdirectory"
                    | "-inputformat"
                    | "-outputformat"
                    | "-windowstyle"
                    | "-version"
            ));
            continue;
        }
        if arg == "--" {
            index += 1;
            break;
        }
        if !arg.starts_with(['-', '+']) {
            break;
        }
        index += 1;
        if arg.starts_with("--") {
            index += usize::from(matches!(arg, "--rcfile" | "--init-file"));
            continue;
        }
        if arg == "-s" {
            return Interpreter::Stdin;
        }
        has_script_flag |= arg.starts_with('-') && arg.contains('c');
        // `-o pipefail`, also as the end of a cluster: `-euo pipefail`.
        index += usize::from(arg.contains(['o', 'O']));
    }
    match command.get(index) {
        Some(script) if has_script_flag => Interpreter::Script(script.text.clone()),
        // A script file: the words after it are data.
        Some(_) => Interpreter::File,
        None if has_script_flag => Interpreter::File,
        None => Interpreter::Stdin,
    }
}

/// Index of the wrapped command, or `None` when nothing is executed
/// (`command -v git`).
fn skip_wrapper_options(words: &mut Vec<Word>, mut index: usize, name: &str) -> Option<usize> {
    while let Some(arg) = words
        .get(index)
        .map(|word| word.text.clone())
        .filter(|arg| arg.starts_with('-'))
    {
        index += 1;
        if arg == "--" {
            break;
        }
        if name == "command" && !arg.starts_with("--") && arg.contains(['v', 'V']) {
            return None;
        }
        if name == "env"
            && (matches!(arg.as_str(), "-S" | "--split-string")
                || arg.starts_with("--split-string="))
        {
            let (value, end) = match arg.strip_prefix("--split-string=") {
                Some(value) => (value.to_string(), index),
                None => (words.get(index)?.text.clone(), index + 1),
            };
            // env -S splits argv; it does not evaluate shell operators.
            let split = split_words(&value);
            words.splice(index - 1..end, split);
            index -= 1;
            continue;
        }
        let takes_value = match name {
            "timeout" => matches!(arg.as_str(), "-k" | "--kill-after" | "-s" | "--signal"),
            "env" => matches!(arg.as_str(), "-u" | "--unset" | "-C" | "--chdir"),
            "nice" => matches!(arg.as_str(), "-n" | "--adjustment"),
            "exec" => arg == "-a",
            "stdbuf" => matches!(arg.as_str(), "-i" | "-o" | "-e"),
            "ionice" => matches!(arg.as_str(), "-c" | "-n"),
            "sudo" | "doas" => matches!(
                arg.as_str(),
                "-u" | "-g"
                    | "-h"
                    | "-p"
                    | "-C"
                    | "-D"
                    | "-R"
                    | "-T"
                    | "-U"
                    | "-r"
                    | "-t"
                    | "--user"
                    | "--group"
                    | "--host"
                    | "--prompt"
                    | "--chdir"
            ),
            "wsl" => matches!(
                arg.as_str(),
                "-d" | "--distribution" | "-u" | "--user" | "--cd"
            ),
            "xargs" => matches!(
                arg.as_str(),
                "-I" | "-n"
                    | "-L"
                    | "-P"
                    | "-s"
                    | "-a"
                    | "-d"
                    | "-E"
                    | "--max-args"
                    | "--max-lines"
                    | "--max-procs"
                    | "--max-chars"
                    | "--arg-file"
                    | "--delimiter"
            ),
            _ => false,
        };
        if takes_value {
            index += 1;
        }
    }
    // timeout's duration follows its options.
    Some(index + usize::from(name == "timeout"))
}

/// Quote-aware argv splitting without shell operators.
fn split_words(value: &str) -> Vec<Word> {
    let mut words = Vec::new();
    let mut word = Word::default();
    let mut started = false;
    let mut quote = None;
    let mut chars = value.chars();
    while let Some(ch) = chars.next() {
        if quote.is_none() && ch.is_whitespace() {
            if std::mem::take(&mut started) {
                words.push(std::mem::take(&mut word));
            }
            continue;
        }
        started = true;
        word.raw.push(ch);
        if Some(ch) == quote {
            quote = None;
        } else if quote.is_none() && matches!(ch, '\'' | '"') {
            quote = Some(ch);
        } else if ch == '\\' && quote != Some('\'') {
            if let Some(escaped) = chars.next() {
                word.raw.push(escaped);
                word.text.push(escaped);
            }
        } else {
            word.text.push(ch);
        }
    }
    if started {
        words.push(word);
    }
    words
}

/// Translate PowerShell escapes only inside an actual PowerShell command
/// body, so that an escaped quote or semicolon stays inside its argument
/// instead of manufacturing a second command from data.
fn powershell_policy_script(script: &str) -> String {
    let mut normalized = String::new();
    let mut quote = None;
    let mut chars = script.chars();
    while let Some(ch) = chars.next() {
        if quote != Some('\'') && ch == '`' {
            if let Some(escaped) = chars.next() {
                normalized.push('\\');
                normalized.push(escaped);
            }
            continue;
        }
        if quote != Some('\'') && ch == '\\' {
            normalized.push('\\'); // backslashes are literal in PowerShell
        } else if Some(ch) == quote {
            quote = None;
        } else if quote.is_none() && matches!(ch, '\'' | '"') {
            quote = Some(ch);
        }
        normalized.push(ch);
    }
    normalized
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commands(script: &str) -> Vec<String> {
        executed_argvs(script)
            .into_iter()
            .map(|words| words.join(" "))
            .collect()
    }

    #[test]
    fn finds_commands_behind_shell_structure() {
        for (script, expected) in [
            ("A=1 \"git\" status", vec!["git status"]),
            ("git 2>/dev/null status -s", vec!["git status -s"]),
            ("git status &>out -s", vec!["git status -s"]),
            ("(cd a && git status)", vec!["cd a", "git status"]),
            ("{ git status; }", vec!["git status"]),
            (
                "echo \"$(git status)\" `git log`",
                vec!["git status", "git log", "echo $(git status) `git log`"],
            ),
            (
                "diff <(git status) x",
                vec!["git status", "diff <(git status) x"],
            ),
            ("timeout 5 env -u X git status", vec!["git status"]),
            ("sudo -u me git status", vec!["git status"]),
            (
                "eval 'git status; git log'",
                vec!["eval git status; git log", "git status", "git log"],
            ),
            (
                "bash -lc 'git status'",
                vec!["bash -lc git status", "git status"],
            ),
            (
                "bash <<'EOF'\ngit status\nEOF\ngit log",
                vec!["bash", "git status", "git log"],
            ),
            (
                "bash -euo pipefail -c 'git status'",
                vec!["bash -euo pipefail -c git status", "git status"],
            ),
            ("sh <<< 'git status'", vec!["sh", "git status"]),
            ("echo a # don't\ngit status", vec!["echo a", "git status"]),
        ] {
            assert_eq!(commands(script), expected, "{script}");
        }
    }

    #[test]
    fn keeps_data_as_data() {
        for (script, expected) in [
            (
                "echo 'git status; git log'",
                vec!["echo git status; git log"],
            ),
            ("cat <<'EOF'\ngit status\nEOF", vec!["cat"]),
            ("command -v git", vec![]),
            ("bash run.sh git status", vec!["bash run.sh git status"]),
        ] {
            assert_eq!(commands(script), expected, "{script}");
        }
        // The usual shape of a commit or PR body: parentheses, quotes and
        // command examples inside a heredoc inside a substitution.
        for body in [
            "git commit -m \"$(cat <<'EOF'\n1) don't\ngit branch -D x\nEOF\n)\" && git log",
            "git commit -m \"$(cat <<'EOF'\n1) don't\ngit branch -D x\nEOF)\" && git log",
        ] {
            let commands = commands(body);
            assert_eq!(commands[0], "cat");
            assert!(commands[1].starts_with("git commit -m"));
            assert_eq!(commands[2..], ["git log"]);
        }
    }

    // Unbounded recursion would end this test with a stack overflow.
    #[test]
    fn hostile_input_stays_bounded() {
        for script in [
            "x <<a\n".repeat(20_000),
            "$(".repeat(50_000),
            "\"$(".repeat(50_000),
            "(".repeat(100_000),
            "`".repeat(100_001),
        ] {
            assert!(executed_commands(&script).len() <= script.len());
        }
    }
}
