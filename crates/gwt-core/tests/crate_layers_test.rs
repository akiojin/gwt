//! docs/design-catalog.md DC-3: a crate uses only crates of a lower layer
//! (design-phase-agent FR-013). The layers are the table below; a new crate is
//! added to it, and one that has to reach upwards needs another shape instead.

use std::collections::BTreeMap;
use std::path::PathBuf;

/// Bottom first. The crates of one layer do not use each other.
const LAYERS: &[&[&str]] = &[
    // Rules and formats that know nothing of gwt.
    &[
        "gwt-ai",
        "gwt-compare",
        "gwt-config",
        "gwt-decisions",
        "gwt-lanes",
        "gwt-records",
        "gwt-spec-links",
        "gwt-voice",
    ],
    // The domain.
    &["gwt-core"],
    // One outside system each.
    &[
        "gwt-clipboard",
        "gwt-docker",
        "gwt-git",
        "gwt-github",
        "gwt-skills",
        "gwt-terminal",
    ],
    // What an agent needs of those.
    &["gwt-agent"],
    // The program: windows, server and commands.
    &["gwt"],
];

fn layer(name: &str) -> Option<usize> {
    LAYERS.iter().position(|layer| layer.contains(&name))
}

/// The gwt crates a manifest uses in production, on any platform.
fn dependencies(manifest: &str) -> Vec<String> {
    let mut production = false;
    let mut found = Vec::new();
    for line in manifest.lines().map(str::trim) {
        if let Some(section) = line.strip_prefix('[') {
            let section = section.trim_end_matches(']');
            production = section == "dependencies"
                || section == "build-dependencies"
                || (section.starts_with("target.") && section.ends_with(".dependencies"));
            continue;
        }
        let name = line
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
            .next()
            .unwrap_or_default();
        if production && (name == "gwt" || name.starts_with("gwt-")) {
            found.push(name.to_string());
        }
    }
    found
}

fn violations(crates: &BTreeMap<String, Vec<String>>) -> Vec<String> {
    let mut violations = Vec::new();
    for (name, uses) in crates {
        let Some(own) = layer(name) else {
            violations.push(format!("{name} has no layer in crate_layers_test.rs"));
            continue;
        };
        for used in uses {
            if layer(used).is_none_or(|used| used >= own) {
                violations.push(format!("{name} uses {used}, which is not in a lower layer"));
            }
        }
    }
    violations
}

#[test]
fn a_crate_uses_only_lower_layers() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let crates = std::fs::read_dir(root)
        .expect("crates")
        .filter_map(|entry| {
            let path = entry.expect("crate").path();
            let manifest = std::fs::read_to_string(path.join("Cargo.toml")).ok()?;
            let name = path.file_name()?.to_string_lossy().into_owned();
            Some((name, dependencies(&manifest)))
        })
        .collect::<BTreeMap<_, _>>();
    assert!(crates["gwt"].len() > 5, "the manifests were not read");
    assert_eq!(
        violations(&crates),
        Vec::<String>::new(),
        "see docs/design-catalog.md DC-3"
    );
}

#[test]
fn an_upward_use_and_a_crate_without_a_layer_are_reported() {
    let manifest = "[package]\nname = \"x\"\n[dependencies]\nserde = \"1\"\ngwt-git = { path = \"../gwt-git\" }\n\
        [target.'cfg(unix)'.dependencies]\ngwt.workspace = true\n[dev-dependencies]\ngwt-agent = \"1\"\n";
    assert_eq!(dependencies(manifest), ["gwt-git", "gwt"]);
    let crates = BTreeMap::from([
        ("gwt-core".to_string(), dependencies(manifest)),
        ("gwt-new".to_string(), Vec::new()),
        ("gwt-agent".to_string(), vec!["gwt-core".to_string()]),
    ]);
    assert_eq!(violations(&crates).len(), 3);
}
