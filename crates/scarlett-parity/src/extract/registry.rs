use super::{Collector, SourceSet, read_text};
use crate::error::Result;
use crate::source::Source;
use crate::text::{between, strip_or_same};
use std::collections::HashMap;
use std::path::Path;

pub const REGISTRY_FILE: &str = "crates/scarlett-server/src/api/parity/operations.rs";

fn quoted<'a>(block: &'a str, field: &str) -> Option<&'a str> {
    between(block, &format!("{field}: \""), "\"")
}

pub fn parse(text: &str, location: &str) -> Vec<SourceSet> {
    let mut fabro = Collector::new(Source::FabroApi);
    let mut mastra = Collector::new(Source::MastraRoutes);
    for block in text.split("Operation {").skip(1) {
        let (Some(operation), Some(method), Some(path), Some(slice)) = (
            quoted(block, "operation"),
            quoted(block, "method"),
            quoted(block, "path"),
            quoted(block, "slice"),
        ) else {
            continue;
        };
        let title = format!("{slice} {operation}");
        if block.contains("family: Family::Fabro") {
            fabro.push(&format!("{method} {path}"), slice, location, &title);
        } else {
            mastra.push(
                &format!("{method} {}", strip_or_same(path, "/api")),
                slice,
                location,
                &title,
            );
        }
    }
    vec![fabro.finish(), mastra.finish()]
}

pub fn extract(registry: &Path) -> Result<Vec<SourceSet>> {
    Ok(parse(&read_text(registry)?, REGISTRY_FILE))
}

pub fn name_rows(sets: &mut [SourceSet], registry: &[SourceSet]) {
    let titles: HashMap<(Source, &str), &str> = registry
        .iter()
        .flat_map(|set| {
            set.rows
                .iter()
                .map(|row| ((row.source, row.key.as_str()), row.title.as_str()))
        })
        .collect();
    for row in sets.iter_mut().flat_map(|set| set.rows.iter_mut()) {
        if let Some(title) = titles.get(&(row.source, row.key.as_str())) {
            row.title = (*title).to_string();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn reads_both_families_and_drops_the_mastra_mount_prefix() {
        let text = "const A: &[Operation] = &[\n    Operation {\n        family: Family::Fabro,\n        operation: \"getRun\",\n        method: \"GET\",\n        path: \"/api/v1/runs\",\n        slice: \"FB04\",\n    },\n    Operation {\n        family: Family::Mastra,\n        operation: \"LIST\",\n        method: \"GET\",\n        path: \"/api/agents\",\n        slice: \"MA01\",\n    },\n];\n";
        let rows: Vec<String> = parse(text, "r")
            .iter()
            .flat_map(|set| set.rows.iter())
            .map(|row| format!("{}:{} {}", row.source.name(), row.key, row.title))
            .collect();
        assert_eq!(
            rows,
            vec![
                "fabro-api:GET /api/v1/runs FB04 getRun",
                "mastra-routes:GET /agents MA01 LIST"
            ]
        );
    }
}
