use super::{Collector, REFERENCE_SNAPSHOT, SourceSet, read_text};
use crate::error::Result;
use crate::source::Source;
use crate::text::{before, or_empty};
use std::path::Path;

pub struct Entry {
    pub title: String,
    pub url: String,
    pub line: usize,
}

pub fn parse(text: &str) -> Vec<Entry> {
    let mut entries = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let Some(rest) = line.strip_prefix("- [") else { continue };
        let Some((title, tail)) = rest.split_once("](") else { continue };
        let Some(url) = tail.strip_suffix(')') else { continue };
        entries.push(Entry {
            title: title.to_string(),
            url: url.to_string(),
            line: index + 1,
        });
    }
    entries
}

pub fn area_of(url: &str) -> String {
    let after = or_empty(url.split_once("/reference/").map(|(_, rest)| rest));
    before(after, "/").to_string()
}

pub fn extract(docs: &Path) -> Result<SourceSet> {
    let text = read_text(&docs.join(REFERENCE_SNAPSHOT))?;
    let mut collector = Collector::new(Source::MastraReference);
    for entry in parse(&text) {
        let location = format!("{REFERENCE_SNAPSHOT}:{}", entry.line);
        collector.push(&entry.url, &area_of(&entry.url), &location, &entry.title);
    }
    Ok(collector.finish())
}

#[cfg(test)]
mod tests {
    use super::{area_of, parse};

    #[test]
    fn reads_link_entries_and_area() {
        let entries = parse("# Reference\n- [AcpAgent](https://mastra.ai/reference/acp/acp-agent)\ntext\n");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].title, "AcpAgent");
        assert_eq!(area_of(&entries[0].url), "acp");
    }
}
