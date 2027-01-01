use super::{Collector, SourceSet, read_text};
use crate::error::{ParityError, Result};
use crate::source::Source;
use std::path::Path;

pub struct CorpusRow {
    pub location: String,
    pub title: String,
    pub area: String,
}

pub fn parse_row(line: &str) -> Option<CorpusRow> {
    let inner = line.strip_prefix("| `")?.strip_suffix(" |")?;
    let cells: Vec<&str> = inner.split(" | ").collect();
    let (first, rest) = cells.split_first()?;
    if rest.len() < 4 {
        return None;
    }
    let location = first.strip_suffix('`')?;
    if !location.contains(':') {
        return None;
    }
    let (title_cells, tail) = rest.split_at_checked(rest.len() - 3)?;
    let area = tail.first()?;
    Some(CorpusRow {
        location: location.to_string(),
        title: title_cells.join(" | ").trim_matches('`').to_string(),
        area: area.to_string(),
    })
}

pub fn parse(text: &str) -> Vec<CorpusRow> {
    text.lines().skip_while(|line| !line.starts_with("## Rows")).filter_map(parse_row).collect()
}

pub fn extract(docs: &Path, source: Source, file: &str) -> Result<SourceSet> {
    let text = read_text(&docs.join(file))?;
    let rows = parse(&text);
    if rows.is_empty() {
        return Err(ParityError::Extract {
            source_name: source.name(),
            reason: format!("no corpus rows in {file}"),
        });
    }
    let mut collector = Collector::new(source);
    for row in rows {
        collector.push(&row.location, &row.area, &format!("docs/{file}:{}", row.location), &row.title);
    }
    Ok(collector.finish())
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn reads_rows_after_the_rows_heading_only() {
        let text = "| `x.ts` | workflow | 7 | 22 | 0 |\n## Rows\n| File | Area |\n| `abort.ts:336` | should a | b | workflow | pending | pending |\n";
        let rows = parse(text);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].location, "abort.ts:336");
        assert_eq!(rows[0].title, "should a | b");
        assert_eq!(rows[0].area, "workflow");
    }
}
