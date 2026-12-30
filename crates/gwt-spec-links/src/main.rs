//! `gwt-spec-links`: the pull request check, and the two lookups by hand.
//!
//! ```text
//! gwt-spec-links check --base <rev> [--rev <rev>] [--text-env <VAR>] [--annotate]
//! gwt-spec-links of <file | spec ID> [--rev <rev>]
//! gwt-spec-links similar <file>
//! gwt-spec-links convert <file.md> ...
//! ```
//!
//! `check` only tells (spec-management FR-047): it ends with 0 whatever it
//! finds, and with 2 when a commit cannot be read.

use std::{io::Write, path::PathBuf, process::ExitCode};

use gwt_spec_links::{
    change::{judge, Report},
    id_of_path, named_in_prose, spec_name, to_json, words, Role, Statement,
};

mod repository;
use repository::{changed_files, commit_statement, Snapshot};

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match run(&arguments) {
        Ok(text) => {
            print!("{text}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("gwt-spec-links: {error}");
            ExitCode::from(2)
        }
    }
}

fn run(arguments: &[String]) -> Result<String, String> {
    let value = |name: &str| {
        let at = arguments.iter().position(|argument| argument == name)?;
        arguments.get(at + 1).map(String::as_str)
    };
    let root = PathBuf::from(value("--root").unwrap_or("."));
    let revision = value("--rev").unwrap_or("HEAD");
    let subject = arguments.get(1).map(String::as_str).unwrap_or_default();
    match arguments.first().map(String::as_str) {
        Some("check") => {
            let base = value("--base").ok_or("check needs --base <rev>")?;
            let snapshot = Snapshot::read(&root, revision)?;
            let files = changed_files(&root, base, revision)?;
            let mut text = value("--text-env")
                .and_then(|name| std::env::var(name).ok())
                .unwrap_or_default();
            text.push('\n');
            let mut statement = Statement::of_pull_request(&text);
            let commits = commit_statement(&root, base, revision)?;
            statement.specs.extend(commits.specs);
            statement.unchanged = statement.unchanged.or(commits.unchanged);
            let report = judge(
                &files,
                statement,
                named_in_prose(&text, &snapshot.specs.ids()),
                &snapshot.specs,
                &snapshot.links,
                &snapshot.corpus,
            );
            let annotate = arguments.iter().any(|argument| argument == "--annotate");
            Ok(tell(&report, &snapshot, annotate))
        }
        Some("of") if !subject.is_empty() => {
            let snapshot = Snapshot::read(&root, revision)?;
            Ok(lookup(&snapshot, subject))
        }
        Some("similar") if !subject.is_empty() => {
            let snapshot = Snapshot::read(&root, revision)?;
            let text = std::fs::read_to_string(root.join(subject))
                .map_err(|error| format!("{subject}: {error}"))?;
            let own = id_of_path(subject).unwrap_or_default();
            Ok(snapshot
                .corpus
                .nearest(&words(subject, &text), own, 5)
                .iter()
                .map(|found| format!("{:.2} {} {}\n", found.score, found.path, found.title))
                .collect())
        }
        Some("convert") if !subject.is_empty() => {
            let mut out = String::new();
            for path in arguments.iter().skip(1) {
                let text = std::fs::read_to_string(root.join(path))
                    .map_err(|error| format!("{path}: {error}"))?;
                let json = to_json(path, &text).map_err(|error| format!("{path}: {error}"))?;
                let to = format!("{}.json", spec_name(path));
                std::fs::File::create_new(root.join(&to))
                    .and_then(|mut file| file.write_all(json.as_bytes()))
                    .map_err(|error| format!("{to}: {error}"))?;
                out.push_str(&format!("{to}\n"));
            }
            Ok(out)
        }
        _ => Err("use check, of, similar or convert; see the head of main.rs".to_string()),
    }
}

fn lookup(snapshot: &Snapshot, subject: &str) -> String {
    let mut out = String::new();
    let id = id_of_path(subject).unwrap_or(subject);
    if let Some(spec) = snapshot.specs.by_id.get(id) {
        out.push_str(&format!("{} v{} {}\n", spec.path, spec.version, spec.title));
        for (criterion, places) in snapshot.links.of_spec(id).into_iter().flatten() {
            for place in places {
                out.push_str(&format!(
                    "{} {} {}:{}\n",
                    criterion.as_deref().unwrap_or("-"),
                    if place.role == Role::Test {
                        "test"
                    } else {
                        "code"
                    },
                    place.path,
                    place.line.unwrap_or(1),
                ));
            }
        }
        return out;
    }
    for (spec, criteria) in snapshot.links.of_file(subject).into_iter().flatten() {
        let path = snapshot.specs.by_id.get(spec).map(|spec| &spec.path);
        let criteria: Vec<&str> = criteria.iter().map(String::as_str).collect();
        out.push_str(&format!(
            "{} {}\n",
            path.map(String::as_str).unwrap_or(spec),
            criteria.join(", ")
        ));
    }
    out
}

/// GitHub shows ten warnings of one step, so each kind gets one.
fn tell(report: &Report, snapshot: &Snapshot, annotate: bool) -> String {
    let path = |id: &str| {
        snapshot
            .specs
            .by_id
            .get(id)
            .map_or_else(|| id.to_string(), |spec| spec.path.clone())
    };
    let mut warnings: Vec<Vec<String>> = Vec::new();
    if report.is_untied() {
        let mut lines = vec![
            format!(
                "This change alters {} product file(s) and does not say what that means for the specifications.",
                report.product.len()
            ),
            "Change the specification, or add one line to the pull request: `Spec: specs/<area>/<id>.md FR-001` when the code is brought in line with what it says already, or `Spec unchanged: <reason>` when nothing a specification says changes.".to_string(),
        ];
        lines.extend(
            report
                .product
                .iter()
                .take(10)
                .map(|file| format!("  {file}")),
        );
        if !report.candidates.is_empty() {
            lines.push("Specifications that the comments near the change name:".to_string());
            for candidate in report.candidates.iter().take(6) {
                let criteria: Vec<&str> = candidate
                    .criteria
                    .iter()
                    .take(6)
                    .map(String::as_str)
                    .collect();
                lines.push(format!(
                    "  {} {}",
                    path(&candidate.spec),
                    criteria.join(", ")
                ));
            }
        }
        warnings.push(lines);
    }
    if !report.unknown.is_empty() {
        warnings.push(vec![format!(
            "These specifications are named but are not current: {}",
            report.unknown.join(", ")
        )]);
    }
    for (id, similar) in &report.similar {
        let mut lines = vec![format!(
            "{} is new and near a specification there is already. Change that one instead, or say in the new file where the line between them is, with its ID.",
            path(id)
        )];
        lines.extend(
            similar
                .iter()
                .map(|found| format!("  {} {} ({:.2})", found.path, found.title, found.score)),
        );
        warnings.push(lines);
    }
    if !report.dangling.is_empty() {
        let mut lines =
            vec!["New comments name criteria that their specification does not have:".to_string()];
        lines.extend(report.dangling.iter().map(|found| {
            format!(
                "  {}:{} {} {}",
                found.path, found.line, found.spec, found.criterion
            )
        }));
        warnings.push(lines);
    }
    let mut notes = Vec::new();
    if report.specs.is_empty() && report.statement.is_empty() {
        for (id, criteria) in &report.named {
            let criteria: Vec<&str> = criteria.iter().map(String::as_str).collect();
            notes.push(format!(
                "The pull request names {} {} in a sentence, and the changed code is under it. Taken as the answer. The line is `Spec: {} {}`.",
                path(id),
                criteria.join(", "),
                path(id),
                criteria.join(", ")
            ));
        }
    }
    for restated in &report.restated {
        let places: Vec<String> = restated
            .places
            .iter()
            .take(5)
            .map(|place| format!("{}:{}", place.path, place.line.unwrap_or(1)))
            .collect();
        notes.push(format!(
            "{} {} changed. Code that names it and did not change: {}",
            path(&restated.spec),
            restated.criterion,
            places.join(", ")
        ));
    }
    let mut out = String::new();
    for lines in &warnings {
        let text = lines.join("\n");
        if annotate {
            let escaped = text
                .replace('%', "%25")
                .replace('\r', "%0D")
                .replace('\n', "%0A");
            out.push_str(&format!(
                "::warning title=Specifications and code::{escaped}\n"
            ));
        } else {
            out.push_str(&format!("warning: {text}\n"));
        }
    }
    for note in notes {
        out.push_str(&format!("note: {note}\n"));
    }
    if out.is_empty() {
        out.push_str("Specifications and code: nothing to say.\n");
    }
    out
}
