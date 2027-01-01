use crate::error::{Result, io_error};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub fn or_empty(value: Option<&str>) -> &str {
    match value {
        Some(text) => text,
        None => "",
    }
}

pub fn before<'a>(text: &'a str, separator: &str) -> &'a str {
    match text.split_once(separator) {
        Some((head, _)) => head,
        None => text,
    }
}

pub fn strip_or_same<'a>(text: &'a str, prefix: &str) -> &'a str {
    match text.strip_prefix(prefix) {
        Some(rest) => rest,
        None => text,
    }
}

pub fn between<'a>(text: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let (_, rest) = text.split_once(open)?;
    rest.split_once(close).map(|(body, _)| body)
}

pub fn first_segment(path: &str) -> &str {
    before(path.trim_start_matches('/'), "/")
}

pub fn line_number(text: &str, offset: usize) -> usize {
    text.split_at_checked(offset).map_or(0, |(head, _)| head.matches('\n').count() + 1)
}

pub fn count_in<K: Ord>(map: &BTreeMap<K, usize>, key: &K) -> usize {
    map.get(key).map_or(0, |count| *count)
}

pub fn file_stem(path: &Path) -> String {
    path.file_stem().map_or_else(String::new, |name| name.to_string_lossy().into_owned())
}

pub fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(String::new, |name| name.to_string_lossy().into_owned())
}

pub fn list_dir(dir: &Path) -> Result<Vec<PathBuf>> {
    let entries = std::fs::read_dir(dir).map_err(|error| io_error(dir, error))?;
    let mut paths = Vec::new();
    for entry in entries {
        paths.push(entry.map_err(|error| io_error(dir, error))?.path());
    }
    paths.sort();
    Ok(paths)
}

pub fn is_extension(path: &Path, extension: &str) -> bool {
    path.extension().is_some_and(|found| found == extension)
}
