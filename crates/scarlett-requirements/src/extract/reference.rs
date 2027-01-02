use super::{Collector, SourceSet, read_text, walk_files};
use crate::error::{RequirementError, Result};
use crate::source::Source;
use crate::text::{before, line_number, or_empty};
use std::collections::BTreeSet;
use std::path::Path;

const REFERENCE_DIR: &str = "docs/src/content/en/reference";
const SIDEBAR: &str = "sidebars.js";
const SITE: &str = "https://docs.example.com/reference";

pub struct Entry {
    pub title: String,
    pub id: String,
    pub line: usize,
}

fn string_after<'a>(text: &'a str, label: &str) -> Option<&'a str> {
    let rest = text.split_once(label)?.1.trim_start();
    let quote = rest.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
    rest.strip_prefix(quote)?
        .split_once(quote)
        .map(|(value, _)| value)
}

pub fn parse(text: &str) -> Vec<Entry> {
    let marker = "type: 'doc'";
    let mut entries = Vec::new();
    for (at, _) in text.match_indices(marker) {
        let Some(block) = text.get(at..) else {
            continue;
        };
        if let (Some(id), Some(title)) = (string_after(block, "id:"), string_after(block, "label:"))
        {
            entries.push(Entry {
                title: title.to_string(),
                id: id.to_string(),
                line: line_number(text, at),
            });
        }
    }
    entries
}

pub fn url_of(id: &str) -> String {
    let path = id.strip_suffix("/index").map_or(id, |parent| parent);
    if path == "index" {
        SITE.to_string()
    } else {
        format!("{SITE}/{path}")
    }
}

pub fn area_of(url: &str) -> String {
    let after = or_empty(url.split_once("/reference/").map(|(_, rest)| rest));
    before(after, "/").to_string()
}

fn pages(dir: &Path) -> Result<BTreeSet<String>> {
    let mut files = Vec::new();
    walk_files(dir, &mut files)?;
    let relative = files
        .iter()
        .filter_map(|file| file.strip_prefix(dir).ok())
        .map(|file| file.display().to_string());
    Ok(relative
        .filter_map(|file| file.strip_suffix(".mdx").map(str::to_string))
        .filter(|id| !id.split('/').any(|part| part.starts_with('_')))
        .collect())
}

pub fn extract(root: &Path) -> Result<SourceSet> {
    let dir = root.join(REFERENCE_DIR);
    let entries = parse(&read_text(&dir.join(SIDEBAR))?);
    let listed: BTreeSet<String> = entries.iter().map(|entry| entry.id.to_string()).collect();
    let pages = pages(&dir)?;
    if listed != pages {
        let odd: Vec<&String> = listed.symmetric_difference(&pages).collect();
        return Err(RequirementError::Extract {
            source_name: Source::AgentApiReference.name(),
            reason: format!("sidebar and pages differ: {odd:?}"),
        });
    }
    let mut collector = Collector::new(Source::AgentApiReference);
    for entry in entries {
        let url = url_of(&entry.id);
        collector.push(
            &url,
            &area_of(&url),
            &format!("{REFERENCE_DIR}/{SIDEBAR}:{}", entry.line),
            &entry.title,
        );
    }
    Ok(collector.finish())
}

#[cfg(test)]
mod tests {
    use super::{area_of, parse, url_of};

    #[test]
    fn reads_sidebar_entries_and_area() {
        let text = "{\n  label: 'ACP',\n  items: [\n    { type: 'doc', id: 'acp/acp-agent', label: 'AcpAgent' },\n    {\n      type: 'doc',\n      id: 'deployer/index',\n      label: \"Deployer's\",\n    },\n  ],\n}\n";
        let shown: Vec<String> = parse(text)
            .iter()
            .map(|entry| format!("{} {} {}", url_of(&entry.id), entry.title, entry.line))
            .collect();
        assert_eq!(
            shown,
            vec![
                "https://docs.example.com/reference/acp/acp-agent AcpAgent 4",
                "https://docs.example.com/reference/deployer Deployer's 6"
            ]
        );
        assert_eq!(area_of("https://docs.example.com/reference/acp/acp-agent"), "acp");
        assert_eq!(url_of("index"), "https://docs.example.com/reference");
    }
}
