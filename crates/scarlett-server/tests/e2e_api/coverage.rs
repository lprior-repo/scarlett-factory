use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use crate::{normalize, registered_operations};

const VERBS: [&str; 5] = ["GET", "POST", "PUT", "PATCH", "DELETE"];
const MARKERS: [(&str, Option<&str>); 7] = [
    (".get(", Some("GET")),
    (".post(", Some("POST")),
    (".put(", Some("PUT")),
    (".patch(", Some("PATCH")),
    (".delete(", Some("DELETE")),
    (".call(", None),
    (".send(", None),
];
const SKIPPED: [&str; 3] = ["coverage.rs", "cases.rs", "bodies.rs"];

fn sources(dir: &Path, found: &mut Vec<String>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            sources(&path, found);
        } else if path.extension().is_some_and(|ext| ext == "rs")
            && !SKIPPED.iter().any(|name| path.ends_with(name))
        {
            if let Ok(text) = fs::read_to_string(&path) {
                found.push(text);
            }
        }
    }
}

fn literals(text: &str) -> Vec<(usize, String)> {
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'"' {
            let start = index;
            let mut value = Vec::new();
            index += 1;
            while index < bytes.len() && bytes[index] != b'"' {
                if bytes[index] == b'\\' && index + 1 < bytes.len() {
                    index += 1;
                }
                value.push(bytes[index]);
                index += 1;
            }
            found.push((start, String::from_utf8_lossy(&value).into_owned()));
        }
        index += 1;
    }
    found
}

fn template(literal: &str) -> String {
    let path = literal.split('?').next().unwrap_or(literal);
    path.replace("{{", "{").replace("}}", "}")
}

fn matches(called: &str, registered: &str) -> bool {
    let called: Vec<&str> = called.split('/').collect();
    let registered: Vec<&str> = registered.split('/').collect();
    called.len() == registered.len()
        && called
            .iter()
            .zip(&registered)
            .all(|(have, want)| *want == "*" || have == want)
}

fn called_operations() -> BTreeSet<(String, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let mut files = Vec::new();
    sources(&root.join("e2e_api"), &mut files);
    let mut called = BTreeSet::new();
    for text in &files {
        let strings = literals(text);
        for (position, (start, value)) in strings.iter().enumerate() {
            if let Some((verb, path)) = value.split_once(' ') {
                if VERBS.contains(&verb) && path.starts_with('/') {
                    called.insert((verb.to_owned(), normalize(&template(path))));
                    continue;
                }
            }
            if !value.starts_with('/') {
                continue;
            }
            let mut from = start.saturating_sub(200);
            while !text.is_char_boundary(from) {
                from += 1;
            }
            let before = &text[from..*start];
            let marker = MARKERS
                .iter()
                .filter_map(|(name, verb)| before.rfind(name).map(|at| (at, *verb)))
                .max_by_key(|(at, _)| *at);
            let Some((at, verb)) = marker else {
                continue;
            };
            if before[at..].contains(';') {
                continue;
            }
            let verb = match verb {
                Some(verb) => Some(verb.to_owned()),
                None => position
                    .checked_sub(1)
                    .and_then(|previous| strings.get(previous))
                    .filter(|(_, candidate)| VERBS.contains(&candidate.as_str()))
                    .map(|(_, candidate)| candidate.clone()),
            };
            if let Some(verb) = verb {
                called.insert((verb, normalize(&template(value))));
            }
        }
    }
    if let Some(file) = std::env::var_os("SCARLETT_E2E_CALLS_FILE") {
        for line in fs::read_to_string(file).unwrap_or_default().lines() {
            if let Some((verb, path)) = line.split_once(' ') {
                called.insert((verb.to_owned(), normalize(path)));
            }
        }
    }
    called
}

#[test]
fn every_registered_operation_is_called_by_an_e2e_test() {
    let registered = registered_operations();
    let called = called_operations();
    assert!(called.len() > 100, "scanned calls: {}", called.len());
    let uncovered: Vec<&String> = registered
        .iter()
        .filter(|((verb, path), _)| {
            !called
                .iter()
                .any(|(called_verb, called_path)| called_verb == verb && matches(called_path, path))
        })
        .map(|(_, label)| label)
        .collect();
    assert!(
        uncovered.is_empty(),
        "{} of {} registered operations are not called by any e2e test:\n{}",
        uncovered.len(),
        registered.len(),
        uncovered
            .iter()
            .map(|label| label.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    );
}
