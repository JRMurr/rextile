//! Holds the docs to the code: the types in `docs/ipc.md` and the settings in `docs/config.md`.
//! `UPDATE_DOCS=1 cargo nextest run docs::` writes the generated files again.

use std::path::PathBuf;

use serde_json::Value;
use ts_rs::TS;

use crate::actions::{Action, Input};
use crate::config::Config;
use crate::events::{Event, Place};
use crate::listing::{
    Counts, Current, ForwardEntry, HostEntry, Level, Listing, Notice, Overview, Row, RowKind,
};

const UPDATE: &str = "UPDATE_DOCS";
/// A setting without a default, in the table.
const NO_DEFAULT: &str = "none";
/// The longest object kept on one line.
const INLINE_MAX: usize = 80;
const COMMENT_START: &str = "/**";
const COMMENT_END: &str = "*/";

fn path(name: &str) -> PathBuf {
    PathBuf::from(format!("{}/../../docs/{name}", env!("CARGO_MANIFEST_DIR")))
}

/// Check a generated file, or write it if asked to.
fn hold(name: &str, expected: &str) {
    let path = path(name);
    if std::env::var_os(UPDATE).is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, expected).unwrap();
        return;
    }

    let found = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        found == expected,
        "docs/{name} is out of date: run `{UPDATE}=1 cargo nextest run docs::`"
    );
}

/// A type's declaration, its comments in TypeScript's words.
fn declare<T: TS>() -> String {
    let config = ts_rs::Config::new().with_large_int("number");
    let docs = T::docs().unwrap_or_default();
    let text = format!("{docs}{}", T::decl(&config)).replace("`None`", "`null`");
    format!("{}\n", lay_out(&text))
}

/// Put fields, variants and comments on lines of their own: ts-rs runs them together.
fn lay_out(text: &str) -> String {
    let is_union = text.contains("} | {") || text.contains("} & ");
    let base = if is_union { 2 } else { 0 };
    let mut out = String::new();
    let mut depth = 0;
    let mut rest = text;

    while let Some(next) = rest.chars().next() {
        let indent = "  ".repeat(depth + base);
        if rest.starts_with(COMMENT_START) {
            let end = rest.find(COMMENT_END).unwrap() + COMMENT_END.len();
            let indent = if depth == 0 { "" } else { &indent };
            out.push_str(&comment(&rest[..end], indent));
            out.push_str(&format!("\n{indent}"));
            rest = rest[end..].trim_start();
            continue;
        }

        if next == '{' {
            let end = rest.find('}').unwrap() + 1;
            let object = &rest[..end];
            if object.len() <= INLINE_MAX && !object.contains(COMMENT_START) {
                out.push_str(&object.replace(", }", " }"));
                rest = &rest[end..];
                continue;
            }
            depth += 1;
            out.push_str(&format!("{{\n{}", "  ".repeat(depth + base)));
            rest = rest[1..].trim_start();
            continue;
        }

        rest = &rest[next.len_utf8()..];
        match next {
            ',' if depth > 0 => {
                rest = rest.trim_start();
                let closes = rest.starts_with('}');
                out.push_str(&if closes {
                    ";".into()
                } else {
                    format!(";\n{indent}")
                });
            }
            '}' => {
                depth -= 1;
                out.push_str(&format!("\n{}}}", "  ".repeat(depth + base)));
            }
            '=' if is_union && depth == 0 => {
                out.push_str("=\n  | ");
                rest = rest.trim_start();
            }
            '|' if is_union && depth == 0 => {
                out.truncate(out.trim_end().len());
                out.push_str("\n  |");
            }
            _ => out.push(next),
        }
    }
    out.replace("\"kind\":", "kind:")
        .replace("\"event\":", "event:")
}

/// A comment, on one line if it has only one.
fn comment(text: &str, indent: &str) -> String {
    let lines: Vec<&str> = text
        .lines()
        .map(|line| line.trim().trim_start_matches(COMMENT_START))
        .map(|line| {
            line.trim_end_matches(COMMENT_END)
                .trim_start_matches('*')
                .trim()
        })
        .filter(|line| !line.is_empty())
        .collect();
    if let [line] = lines[..] {
        return format!("{COMMENT_START} {line} {COMMENT_END}");
    }
    let body: String = lines
        .iter()
        .map(|line| format!("\n{indent} * {line}"))
        .collect();
    format!("{COMMENT_START}{body}\n{indent} {COMMENT_END}")
}

macro_rules! declare {
    ($($type:ty),+ $(,)?) => {
        [$(declare::<$type>()),+].join("\n")
    };
}

#[test]
fn state_types_match() {
    let types = declare![
        Listing,
        HostEntry,
        ForwardEntry,
        Overview,
        Current,
        Counts,
        Row,
        RowKind,
        Notice,
        Level,
    ];
    hold("types/state.ts", &types);
}

#[test]
fn action_types_match() {
    hold("types/actions.ts", &declare![Action, Input]);
}

#[test]
fn event_types_match() {
    hold("types/events.ts", &declare![Event, Place]);
}

fn schema() -> Value {
    let mut schema = schemars::schema_for!(Config);
    schema.insert("title".into(), "rextile's config.toml".into());
    let mut schema = schema.to_value();
    // Their order depends on a feature that other crates of the workspace turn on.
    schema.sort_all_objects();
    schema
}

#[test]
fn config_schema_matches() {
    let text = serde_json::to_string_pretty(&schema()).unwrap();
    hold("config.schema.json", &format!("{text}\n"));
}

/// The table's settings and defaults are the code's.
#[test]
fn config_table_matches() {
    let page = std::fs::read_to_string(path("config.md")).unwrap();
    let rows = page.lines().filter_map(|line| line.strip_prefix("| `"));
    let mut listed: Vec<(String, String)> = rows
        .map(|row| {
            let cells: Vec<&str> = row.split('|').map(str::trim).collect();
            let default = cells[2].trim_matches('`');
            (cells[0].trim_matches('`').into(), default.into())
        })
        .collect();
    listed.sort();

    let schema = schema();
    let settings = schema["properties"].as_object().unwrap();
    let mut expected: Vec<(String, String)> = settings
        .iter()
        .map(|(name, setting)| (name.clone(), default(&setting["default"])))
        .collect();
    expected.sort();

    assert_eq!(listed, expected);
}

fn default(value: &Value) -> String {
    match value {
        Value::Null => NO_DEFAULT.into(),
        Value::Object(map) if map.is_empty() => NO_DEFAULT.into(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}
