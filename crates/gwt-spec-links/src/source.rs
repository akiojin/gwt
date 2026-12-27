//! Which files, and which lines of them, are what the program does.

use std::ops::RangeInclusive;

use crate::reference;

/// What a file is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Role {
    /// Code of the product.
    Product,
    Test,
    /// Specifications, documents, settings and what others wrote.
    Other,
}

/// The role a path has. A project keeps its tests in different places, so
/// this goes by the usual names of folders and files.
pub fn role(path: &str) -> Role {
    let mut folders: Vec<&str> = path.split('/').collect();
    let name = folders.pop().unwrap_or_default();
    let folder = |names: &[&str]| folders.iter().any(|folder| names.contains(folder));
    let Some((stem, extension)) = name.rsplit_once('.') else {
        return Role::Other;
    };
    let settings = matches!(extension, "yml" | "yaml" | "toml" | "xml");
    if folder(&["vendor", "node_modules", "third_party", "dist"])
        || name.ends_with(".min.js")
        || settings
        || !reference::is_read(path)
    {
        return Role::Other;
    }
    let test = folder(&[
        "test",
        "tests",
        "__tests__",
        "testdata",
        "fixtures",
        "e2e",
        "playwright",
        "benches",
    ]) || matches!(stem, "test" | "tests" | "test_support" | "conftest")
        || [
            ".test", ".spec", "_test", "_tests", "_spec", "Test", "Tests",
        ]
        .iter()
        .any(|end| stem.ends_with(end))
        || stem.starts_with("test_");
    if test {
        Role::Test
    } else {
        Role::Product
    }
}

/// The test modules inside a Rust file, by line.
pub fn test_lines(path: &str, text: &str) -> Vec<RangeInclusive<usize>> {
    if !path.ends_with(".rs") {
        return Vec::new();
    }
    let lines: Vec<&str> = text.lines().collect();
    let mut found: Vec<RangeInclusive<usize>> = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        let indent = line.len() - line.trim_start().len();
        let marked = line.trim_start().starts_with("#[cfg(") && line.contains("test");
        if !marked || line.contains("not(test") {
            index += 1;
            continue;
        }
        // Other attributes may stand before the item.
        let mut item = index + 1;
        while lines
            .get(item)
            .is_some_and(|line| line.trim_start().starts_with("#["))
        {
            item += 1;
        }
        let opens = lines
            .get(item)
            .is_some_and(|line| line.trim_end().ends_with('{'));
        let mut end = item.min(lines.len() - 1);
        if opens {
            let closing = format!("{}}}", &line[..indent]);
            end = lines[item..]
                .iter()
                .position(|line| line.starts_with(&closing))
                .map_or(lines.len() - 1, |offset| item + offset);
        }
        found.push(index + 1..=end + 1);
        index = end + 1;
    }
    found
}
