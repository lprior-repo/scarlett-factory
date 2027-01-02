pub mod design;
pub mod registry;

use crate::error::{RequirementError, Result, io_error};
use crate::source::{SOURCES, Source};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Extracted {
    pub source: Source,
    pub key: String,
    pub area: String,
    pub location: String,
    pub title: String,
}

#[derive(Debug)]
pub struct SourceSet {
    pub source: Source,
    pub rows: Vec<Extracted>,
}

#[derive(Debug, Default)]
pub struct Extraction {
    pub rows: Vec<SourceSet>,
    pub witnesses: Vec<SourceSet>,
    pub catalog_sha256: String,
}

pub struct Collector {
    source: Source,
    seen: HashMap<String, usize>,
    rows: Vec<Extracted>,
}

pub fn clean(text: &str) -> String {
    text.replace('\n', " ")
        .replace(" | ", " / ")
        .trim()
        .to_string()
}

pub fn slug(text: &str) -> String {
    let mapped: String = text
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let parts: Vec<&str> = mapped.split('-').filter(|part| !part.is_empty()).collect();
    if parts.is_empty() {
        "root".to_string()
    } else {
        parts.join("-")
    }
}

impl Collector {
    pub fn new(source: Source) -> Collector {
        Collector {
            source,
            seen: HashMap::new(),
            rows: Vec::new(),
        }
    }

    pub fn push(&mut self, key: &str, area: &str, location: &str, title: &str) {
        let key = clean(key);
        let count = self.seen.entry(key.to_string()).or_insert(0);
        *count += 1;
        let unique = if *count == 1 {
            key
        } else {
            format!("{key}#{count}")
        };
        self.rows.push(Extracted {
            source: self.source,
            key: unique,
            area: slug(area),
            location: clean(location),
            title: clean(title),
        });
    }

    pub fn finish(self) -> SourceSet {
        SourceSet {
            source: self.source,
            rows: self.rows,
        }
    }
}

pub fn read_text(path: &Path) -> Result<String> {
    std::fs::read_to_string(path).map_err(|error| io_error(path, error))
}

const CATALOGS: [&str; 3] = [
    "requirements/source/api-operations.txt",
    "requirements/source/agent-and-screen-behaviors.txt",
    "requirements/source/workflow-behaviors.txt",
];
const MAX_CATALOG_BYTES: u64 = 512 * 1024;
const MAX_CATALOG_ROWS: usize = 999;

pub fn extract(docs: &Path, registry: &Path) -> Result<Extraction> {
    let mut catalog = BTreeMap::new();
    let mut ids = HashSet::new();
    let mut digest = Sha256::new();
    for file in CATALOGS {
        let path = docs.join(file);
        let mut text = String::new();
        std::fs::File::open(&path)
            .and_then(|file| file.take(MAX_CATALOG_BYTES + 1).read_to_string(&mut text))
            .map_err(|error| io_error(&path, error))?;
        if text.len() as u64 > MAX_CATALOG_BYTES {
            return Err(catalog_error(&path, 0, "catalog exceeds size limit"));
        }
        digest.update((text.len() as u64).to_be_bytes());
        digest.update(text.as_bytes());
        for (index, line) in text.lines().enumerate() {
            let number = index + 1;
            if number > MAX_CATALOG_ROWS {
                return Err(catalog_error(&path, number, "catalog exceeds row limit"));
            }
            let row = parse_catalog_row(&path, &format!("docs/{file}:{number}"), number, line)?;
            if !ids.insert((row.source, row.key.clone())) {
                return Err(catalog_error(&path, number, "duplicate requirement id"));
            }
            catalog.entry(row.source).or_insert_with(Vec::new).push(row);
        }
    }
    let mut rows = vec![design::extract(docs)?];
    rows.extend(SOURCES.into_iter().filter(|source| *source != Source::Design).map(|source| {
        let rows = match catalog.remove(&source) {
            Some(rows) => rows,
            None => Vec::new(),
        };
        SourceSet { source, rows }
    }));
    Ok(Extraction {
        rows,
        witnesses: registry::extract(registry)?,
        catalog_sha256: format!("{:x}", digest.finalize()),
    })
}

fn catalog_error(path: &Path, line: usize, reason: &str) -> RequirementError {
    RequirementError::Input { path: path.to_path_buf(), line, reason: reason.to_string() }
}

fn parse_catalog_row(path: &Path, location: &str, number: usize, line: &str) -> Result<Extracted> {
    let Some((id, rest)) = line.split_once(" | ") else {
        return Err(catalog_error(path, number, "expected ID | AREA | BEHAVIOR"));
    };
    let Some((area, title)) = rest.split_once(" | ") else {
        return Err(catalog_error(path, number, "expected ID | AREA | BEHAVIOR"));
    };
    let source = Source::of_id(id).filter(|source| *source != Source::Design);
    let (Some(source), Some((_, key))) = (source, id.split_once(':')) else {
        return Err(catalog_error(path, number, "unknown catalog source"));
    };
    if key.is_empty() || area.is_empty() || slug(area) != area || title.is_empty() {
        return Err(catalog_error(path, number, "invalid id, area, or behavior"));
    }
    Ok(Extracted { source, key: key.to_string(), area: area.to_string(), location: location.to_string(), title: title.to_string() })
}
