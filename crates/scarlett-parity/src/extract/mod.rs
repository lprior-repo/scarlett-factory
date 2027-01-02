mod corpus;
pub mod design;
mod fabro_api;
mod mastra_routes;
mod reference;
pub mod registry;
mod screens;

use crate::error::{Result, io_error};
use crate::source::Source;
use crate::text::list_dir;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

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

pub struct SourceRoots<'a> {
    pub fabro: &'a Path,
    pub mastra: &'a Path,
    pub docs: &'a Path,
    pub registry: &'a Path,
}

#[derive(Debug, Default)]
pub struct Extraction {
    pub rows: Vec<SourceSet>,
    pub witnesses: Vec<SourceSet>,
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

pub fn walk_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for path in list_dir(dir)? {
        if path.is_dir() {
            walk_files(&path, out)?;
        } else {
            out.push(path);
        }
    }
    Ok(())
}

pub fn extract(roots: &SourceRoots<'_>) -> Result<Extraction> {
    let mut rows = vec![
        design::extract(roots.docs)?,
        fabro_api::extract(roots.fabro)?,
    ];
    rows.extend(screens::extract_fabro(roots.fabro)?);
    rows.push(mastra_routes::extract(roots.mastra)?);
    rows.push(screens::extract_playground(roots.mastra)?);
    rows.push(reference::extract(roots.mastra)?);
    rows.push(corpus::extract(
        roots.docs,
        Source::MastraCorpus,
        "workflow-corpus-mastra.md",
    )?);
    rows.push(corpus::extract(
        roots.docs,
        Source::FabroCorpus,
        "workflow-corpus-fabro.md",
    )?);
    let mut witnesses = registry::extract(roots.registry)?;
    registry::name_rows(&mut rows, &witnesses);
    witnesses.push(corpus::mastra_sites(roots.mastra)?);
    witnesses.push(corpus::fabro_sites(roots.fabro)?);
    Ok(Extraction { rows, witnesses })
}
