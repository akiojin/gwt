//! Says what is wrong with the form of an operation's parameters without
//! repeating what the caller wrote (Issue #9886,
//! gwtd-envelope-structured-response FR-008, FR-009).
//!
//! Serde's text for a value it refuses holds that value, and a value can be a
//! secret, so it never leaves here. What does leave comes from the types: the
//! names of their keys, the forms they expect and the choices they offer. The
//! one exception is the name of an unknown key, which [`speakable`] screens.
//!
//! Serde does not say where in the value it stopped, and what an internally
//! tagged enum holds is out of reach of a wrapper that follows the path. So the
//! place is found by trying: the value is read again with one place changed,
//! and the place whose change changes the refusal is the one it was about.

use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use super::CliParseError;

/// How many places of a value are tried before the answer goes without one.
const MAX_PLACES: usize = 200;

/// Read `value` as a `T`. `root` is the parameter it came from, or empty when
/// it is the whole of `params`.
pub(in crate::cli) fn decode<T: DeserializeOwned>(
    root: &str,
    value: &Value,
) -> Result<T, CliParseError> {
    serde_json::from_value(value.clone()).map_err(|error| {
        let refusal = Refusal::<T> {
            root,
            value,
            text: error.to_string(),
            read: std::marker::PhantomData,
        };
        CliParseError::InvalidParams(refusal.describe())
    })
}

/// [`decode`], with what the parameter is for a caller who has it wrong.
pub(in crate::cli) fn decode_with_help<T: DeserializeOwned>(
    root: &str,
    value: &Value,
    help: &'static str,
) -> Result<T, CliParseError> {
    decode(root, value).map_err(|error| CliParseError::InvalidParams(format!("{error}. {help}")))
}

/// The refusal of the keys in `unknown`, which `operation` does not take.
pub(in crate::cli) fn unknown_params<'a>(
    operation: &str,
    unknown: impl IntoIterator<Item = &'a str>,
    accepted: &[&str],
) -> CliParseError {
    let (named, hidden): (Vec<&str>, Vec<&str>) =
        unknown.into_iter().partition(|key| speakable(key));
    let mut what = named.join(", ");
    if !hidden.is_empty() {
        if !what.is_empty() {
            what.push_str(" and ");
        }
        what.push_str("(a name that is not repeated here)");
    }
    CliParseError::InvalidParams(format!(
        "{operation} does not accept the parameter{} {what}; accepted: {}",
        if named.len() + hidden.len() == 1 {
            ""
        } else {
            "s"
        },
        if accepted.is_empty() {
            "(this operation takes no parameters)".to_string()
        } else {
            accepted.join(", ")
        }
    ))
}

/// Whether the name of a key the caller made up may be repeated: it has the
/// form of a parameter name, `snake_case` or `camelCase`, and not the form of a
/// secret, which mixes capitals and digits.
fn speakable(key: &str) -> bool {
    let all = |allowed: fn(&u8) -> bool| key.as_bytes().iter().all(allowed);
    key.len() <= 40
        && key.starts_with(|first: char| first.is_ascii_lowercase())
        && (all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'_')
            || all(u8::is_ascii_alphabetic))
        && gwt_core::process_console::redact_line(key) == key
}

/// What serde said, without the values.
#[derive(Debug, PartialEq, Eq)]
enum Fault<'a> {
    UnknownKey {
        key: &'a str,
        accepted: Vec<&'a str>,
    },
    MissingKey(&'a str),
    UnknownChoice {
        choice: &'a str,
        accepted: Vec<&'a str>,
    },
    WrongType {
        found: &'a str,
        expected: &'a str,
    },
    Other,
}

impl<'a> Fault<'a> {
    fn read(text: &'a str) -> Self {
        // What the caller wrote stands before what the type expects, so the
        // last separator is the one that serde put there.
        let named = |rest: &'a str| match rest.rsplit_once("`, expected ") {
            Some((name, accepted)) => (name, quoted(accepted)),
            None => (
                rest.split_once("`, ").map_or(rest, |(name, _)| name),
                Vec::new(),
            ),
        };
        if let Some(rest) = text.strip_prefix("unknown field `") {
            let (key, accepted) = named(rest);
            return Self::UnknownKey { key, accepted };
        }
        if let Some(rest) = text.strip_prefix("unknown variant `") {
            let (choice, accepted) = named(rest);
            return Self::UnknownChoice { choice, accepted };
        }
        if let Some(name) = text
            .strip_prefix("missing field `")
            .and_then(|rest| rest.strip_suffix('`'))
        {
            return Self::MissingKey(name);
        }
        ["invalid type: ", "invalid value: "]
            .iter()
            .find_map(|prefix| text.strip_prefix(prefix)?.rsplit_once(", expected "))
            .map_or(Self::Other, |(found, expected)| Self::WrongType {
                found,
                expected,
            })
    }
}

/// The names between backticks.
fn quoted(list: &str) -> Vec<&str> {
    list.split('`').skip(1).step_by(2).collect()
}

fn listed(names: &[&str]) -> String {
    names
        .iter()
        .map(|name| format!("`{name}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

struct Refusal<'a, T> {
    root: &'a str,
    value: &'a Value,
    text: String,
    read: std::marker::PhantomData<T>,
}

impl<T: DeserializeOwned> Refusal<'_, T> {
    fn describe(&self) -> String {
        match Fault::read(&self.text) {
            Fault::UnknownKey { key, accepted } => {
                let place = self.unknown_key_place(key);
                let key = if speakable(key) {
                    format!("unknown key `{key}`")
                } else {
                    "unknown key (its name is not repeated here)".to_string()
                };
                let accepted = if accepted.is_empty() {
                    "it takes no other keys".to_string()
                } else {
                    format!("accepted keys: {}", listed(&accepted))
                };
                format!("{key}{}; {accepted}", self.inside(place.as_deref()))
            }
            Fault::MissingKey(key) => {
                let place = self.missing_key_place(key);
                let keys = place
                    .as_deref()
                    .and_then(|place| self.form(place, self.value.pointer(place)?.as_object()?))
                    .map(|form| format!("; {form}"))
                    .unwrap_or_default();
                format!("missing key `{key}`{}{keys}", self.inside(place.as_deref()))
            }
            Fault::UnknownChoice { choice, accepted } => {
                let place = self.place(|value| value == choice, None);
                let subject = self.subject(place.as_deref());
                if accepted.is_empty() {
                    format!("{subject} is not one of its choices")
                } else {
                    format!("{subject} must be one of {}", listed(&accepted))
                }
            }
            Fault::WrongType { found, expected } => {
                let place = self.place(|value| is_what_serde_found(value, found), Some(expected));
                let form = place
                    .as_deref()
                    .filter(|_| is_an_object(expected))
                    .and_then(|place| self.form(place, &Map::new()))
                    .map(|form| format!("; {form}"))
                    .unwrap_or_default();
                format!(
                    "{} must be {}{form}",
                    self.subject(place.as_deref()),
                    type_in_words(expected)
                )
            }
            Fault::Other => format!("{} does not have the accepted form", self.subject(None)),
        }
    }

    /// What serde says when `edit` has changed the value, or `None` when it
    /// then takes it.
    fn retry(&self, edit: impl FnOnce(&mut Value)) -> Option<String> {
        let mut changed = self.value.clone();
        edit(&mut changed);
        serde_json::from_value::<T>(changed)
            .err()
            .map(|error| error.to_string())
    }

    fn settles(&self, edit: impl FnOnce(&mut Value)) -> bool {
        self.retry(edit).as_ref() != Some(&self.text)
    }

    /// The place of the value that serde refused, among those that `could_be`.
    /// Another type there is refused in the same words, when `expected` says
    /// which.
    fn place(&self, could_be: impl Fn(&Value) -> bool, expected: Option<&str>) -> Option<String> {
        self.places(could_be).into_iter().find(|place| {
            let answer = self.retry(|value| {
                if let Some(refused) = value.pointer_mut(place) {
                    *refused = match refused {
                        Value::Bool(_) => 0.into(),
                        _ => true.into(),
                    };
                }
            });
            match answer.as_deref().map(Fault::read) {
                Some(Fault::WrongType { expected: now, .. }) if expected.is_some() => {
                    answer.as_ref() != Some(&self.text) && Some(now) == expected
                }
                _ => answer.as_ref() != Some(&self.text),
            }
        })
    }

    /// The object that has the unknown `key`.
    fn unknown_key_place(&self, key: &str) -> Option<String> {
        self.places(|value| value.get(key).is_some())
            .into_iter()
            .find(|place| {
                self.settles(|value| {
                    if let Some(object) = value.pointer_mut(place).and_then(Value::as_object_mut) {
                        if let Some(moved) = object.remove(key) {
                            object.insert(String::new(), moved);
                        }
                    }
                })
            })
    }

    /// The object that has to have the missing `key`.
    fn missing_key_place(&self, key: &str) -> Option<String> {
        self.places(|value| value.is_object() && value.get(key).is_none())
            .into_iter()
            .find(|place| {
                let answer = self.retry(|value| insert(value, place, key, Value::Null));
                answer.as_ref() != Some(&self.text)
                    && !answer.is_some_and(|text| {
                        matches!(Fault::read(&text), Fault::UnknownKey { key: refused, .. } if refused == key)
                    })
            })
    }

    /// The keys that the object at `place` takes, asked for with a key that no
    /// type has. `object` is what stands there meanwhile.
    fn form(&self, place: &str, object: &Map<String, Value>) -> Option<String> {
        let ask = |object: &Map<String, Value>| {
            self.retry(|value| {
                if let Some(target) = value.pointer_mut(place) {
                    *target = Value::Object(object.clone());
                }
            })
        };
        let mut object = object.clone();
        object.insert(String::new(), Value::Null);
        let answer = ask(&object)?;
        match Fault::read(&answer) {
            Fault::UnknownKey { key: "", accepted } if !accepted.is_empty() => {
                Some(format!("accepted keys: {}", listed(&accepted)))
            }
            Fault::MissingKey(tag) => {
                object.insert(tag.to_string(), "".into());
                let answer = ask(&object)?;
                match Fault::read(&answer) {
                    Fault::UnknownChoice { accepted, .. } if !accepted.is_empty() => {
                        Some(format!("its `{tag}` is one of {}", listed(&accepted)))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// The JSON pointers of the values that `could_be` holds for, what is
    /// inside a value before the value itself.
    fn places(&self, could_be: impl Fn(&Value) -> bool) -> Vec<String> {
        fn walk(
            value: &Value,
            place: &str,
            could_be: &dyn Fn(&Value) -> bool,
            found: &mut Vec<String>,
        ) {
            match value {
                Value::Object(object) => {
                    for (key, value) in object {
                        let key = key.replace('~', "~0").replace('/', "~1");
                        walk(value, &format!("{place}/{key}"), could_be, found);
                    }
                }
                Value::Array(items) => {
                    for (index, value) in items.iter().enumerate() {
                        walk(value, &format!("{place}/{index}"), could_be, found);
                    }
                }
                _ => {}
            }
            if found.len() < MAX_PLACES && could_be(value) {
                found.push(place.to_string());
            }
        }
        let mut found = Vec::new();
        walk(self.value, "", &could_be, &mut found);
        found
    }

    /// `place` as a caller writes it, such as `action.children[1].title`.
    fn written(&self, place: &str) -> String {
        let mut written = self.root.to_string();
        let mut value = self.value;
        for step in place.split('/').skip(1) {
            let key = step.replace("~1", "/").replace("~0", "~");
            if let Value::Array(items) = value {
                written.push_str(&format!("[{key}]"));
                let Some(item) = key.parse().ok().and_then(|index: usize| items.get(index)) else {
                    break;
                };
                value = item;
                continue;
            }
            if !written.is_empty() {
                written.push('.');
            }
            // A map can have any key, so its keys are the caller's words too.
            written.push_str(if speakable(&key) { &key } else { "?" });
            let Some(inner) = value.get(&key) else { break };
            value = inner;
        }
        written
    }

    /// ` in <place>`, or nothing for the parameters themselves.
    fn inside(&self, place: Option<&str>) -> String {
        match self.written(place.unwrap_or_default()) {
            written if written.is_empty() => String::new(),
            written => format!(" in `{written}`"),
        }
    }

    fn subject(&self, place: Option<&str>) -> String {
        let written = self.written(place.unwrap_or_default());
        match (place, written.is_empty()) {
            (Some(_), false) => format!("`{written}`"),
            (None, false) => format!("a value in `{written}`"),
            _ => "a value in params".to_string(),
        }
    }
}

fn insert(value: &mut Value, place: &str, key: &str, new: Value) {
    if let Some(object) = value.pointer_mut(place).and_then(Value::as_object_mut) {
        object.insert(key.to_string(), new);
    }
}

/// Whether `found`, serde's words for the value it refused, are about `value`.
fn is_what_serde_found(value: &Value, found: &str) -> bool {
    match value {
        Value::Null => found == "null",
        Value::Bool(_) => found.starts_with("boolean "),
        Value::Number(number) => quoted(found)
            .first()
            .is_some_and(|found| found.parse().ok() == number.as_f64()),
        Value::String(text) => found == format!("string {text:?}"),
        Value::Array(_) => found == "sequence",
        Value::Object(_) => found == "map",
    }
}

fn is_an_object(expected: &str) -> bool {
    ["a map", "struct ", "internally tagged enum "]
        .iter()
        .any(|object| expected.starts_with(object))
}

/// Serde names types as Rust does; the caller writes JSON.
fn type_in_words(expected: &str) -> &str {
    match expected {
        "a sequence" => "an array",
        "u64" | "u32" | "u16" | "u8" | "usize" => "a whole number, 0 or more",
        "i64" | "i32" | "i16" | "i8" | "isize" => "a whole number",
        "f64" | "f32" => "a number",
        expected if is_an_object(expected) => "an object",
        expected if expected.starts_with("enum ") => "one of its choices",
        expected => expected,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;
    use serde_json::json;

    #[derive(Debug, Deserialize)]
    #[serde(deny_unknown_fields)]
    #[allow(dead_code)]
    struct Draft {
        id: String,
        numbers: Vec<u64>,
        note: Option<String>,
    }

    #[derive(Debug, Deserialize)]
    #[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
    #[allow(dead_code)]
    enum Action {
        Split { root: Draft, children: Vec<Draft> },
        Close {},
    }

    fn said(value: Value) -> String {
        match decode::<Action>("action", &value) {
            Err(CliParseError::InvalidParams(text)) => text,
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    fn draft() -> Value {
        json!({"id": "a", "numbers": [1]})
    }

    #[test]
    fn names_the_key_and_the_place_inside_a_tagged_enum() {
        for (value, expected) in [
            (
                json!({"kind": "split", "root": draft(), "tasks": []}),
                "unknown key `tasks` in `action`; accepted keys: `root`, `children`",
            ),
            (
                json!({"kind": "close", "root": draft()}),
                "unknown key `root` in `action`; it takes no other keys",
            ),
            (
                json!({"kind": "split", "root": draft()}),
                "missing key `children` in `action`; accepted keys: `root`, `children`",
            ),
            (
                json!({"kind": "split", "root": draft(), "children": [draft(), {"id": "b"}]}),
                "missing key `numbers` in `action.children[1]`; accepted keys: `id`, `numbers`, `note`",
            ),
            (
                json!({"kind": "split", "root": {"id": {}, "numbers": []}, "children": []}),
                "`action.root.id` must be a string",
            ),
            (
                json!({"kind": "split", "root": {"id": "a", "numbers": [1, -2]}, "children": []}),
                "`action.root.numbers[1]` must be a whole number, 0 or more",
            ),
            (
                json!({"kind": "split", "root": draft(), "children": "split"}),
                "`action.children` must be an array",
            ),
            (
                json!({"kind": "split", "root": "a", "children": []}),
                "`action.root` must be an object; accepted keys: `id`, `numbers`, `note`",
            ),
            (
                json!({"kind": "merge"}),
                "`action.kind` must be one of `split`, `close`",
            ),
            (
                json!({}),
                "missing key `kind` in `action`; its `kind` is one of `split`, `close`",
            ),
            (
                json!("split"),
                "`action` must be an object; its `kind` is one of `split`, `close`",
            ),
        ] {
            assert_eq!(said(value.clone()), expected, "{value}");
        }
    }

    /// The same fault twice: the place is the one serde stopped at.
    #[test]
    fn names_a_place_when_two_places_have_the_same_fault() {
        let short = json!({"id": "a"});
        let text = said(json!({"kind": "split", "root": draft(), "children": [short, short]}));
        assert!(text.contains("`action.children[0]`"), "{text}");
        let text = said(json!({"kind": "split", "root": draft(), "children": [{}, 3]}));
        assert!(text.contains("`action.children["), "{text}");
    }

    #[test]
    fn a_value_never_leaves_and_a_key_only_in_the_form_of_a_name() {
        const SECRET: &str = "hunter`, expected `x";
        for value in [
            json!({"kind": SECRET}),
            json!({"kind": "split", "root": {"id": [SECRET], "numbers": []}, "children": []}),
            json!({"kind": "split", "root": {"id": "a", "numbers": SECRET}, "children": []}),
            json!({"kind": "split", "root": SECRET, "children": []}),
            json!({"kind": "split", "root": draft(), "children": [], SECRET: 1}),
            json!(SECRET),
        ] {
            let text = said(value.clone());
            assert!(!text.contains("hunter"), "{value}: {text}");
        }
        for key in [
            "private-key",
            "ghp_16c7e42f292c6912e7710c838347ae17",
            "Token",
            "aB3xK9",
            "",
            "名前",
        ] {
            let text = said(json!({"kind": "close", key: 1}));
            assert!(key.is_empty() || !text.contains(key), "{key}: {text}");
            assert!(text.contains("not repeated here"), "{text}");
        }
    }

    /// A long value costs a bounded number of tries.
    #[test]
    fn a_long_value_is_refused_without_a_place() {
        // Every item equals what is refused, and only the last stands where a
        // string has to be.
        let drafts = vec![json!({"id": "same", "numbers": [], "note": "same"}); MAX_PLACES];
        let text = said(
            json!({"kind": "split", "children": drafts, "root": {"id": "a", "numbers": "same"}}),
        );
        assert_eq!(text, "a value in `action` must be an array");
    }

    #[test]
    fn unknown_params_lists_what_the_operation_takes() {
        let text = |unknown: &[&str], accepted: &[&str]| {
            unknown_params("a.b", unknown.iter().copied(), accepted).to_string()
        };
        assert_eq!(
            text(&["projectRoot"], &["issue", "spec"]),
            "a.b does not accept the parameter projectRoot; accepted: issue, spec"
        );
        assert_eq!(
            text(&["branch", "private-key"], &[]),
            "a.b does not accept the parameters branch and (a name that is not repeated here); accepted: (this operation takes no parameters)"
        );
    }
}
