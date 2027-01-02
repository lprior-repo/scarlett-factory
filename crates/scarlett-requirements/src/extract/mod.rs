mod corpus;
pub mod design;
#[path = "run_api_api.rs"]
mod run_api_api;
#[path = "agent_api_routes.rs"]
mod agent_api_routes;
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
    pub run_api: &'a Path,
    pub agent_api: &'a Path,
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
        run_api_api::extract(roots.run_api)?,
    ];
    rows.extend(screens::extract_run_api(roots.run_api)?);
    rows.push(agent_api_routes::extract(roots.agent_api)?);
    rows.push(screens::extract_playground(roots.agent_api)?);
    rows.push(reference::extract(roots.agent_api)?);
    rows.push(corpus::extract(
        roots.docs,
        Source::AgentApiCorpus,
        "workflow-corpus-agent-api.md",
    )?);
    rows.push(corpus::extract(
        roots.docs,
        Source::RunApiCorpus,
        "workflow-corpus-run-api.md",
    )?);
    let mut witnesses = registry::extract(roots.registry)?;
    registry::name_rows(&mut rows, &witnesses);
    witnesses.push(corpus::agent_api_sites(roots.agent_api)?);
    witnesses.push(corpus::run_api_sites(roots.run_api)?);
    Ok(Extraction { rows, witnesses })
}
