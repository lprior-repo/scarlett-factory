use crate::error::{RequirementError, Result, io_error};
use crate::exclusions::Exclusions;
use crate::extract::{Extracted, SourceSet};
use crate::row::{Row, Status};
use crate::source::SOURCES;
use crate::text::{file_stem, is_extension, list_dir};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

pub const LEDGER_DIR: &str = "requirements";

fn load_file(path: &Path, source_dir: &str, rows: &mut Vec<Row>) -> Result<()> {
    let text = std::fs::read_to_string(path).map_err(|error| io_error(path, error))?;
    let stem = file_stem(path);
    for (index, line) in text
        .lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
    {
        let fail = |reason: String| RequirementError::Row {
            path: path.to_path_buf(),
            line: index + 1,
            reason,
        };
        let row = Row::parse(line).map_err(&fail)?;
        if row.source.name() != source_dir || row.area != stem {
            return Err(fail(format!(
                "row belongs in {}/{}.txt",
                row.source.name(),
                row.area
            )));
        }
        rows.push(row);
    }
    Ok(())
}

pub fn load(docs: &Path) -> Result<Vec<Row>> {
    let mut rows = Vec::new();
    for source in SOURCES {
        let dir = docs.join(LEDGER_DIR).join(source.name());
        if !dir.is_dir() {
            continue;
        }
        for path in list_dir(&dir)?.iter().filter(|p| is_extension(p, "txt")) {
            load_file(path, source.name(), &mut rows)?;
        }
    }
    Ok(rows)
}

pub fn merge(sets: &[SourceSet], old: Vec<Row>) -> Vec<Row> {
    let mut previous: HashMap<String, Row> = HashMap::new();
    for row in old {
        previous.entry(row.id.to_string()).or_insert(row);
    }
    let mut rows = Vec::new();
    for extracted in sets.iter().flat_map(|set| set.rows.iter()) {
        rows.push(merge_one(extracted, &mut previous));
    }
    rows
}

fn merge_one(extracted: &Extracted, previous: &mut HashMap<String, Row>) -> Row {
    let mut row = Row::pending(extracted);
    if let Some(old) = previous.remove(&row.id) {
        row.status = old.status;
        row.tests = old.tests;
        row.notes = old.notes;
    }
    row
}

pub fn apply_exclusions(rows: &mut [Row], exclusions: &Exclusions) {
    for row in rows.iter_mut().filter(|row| row.status == Status::Pending) {
        if let Some(ruling) = exclusions.user_ruling(&row.id) {
            row.status = Status::ApprovedExclusion;
            row.notes = ruling.to_string();
        }
    }
}

pub fn write(docs: &Path, rows: &[Row]) -> Result<()> {
    let mut files: BTreeMap<PathBuf, Vec<&Row>> = BTreeMap::new();
    for row in rows {
        let path = docs
            .join(LEDGER_DIR)
            .join(row.source.name())
            .join(format!("{}.txt", row.area));
        files.entry(path).or_default().push(row);
    }
    remove_stale(docs, &files)?;
    for (path, mut group) in files {
        group.sort_by(|a, b| a.id.cmp(&b.id));
        let text: String = group.iter().map(|row| row.render() + "\n").collect();
        write_file(&path, &text)?;
    }
    Ok(())
}

fn remove_stale(docs: &Path, keep: &BTreeMap<PathBuf, Vec<&Row>>) -> Result<()> {
    for source in SOURCES {
        let dir = docs.join(LEDGER_DIR).join(source.name());
        if !dir.is_dir() {
            continue;
        }
        for path in list_dir(&dir)?
            .into_iter()
            .filter(|p| is_extension(p, "txt"))
        {
            if !keep.contains_key(&path) {
                std::fs::remove_file(&path).map_err(|error| io_error(&path, error))?;
            }
        }
    }
    Ok(())
}

pub fn write_file(path: &Path, text: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
    }
    std::fs::write(path, text).map_err(|error| io_error(path, error))
}

#[cfg(test)]
mod tests {
    use super::{load, merge, write};
    use crate::extract::{Extracted, SourceSet};
    use crate::row::{Row, Status};
    use crate::source::Source;

    fn extracted(key: &str) -> Extracted {
        Extracted {
            source: Source::RunApiApi,
            key: key.into(),
            area: "runs".into(),
            location: "f:1".into(),
            title: "t".into(),
        }
    }

    fn set(keys: &[&str]) -> Vec<SourceSet> {
        vec![SourceSet {
            source: Source::RunApiApi,
            rows: keys.iter().map(|k| extracted(k)).collect(),
        }]
    }

    #[test]
    fn regenerating_keeps_status_and_drops_removed_rows() {
        let mut kept = Row::pending(&extracted("GET /a"));
        kept.status = Status::ApprovedExclusion;
        kept.notes = "reason".into();
        let mut gone = Row::pending(&extracted("GET /gone"));
        gone.status = Status::Covered;
        let merged = merge(&set(&["GET /a", "GET /new"]), vec![kept.clone(), gone]);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0], kept);
        assert_eq!(merged[1].status, Status::Pending);
    }

    #[test]
    fn written_rows_load_back_identically_and_stale_files_go() {
        let dir = std::env::temp_dir().join(format!("requirements-ledger-{}", std::process::id()));
        let mut row = Row::pending(&extracted("GET /a"));
        row.tests = vec!["c::t1".into(), "c::t2".into()];
        row.notes = "n".into();
        assert!(write(&dir, std::slice::from_ref(&row)).is_ok());
        let mut other = Row::pending(&extracted("GET /b"));
        other.area = "other".into();
        assert!(write(&dir, &[other.clone()]).is_ok());
        let loaded = load(&dir).ok();
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(loaded, Some(vec![other]));
    }
}
