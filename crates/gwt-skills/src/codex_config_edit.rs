//! Writes back a changed Codex `config.toml` without touching the rest of it.
//!
//! The file belongs to the user. Callers change a parsed [`toml::Value`]; this
//! module applies only what changed to the original text, so comments, key
//! order, quoting and blank lines survive (hook-registration-ownership
//! FR-034 / AC-021).

use std::{fs, io, path::Path};

use toml_edit::{DocumentMut, Item, Table, TableLike};

/// The text of the config at `path` with the difference between its current
/// value and `root` applied. The caller holds the config lock.
pub(crate) fn render_codex_config(path: &Path, root: &toml::Value) -> io::Result<String> {
    let original = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error),
    };
    render_changes(&original, root)
}

fn render_changes(original: &str, root: &toml::Value) -> io::Result<String> {
    let after = root
        .as_table()
        .ok_or_else(|| invalid("root must be a TOML table"))?;
    let (bom, text) = match original.strip_prefix('\u{feff}') {
        Some(text) => ("\u{feff}", text),
        None => ("", original),
    };
    // toml_edit writes `\n`. Restore a file that uses CRLF throughout.
    let crlf = text.contains("\r\n") && text.matches('\n').count() == text.matches("\r\n").count();
    let text = if crlf {
        text.replace("\r\n", "\n")
    } else {
        text.to_string()
    };
    let before: toml::Table = toml::from_str(&text).map_err(|error| invalid(&error))?;
    let mut document: DocumentMut = text.parse().map_err(|error| invalid(&error))?;
    let mut orphaned_comments = String::new();
    apply(
        document.as_table_mut(),
        &before,
        after,
        &mut orphaned_comments,
    )?;
    if !orphaned_comments.is_empty() {
        let mut trailing = document.trailing().as_str().unwrap_or_default().to_string();
        if !trailing.is_empty() && !trailing.ends_with('\n') {
            trailing.push('\n');
        }
        document.set_trailing(trailing + &orphaned_comments);
    }
    let rendered = document.to_string();
    // Never publish a file that means anything other than what was decided.
    let written: toml::Table = toml::from_str(&rendered).map_err(|error| invalid(&error))?;
    if comparable(&written) != comparable(after) {
        return Err(invalid("edited text does not match the intended values"));
    }
    Ok(if crlf {
        format!("{bom}{}", rendered.replace('\n', "\r\n"))
    } else {
        format!("{bom}{rendered}")
    })
}

/// Empty tables carry no setting, and a table that was only ever a prefix of
/// removed entries leaves none behind. Text also makes `nan` comparable.
fn comparable(table: &toml::Table) -> String {
    fn prune(table: &toml::Table) -> toml::Table {
        table
            .iter()
            .filter_map(|(key, value)| {
                let value = match value {
                    toml::Value::Table(inner) => {
                        let inner = prune(inner);
                        if inner.is_empty() {
                            return None;
                        }
                        toml::Value::Table(inner)
                    }
                    other => other.clone(),
                };
                Some((key.clone(), value))
            })
            .collect()
    }
    format!("{:?}", prune(table))
}

fn invalid(error: &(impl std::fmt::Display + ?Sized)) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("Codex config TOML edit failed: {error}"),
    )
}

fn apply(
    target: &mut dyn TableLike,
    before: &toml::Table,
    after: &toml::Table,
    orphaned_comments: &mut String,
) -> io::Result<()> {
    for key in before.keys().filter(|key| !after.contains_key(*key)) {
        let above_key = target
            .key(key)
            .and_then(|key| key.leaf_decor().prefix()?.as_str().map(str::to_string));
        let removed = target.remove(key);
        let above_table = removed
            .as_ref()
            .and_then(Item::as_table)
            .and_then(|table| table.decor().prefix()?.as_str().map(str::to_string));
        for line in [above_key, above_table]
            .iter()
            .flatten()
            .flat_map(|prefix| prefix.lines())
            .filter(|line| line.trim_start().starts_with('#'))
        {
            orphaned_comments.push_str(line);
            orphaned_comments.push('\n');
        }
    }
    for (key, value) in after {
        let previous = before.get(key);
        if previous == Some(value) {
            continue;
        }
        let dotted = target.is_dotted();
        if let Some(existing) = target.get_mut(key) {
            if let (Some(toml::Value::Table(before)), toml::Value::Table(after)) = (previous, value)
            {
                let table = existing
                    .as_table_like_mut()
                    .ok_or_else(|| invalid(&format!("`{key}` is not a table")))?;
                apply(table, before, after, orphaned_comments)?;
                continue;
            }
            let mut item = new_item(value, false)?;
            if let (Some(old), Some(new)) = (existing.as_value(), item.as_value_mut()) {
                *new.decor_mut() = old.decor().clone();
            }
            *existing = item;
        } else {
            target.insert(key, new_item(value, dotted)?);
        }
    }
    Ok(())
}

fn new_item(value: &toml::Value, dotted: bool) -> io::Result<Item> {
    Ok(match value {
        toml::Value::String(text) => toml_edit::value(text),
        toml::Value::Boolean(flag) => toml_edit::value(*flag),
        toml::Value::Integer(number) => toml_edit::value(*number),
        toml::Value::Table(values) => {
            let mut table = Table::new();
            table.set_dotted(dotted);
            // A table that only groups others needs no header of its own.
            table.set_implicit(!values.is_empty() && values.values().all(toml::Value::is_table));
            for (key, value) in values {
                table.insert(key, new_item(value, dotted)?);
            }
            Item::Table(table)
        }
        other => {
            return Err(invalid(&format!(
                "gwt does not write {} values",
                other.type_str()
            )))
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const USER_CONFIG: &str = r#"# my settings
model = 'gpt-6-astra'   # keep this one

[features]   # toggles
web_search = true

# reviewed by hand
[hooks.state."/repo/.codex/hooks.json:stop:0:0"]
trusted_hash = "sha256:old" # note
enabled = true

[ projects."/repo" ]
trust_level = "trusted"

[mcp_servers.docs]
args = [
  "-y",  # yes
]
# the end
"#;

    fn edit(original: &str, change: impl FnOnce(&mut toml::Table)) -> String {
        let mut root: toml::Table = toml::from_str(original).unwrap();
        change(&mut root);
        let rendered = render_changes(original, &toml::Value::Table(root.clone())).unwrap();
        assert_eq!(
            comparable(&toml::from_str(&rendered).unwrap()),
            comparable(&root)
        );
        rendered
    }

    fn state(root: &mut toml::Table) -> &mut toml::Table {
        root.entry("hooks")
            .or_insert_with(|| toml::Table::new().into())
            .as_table_mut()
            .unwrap()
            .entry("state")
            .or_insert_with(|| toml::Table::new().into())
            .as_table_mut()
            .unwrap()
    }

    fn trust(hash: &str) -> toml::Value {
        toml::Value::Table(toml::Table::from_iter([
            ("enabled".to_string(), true.into()),
            ("trusted_hash".to_string(), hash.into()),
        ]))
    }

    #[test]
    fn changes_and_adds_only_the_trust_lines() {
        assert_eq!(edit(USER_CONFIG, |_| {}), USER_CONFIG);

        let rendered = edit(USER_CONFIG, |root| {
            let state = state(root);
            state["/repo/.codex/hooks.json:stop:0:0"]["trusted_hash"] = "sha256:new".into();
            state.insert("/repo/.codex/hooks.json:stop:1:0".into(), trust("sha256:b"));
        });
        let added = "\n[hooks.state.\"/repo/.codex/hooks.json:stop:1:0\"]\n\
                     enabled = true\ntrusted_hash = \"sha256:b\"\n";
        assert!(rendered.contains(added), "{rendered}");
        assert_eq!(
            rendered
                .replace(added, "")
                .replace("sha256:new", "sha256:old"),
            USER_CONFIG
        );
    }

    #[test]
    fn removal_keeps_the_rest_and_the_comment_above() {
        let rendered = edit(USER_CONFIG, |root| {
            state(root).clear();
        });
        assert!(rendered.contains("# reviewed by hand"), "{rendered}");
        assert!(rendered.contains("model = 'gpt-6-astra'   # keep this one"));
        assert!(rendered.contains("  \"-y\",  # yes\n]\n# the end\n"));
        assert!(!rendered.contains("trusted_hash"));
    }

    #[test]
    fn every_way_to_write_the_parent_table_accepts_a_new_entry() {
        for original in [
            "",
            "model = \"x\"\n",
            "hooks = { state = { \"a:stop:0:0\" = { trusted_hash = \"h\" } } } # inline\n",
            "hooks.state.\"a:stop:0:0\".trusted_hash = \"h\" # dotted\n",
            "[hooks]\nstate.\"a:stop:0:0\".trusted_hash = \"h\"\n",
            "[hooks.state] # header\n",
        ] {
            let rendered = edit(original, |root| {
                state(root).insert("b:stop:0:0".into(), trust("sha256:b"));
            });
            for comment in ["# inline", "# dotted", "# header"] {
                assert_eq!(rendered.contains(comment), original.contains(comment));
            }
        }
    }

    #[test]
    fn line_endings_and_byte_order_mark_survive() {
        let original = format!("\u{feff}{}", USER_CONFIG.replace('\n', "\r\n"));
        let mut root: toml::Table = toml::from_str(USER_CONFIG).unwrap();
        state(&mut root).insert("b:stop:0:0".into(), trust("sha256:b"));
        let rendered = render_changes(&original, &toml::Value::Table(root)).unwrap();
        assert!(rendered.starts_with("\u{feff}# my settings\r\n"));
        assert_eq!(
            rendered.matches('\n').count(),
            rendered.matches("\r\n").count()
        );
    }

    #[test]
    fn unreadable_text_is_refused() {
        let root = toml::Value::Table(toml::Table::new());
        assert_eq!(
            render_changes("[broken\n", &root).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
}
