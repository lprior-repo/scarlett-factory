use super::{Collector, SourceSet, read_text};
use crate::check::{Violation, violation};
use crate::error::{RequirementError, Result};
use crate::source::Source;
use crate::text::before;
use std::collections::HashSet;
use std::path::Path;

pub const DESIGN_FILE: &str = "superpowers/specs/2026-12-24-scarlett-factory-design.md";
pub const REQUIREMENTS_FILE: &str = "requirements/source/design-requirements.txt";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Requirement {
    pub id: String,
    pub line: usize,
    pub text: String,
}

fn section_of(id: &str) -> &str {
    before(id, ".")
}

fn is_id(cell: &str) -> bool {
    cell.starts_with(|c: char| c.is_ascii_digit())
        && cell.contains('.')
        && cell
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
}

fn leading_number(cell: &str) -> Option<usize> {
    let digits: String = cell
        .trim_start_matches(|c: char| !c.is_ascii_digit())
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

pub fn parse_tables(path: &Path, text: &str) -> Result<Vec<Requirement>> {
    let mut found = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let Some(inner) = line.trim().strip_prefix('|') else {
            continue;
        };
        let escaped = inner.replace("\\|", "\u{1}");
        let cells: Vec<String> = escaped
            .split('|')
            .map(|cell| cell.trim().replace('\u{1}', "|"))
            .collect();
        let [id, requirement, at, ..] = cells.as_slice() else {
            continue;
        };
        if !is_id(id) {
            continue;
        }
        let line = leading_number(at)
            .filter(|_| !requirement.is_empty())
            .ok_or_else(|| RequirementError::Input {
                path: path.to_path_buf(),
                line: index + 1,
                reason: format!("requirement {id} needs a text and a design line"),
            })?;
        found.push(Requirement {
            id: id.to_string(),
            line,
            text: super::clean(requirement),
        });
    }
    Ok(found)
}

pub fn render(requirements: &[Requirement]) -> String {
    requirements
        .iter()
        .map(|item| format!("{} | {} | {}\n", item.id, item.line, item.text))
        .collect()
}

pub fn parse_snapshot(path: &Path, text: &str) -> Result<Vec<Requirement>> {
    let mut found = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let mut parts = line.splitn(3, " | ");
        let (Some(id), Some(Ok(at)), Some(text)) =
            (parts.next(), parts.next().map(str::parse), parts.next())
        else {
            return Err(RequirementError::Input {
                path: path.to_path_buf(),
                line: index + 1,
                reason: "expected 'ID | LINE | TEXT'".to_string(),
            });
        };
        found.push(Requirement {
            id: id.to_string(),
            line: at,
            text: text.to_string(),
        });
    }
    Ok(found)
}

fn snapshot(docs: &Path) -> Result<Vec<Requirement>> {
    let path = docs.join(REQUIREMENTS_FILE);
    parse_snapshot(&path, &read_text(&path)?)
}

pub fn extract(docs: &Path) -> Result<SourceSet> {
    let mut collector = Collector::new(Source::Design);
    for item in snapshot(docs)? {
        let area = format!("section {:0>2}", section_of(&item.id));
        collector.push(
            &item.id,
            &area,
            &format!("docs/{DESIGN_FILE}:{}", item.line),
            &item.text,
        );
    }
    Ok(collector.finish())
}

fn sections(design: &str) -> Vec<(&str, usize)> {
    let mut fenced = false;
    let mut found = Vec::new();
    for (index, line) in design.lines().enumerate() {
        fenced ^= line.starts_with("```");
        if let Some(rest) = line.strip_prefix("## ").filter(|_| !fenced)
            && let Some((number, _)) = rest.split_once(". ")
            && number.chars().all(|c| c.is_ascii_digit())
        {
            found.push((number, index + 1));
        }
    }
    found
}

pub fn problems_in(design: &str, requirements: &[Requirement]) -> Vec<Violation> {
    let sections = sections(design);
    let covered: HashSet<&str> = requirements
        .iter()
        .map(|item| section_of(&item.id))
        .collect();
    let mut found: Vec<Violation> = sections
        .iter()
        .filter(|(number, _)| !covered.contains(number))
        .map(|(number, line)| {
            violation(
                "missing-design-section",
                number,
                format!("section at line {line} has no requirement row"),
            )
        })
        .collect();
    let total = design.lines().count();
    for item in requirements {
        let at = sections
            .iter()
            .take_while(|(_, start)| *start <= item.line)
            .last()
            .map(|(number, _)| *number);
        if item.line > total || at != Some(section_of(&item.id)) {
            found.push(violation(
                "design-line",
                &format!("design:{}", item.id),
                format!(
                    "line {} is not in section {}",
                    item.line,
                    section_of(&item.id)
                ),
            ));
        }
    }
    found
}

pub fn problems(docs: &Path) -> Result<Vec<Violation>> {
    Ok(problems_in(
        &read_text(&docs.join(DESIGN_FILE))?,
        &snapshot(docs)?,
    ))
}

#[cfg(test)]
mod tests {
    use super::{Requirement, parse_snapshot, parse_tables, problems_in, render};
    use std::path::Path;

    const DESIGN: &str = "# T\n## 1. One\na\n```\n## 7. fenced\n```\n## 2. Two\nb\n";

    fn item(id: &str, line: usize) -> Requirement {
        Requirement {
            id: id.into(),
            line,
            text: "t".into(),
        }
    }

    #[test]
    fn imports_table_rows_and_round_trips() {
        let table = "| id | requirement | line | status |\n|---|---|---|---|\n| 9.1 | a \\| b | 278 | missing |\n| x | y | z |\n";
        let rows = parse_tables(Path::new("t"), table).unwrap_or_default();
        assert_eq!(
            rows,
            vec![Requirement {
                id: "9.1".into(),
                line: 278,
                text: "a | b".replace(" | ", " / ")
            }]
        );
        assert_eq!(
            parse_snapshot(Path::new("s"), &render(&rows)).ok(),
            Some(rows)
        );
        assert!(parse_tables(Path::new("t"), "| 9.1 | a | none | x |\n").is_err());
    }

    #[test]
    fn every_section_needs_a_row_and_rows_must_cite_their_section() {
        let kinds = |items: &[Requirement]| {
            problems_in(DESIGN, items)
                .into_iter()
                .map(|found| format!("{} {}", found.kind, found.id))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            kinds(&[item("1.1", 3), item("2.1", 8)]),
            Vec::<String>::new()
        );
        assert_eq!(kinds(&[item("1.1", 3)]), vec!["missing-design-section 2"]);
        assert_eq!(
            kinds(&[item("1.1", 8), item("2.1", 8)]),
            vec!["design-line design:1.1"]
        );
        assert_eq!(
            kinds(&[item("1.1", 3), item("2.1", 99)]),
            vec!["design-line design:2.1"]
        );
    }
}
