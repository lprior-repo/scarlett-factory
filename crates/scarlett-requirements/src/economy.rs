use std::path::Path;

use crate::error::{RequirementError, Result, io_error};
use crate::row::{Row, Status};
use crate::check::Violation;

fn production_lines(repo: &Path) -> Result<u64> {
    let mut pending = vec![repo.join("crates")];
    let mut count = 0_u64;
    let mut visited = 0_usize;
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).map_err(|error| io_error(&dir, error))? {
            let entry = entry.map_err(|error| io_error(&dir, error))?;
            let path = entry.path();
            visited += 1;
            if visited > 100_000 {
                return Err(RequirementError::Command("production source inventory exceeds limit".into()));
            }
            let kind = entry.file_type().map_err(|error| io_error(&path, error))?;
            if kind.is_dir() {
                if entry.file_name() != "tests" && entry.file_name() != "target" {
                    pending.push(path);
                }
            } else if kind.is_file() && path.extension().is_some_and(|ext| ext == "rs") {
                let Some(parent) = path.parent() else { continue };
                if !parent.components().any(|part| part.as_os_str() == "src") { continue; }
                let text = std::fs::read_to_string(&path).map_err(|error| io_error(&path, error))?;
                count += text.lines().take_while(|line| line.trim() != "#[cfg(test)]").filter(|line| !line.trim().is_empty()).count() as u64;
            }
        }
    }
    Ok(count)
}

pub fn render(repo: &Path, rows: &[Row], violations: &[Violation], green: bool) -> Result<String> {
    let lines = production_lines(repo)?;
    let proven = rows.iter().filter(|row| row.status == Status::Covered && !violations.iter().any(|v| v.id == row.id)).count();
    let density = if lines == 0 { 0.0 } else { proven as f64 * 1000.0 / lines as f64 };
    let deleted = if green { crate::git::deleted_lines(repo, "refs/remotes/origin/main")?.to_string() } else { String::from("unavailable (checks not green)") };
    Ok(format!("proven clauses per 1000 non-test lines = {density:.2} ({proven}/{lines})\ngreen deleted lines = {deleted}\n"))
}
