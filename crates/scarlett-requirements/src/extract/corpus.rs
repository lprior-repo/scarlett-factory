use super::{Collector, SourceSet, read_text, walk_files};
use crate::error::{RequirementError, Result};
use crate::source::Source;
use crate::text::{is_extension, strip_or_same};
use std::path::{Path, PathBuf};

const AGENT_API_DIR: &str = "workflows/_test-utils/src/domains";
const RUN_API_PATHS: [&str; 7] = [
    "lib/components/run-api-petri",
    "lib/components/run-api-dot",
    "lib/components/run-api-graphviz",
    "lib/components/run-api-checkpoint",
    "lib/components/run-api-interview",
    "lib/components/run-api-workflow/src/operations",
    "lib/components/run-api-workflow/src/error.rs",
];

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
    text.lines()
        .skip_while(|line| !line.starts_with("## Rows"))
        .filter_map(parse_row)
        .collect()
}

pub fn extract(docs: &Path, source: Source, file: &str) -> Result<SourceSet> {
    let text = read_text(&docs.join(file))?;
    let rows = parse(&text);
    if rows.is_empty() {
        return Err(RequirementError::Extract {
            source_name: source.name(),
            reason: format!("no corpus rows in {file}"),
        });
    }
    let mut collector = Collector::new(source);
    for row in rows {
        collector.push(
            &row.location,
            &row.area,
            &format!("docs/{file}:{}", row.location),
            &row.title,
        );
    }
    Ok(collector.finish())
}

pub fn agent_api_lines(text: &str) -> Vec<usize> {
    let is_site =
        |line: &str| line.trim_start().starts_with("it(") || line.trim_start().starts_with("it.");
    text.lines()
        .enumerate()
        .filter(|(_, line)| is_site(line))
        .map(|(index, _)| index + 1)
        .collect()
}

pub fn run_api_lines(text: &str) -> Vec<usize> {
    let mut armed = false;
    let mut found = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if line.contains("#[test") || line.contains("#[tokio::test") {
            armed = true;
        }
        let code = strip_or_same(strip_or_same(line.trim_start(), "pub "), "async ");
        if armed && code.starts_with("fn ") {
            found.push(index + 1);
            armed = false;
        }
    }
    found
}

fn sites(
    source: Source,
    base: &Path,
    files: &[PathBuf],
    extension: &str,
    lines: fn(&str) -> Vec<usize>,
) -> Result<SourceSet> {
    let mut collector = Collector::new(source);
    for file in files.iter().filter(|file| is_extension(file, extension)) {
        let name = file
            .strip_prefix(base)
            .map_or(file.as_path(), |path| path)
            .display()
            .to_string();
        for line in lines(&read_text(file)?) {
            let key = format!("{name}:{line}");
            collector.push(&key, "upstream", &key, "");
        }
    }
    Ok(collector.finish())
}

pub fn agent_api_sites(root: &Path) -> Result<SourceSet> {
    let base = root.join(AGENT_API_DIR);
    let mut files = Vec::new();
    walk_files(&base, &mut files)?;
    sites(Source::AgentApiCorpus, &base, &files, "ts", agent_api_lines)
}

pub fn run_api_sites(root: &Path) -> Result<SourceSet> {
    let mut files = Vec::new();
    for relative in RUN_API_PATHS {
        let path = root.join(relative);
        if path.is_dir() {
            walk_files(&path, &mut files)?;
        } else {
            files.push(path);
        }
    }
    sites(Source::RunApiCorpus, root, &files, "rs", run_api_lines)
}

#[cfg(test)]
mod tests {
    use super::{run_api_lines, agent_api_lines, parse};

    #[test]
    fn upstream_sites_are_found_by_line() {
        assert_eq!(
            agent_api_lines(
                "describe('x', () => {\n  it('a', f);\n  it.skipIf(s)('b', f);\n  item(1);\n});\n"
            ),
            vec![2, 3]
        );
        assert_eq!(
            run_api_lines(
                "#[test]\nfn a() {}\nfn helper() {}\n#[tokio::test(flavor = \"x\")]\n#[allow(y)]\nasync fn b() {}\n"
            ),
            vec![2, 6]
        );
    }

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
