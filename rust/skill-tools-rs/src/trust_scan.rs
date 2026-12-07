//! Portable Verus trust-marker scanner (port of `trust_scan_adapter.py`).
//!
//! A lightweight token scanner, not a Rust parser: attributes are read as
//! balanced token trees before falling back to same-line text patterns, so
//! multiline and nested `cfg_attr` markers stay visible to reviewers.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use anyhow::Result;
use regex::{Regex, RegexBuilder};
use serde_json::{Value, json};
use walkdir::WalkDir;

use crate::util::read_text;

const TEXT_PATTERNS: [(&str, &str); 13] = [
    ("assume", r"assume\s*\("),
    ("admit", r"admit\s*\("),
    ("assume_specification", r"assume_specification"),
    ("assume_termination", r"assume_termination"),
    (
        "external_type_specification",
        r"external_type_specification",
    ),
    (
        "external_trait_specification",
        r"external_trait_specification",
    ),
    ("external_trait_extension", r"external_trait_extension"),
    ("exec_spec_unverified", r"exec_spec_unverified\s*!"),
    ("external_fn_specification", r"external_fn_specification"),
    ("broadcast_axiom", r"broadcast\s+axiom"),
    ("axiom", r"\baxiom\b"),
    ("cfg_verus_only", r"cfg\s*\([^)]*verus_only"),
    (
        "code_parity_signal",
        r"when_used_as_spec|dual_spec|spec_exec|exec_spec",
    ),
];

fn compile(pattern: &str, multi_line: bool) -> Regex {
    RegexBuilder::new(pattern)
        .case_insensitive(true)
        .multi_line(multi_line)
        .build()
        .unwrap_or_else(|_| Regex::new("$^").unwrap_or_else(|_| std::process::abort()))
}

struct Matchers {
    external_body: Regex,
    external: Regex,
    verus_verify_body: Regex,
    verus_verify: Regex,
    cfg_attr: Regex,
    verus_only: Regex,
    attr_start: Regex,
    text: Vec<(&'static str, Regex)>,
}

fn matchers() -> &'static Matchers {
    static CELL: OnceLock<Matchers> = OnceLock::new();
    CELL.get_or_init(|| Matchers {
        external_body: compile(r"verifier\s*(?:::|\()\s*external_body\b", false),
        external: compile(r"verifier\s*(?:::|\()\s*external\b", false),
        verus_verify_body: compile(r"verus_verify\s*\(\s*external_body\b", false),
        verus_verify: compile(r"verus_verify\s*\(\s*external\b", false),
        cfg_attr: compile(r"cfg_attr\s*\(", false),
        verus_only: compile(r"\bverus_only\b", false),
        attr_start: compile(r"#\s*\[", false),
        text: TEXT_PATTERNS
            .iter()
            .map(|(kind, pattern)| (*kind, compile(pattern, true)))
            .collect(),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Marker {
    pub file: String,
    pub line: usize,
    pub column: usize,
    pub scope: String,
    pub kind: String,
    pub scan: String,
    pub text: String,
}

impl Marker {
    pub fn to_value(&self) -> Value {
        json!({
            "file": self.file, "line": self.line, "column": self.column, "scope": self.scope,
            "kind": self.kind, "scan": self.scan, "text": self.text,
        })
    }

    fn sort_key(&self) -> (&str, usize, usize, &str) {
        (&self.file, self.line, self.column, &self.kind)
    }
}

fn line_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0];
    starts.extend(text.match_indices('\n').map(|(index, _)| index + 1));
    starts
}

/// 1-based line and column (in characters) of a byte offset.
fn line_col(text: &str, starts: &[usize], offset: usize) -> (usize, usize) {
    let line = starts
        .partition_point(|start| *start <= offset)
        .saturating_sub(1);
    let column = text[starts[line]..offset].chars().count() + 1;
    (line + 1, column)
}

fn close_attribute(text: &str, bracket_start: usize) -> Option<usize> {
    let mut depth = 0i32;
    let mut in_string = false;
    let mut escape = false;
    for (offset, byte) in text.bytes().enumerate().skip(bracket_start) {
        if in_string {
            if escape {
                escape = false;
            } else if byte == b'\\' {
                escape = true;
            } else if byte == b'"' {
                in_string = false;
            }
        } else if byte == b'"' {
            in_string = true;
        } else if byte == b'[' {
            depth += 1;
        } else if byte == b']' {
            depth -= 1;
            if depth == 0 {
                return Some(offset + 1);
            }
        }
    }
    None
}

fn attributes(text: &str) -> Vec<(usize, &str)> {
    let mut found = Vec::new();
    for start in matchers().attr_start.find_iter(text) {
        let Some(bracket) = text[start.start()..]
            .find('[')
            .map(|index| index + start.start())
        else {
            continue;
        };
        if let Some(end) = close_attribute(text, bracket) {
            found.push((start.start(), &text[start.start()..end]));
        }
    }
    found
}

/// Source text with its line table, shared by every marker found in one file.
struct Source<'a> {
    path: &'a Path,
    scope: &'a str,
    text: &'a str,
    starts: &'a [usize],
}

fn make_marker(
    source: &Source<'_>,
    offset: usize,
    kind: &str,
    scan: &str,
    snippet: &str,
) -> Marker {
    let (line, column) = line_col(source.text, source.starts, offset);
    let (path, scope) = (source.path, source.scope);
    Marker {
        file: path.to_string_lossy().into_owned(),
        line,
        column,
        scope: scope.to_string(),
        kind: kind.to_string(),
        scan: scan.to_string(),
        text: snippet.split_whitespace().collect::<Vec<_>>().join(" "),
    }
}

fn attribute_markers(path: &Path, scope: &str, text: &str, starts: &[usize]) -> Vec<Marker> {
    let m = matchers();
    let source = Source {
        path,
        scope,
        text,
        starts,
    };
    let mut markers = Vec::new();
    for (start, attr) in attributes(text) {
        let kind = if m.cfg_attr.is_match(attr) {
            if m.external_body.is_match(attr) || m.verus_verify_body.is_match(attr) {
                "cfg_attr_verifier_external_body"
            } else if m.external.is_match(attr) || m.verus_verify.is_match(attr) {
                "cfg_attr_verifier_external"
            } else if m.verus_only.is_match(attr) {
                "cfg_attr_verus_only"
            } else {
                "cfg_attr"
            }
        } else if m.external_body.is_match(attr) {
            "verifier_external_body"
        } else if m.external.is_match(attr) {
            "verifier_external"
        } else if m.verus_verify_body.is_match(attr) {
            "verus_verify_external_body"
        } else if m.verus_verify.is_match(attr) {
            "verus_verify_external"
        } else {
            continue;
        };
        markers.push(make_marker(&source, start, kind, "token-tree", attr));
    }
    markers
}

fn text_markers(path: &Path, scope: &str, text: &str, starts: &[usize]) -> Vec<Marker> {
    let source = Source {
        path,
        scope,
        text,
        starts,
    };
    let mut markers = Vec::new();
    let mut axiom_spans: Vec<std::ops::Range<usize>> = Vec::new();
    for (kind, pattern) in &matchers().text {
        for hit in pattern.find_iter(text) {
            if *kind == "broadcast_axiom" {
                axiom_spans.push(hit.range());
            }
            if *kind == "axiom" && axiom_spans.iter().any(|span| span.contains(&hit.start())) {
                continue;
            }
            markers.push(make_marker(
                &source,
                hit.start(),
                kind,
                "text",
                hit.as_str(),
            ));
        }
    }
    markers
}

fn sorted(mut markers: Vec<Marker>) -> Vec<Marker> {
    markers.sort_by(|left, right| left.sort_key().cmp(&right.sort_key()));
    markers
}

pub fn scan_file(path: &Path, scope: &str) -> Result<Vec<Marker>> {
    let text = read_text(path)?;
    let starts = line_starts(&text);
    let mut markers = attribute_markers(path, scope, &text, &starts);
    markers.extend(text_markers(path, scope, &text, &starts));
    Ok(sorted(markers))
}

pub fn scan_paths(paths: &[PathBuf], scope: &str) -> Result<Vec<Marker>> {
    let mut markers = Vec::new();
    for path in paths {
        if path.is_dir() {
            let mut children: Vec<PathBuf> = WalkDir::new(path)
                .into_iter()
                .filter_map(Result::ok)
                .map(walkdir::DirEntry::into_path)
                .filter(|child| child.extension().is_some_and(|ext| ext == "rs") && !child.is_dir())
                .collect();
            children.sort();
            for child in children {
                markers.extend(scan_file(&child, scope)?);
            }
        } else {
            markers.extend(scan_file(path, scope)?);
        }
    }
    Ok(sorted(markers))
}
