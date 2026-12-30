//! Trial (12/30): what the Specs screen is given, as JSON.
//!
//! ```text
//! specs_dump <repository> [spec id]
//! ```

use std::{collections::BTreeMap, path::PathBuf};

fn main() {
    let mut arguments = std::env::args().skip(1);
    let root = PathBuf::from(arguments.next().expect("a repository"));
    let said = match arguments.next() {
        None => gwt::project_specs::load_specs_view(&root).map(|view| serde_json::to_string(&view)),
        Some(id) => gwt::project_specs::load_spec_detail(
            &root,
            &id,
            Some(("akiojin".to_string(), "gwt".to_string())),
            |_, _| BTreeMap::new(),
        )
        .map(|view| serde_json::to_string(&view)),
    };
    match said {
        Ok(json) => println!("{}", json.expect("JSON")),
        Err(refusal) => {
            eprintln!("{}", refusal.message());
            std::process::exit(1);
        }
    }
}
