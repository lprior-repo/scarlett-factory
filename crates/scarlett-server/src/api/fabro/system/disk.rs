use std::path::Path;

use super::runs::rfc3339;
use super::{
    DiskUsageResponse, DiskUsageRunRow, DiskUsageSummaryRow, HostRunUsage, RunRecord, SystemError,
    saturating_i64,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StorageFiles {
    pub total_bytes: u64,
    pub log_count: u64,
    pub log_bytes: u64,
}

pub async fn measure(root: String) -> Result<StorageFiles, SystemError> {
    tokio::task::spawn_blocking(move || measure_root(Path::new(&root)))
        .await
        .map_err(|error| SystemError::Resources(error.to_string()))
}

fn measure_root(root: &Path) -> StorageFiles {
    let (log_count, log_bytes) = log_files(&root.join("logs"));
    StorageFiles {
        total_bytes: tree_size(root),
        log_count,
        log_bytes,
    }
}

fn tree_size(root: &Path) -> u64 {
    let mut pending = vec![root.to_path_buf()];
    let mut total = 0_u64;
    while let Some(directory) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            if metadata.is_dir() {
                pending.push(entry.path());
            } else if metadata.is_file() {
                total = total.saturating_add(metadata.len());
            }
        }
    }
    total
}

fn log_files(directory: &Path) -> (u64, u64) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return (0, 0);
    };
    entries
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "log"))
        .filter_map(|entry| entry.metadata().ok())
        .filter(std::fs::Metadata::is_file)
        .fold((0, 0), |(count, bytes), metadata| {
            (count + 1, bytes.saturating_add(metadata.len()))
        })
}

pub fn managed_bytes(host: HostRunUsage, files: StorageFiles) -> u64 {
    files.total_bytes.saturating_add(host.database_bytes)
}

pub fn reclaimable_bytes(host: HostRunUsage, files: StorageFiles) -> u64 {
    files.log_bytes.saturating_add(host.finished_run_bytes)
}

pub fn summarize(
    mut records: Vec<RunRecord>,
    host: HostRunUsage,
    files: StorageFiles,
    verbose: bool,
) -> Result<DiskUsageResponse, SystemError> {
    records.sort_by(|left, right| {
        right
            .started_at
            .cmp(&left.started_at)
            .then_with(|| right.id.cmp(&left.id))
    });
    let active = records
        .iter()
        .filter(|record| record.status.is_active())
        .count();
    let run_bytes = sum(records.iter())?;
    let finished_bytes = sum(records.iter().filter(|record| !record.status.is_active()))?;
    let total = managed_bytes(host, files).max(run_bytes.saturating_add(files.log_bytes));
    let other = total - run_bytes - files.log_bytes;
    Ok(DiskUsageResponse {
        summary: vec![
            DiskUsageSummaryRow {
                kind: "runs",
                count: Some(saturating_i64(records.len())),
                active: Some(saturating_i64(active)),
                size_bytes: saturating_i64(run_bytes),
                reclaimable_bytes: Some(saturating_i64(finished_bytes)),
            },
            DiskUsageSummaryRow {
                kind: "logs",
                count: Some(saturating_i64(files.log_count)),
                active: None,
                size_bytes: saturating_i64(files.log_bytes),
                reclaimable_bytes: Some(saturating_i64(files.log_bytes)),
            },
            DiskUsageSummaryRow {
                kind: "other",
                count: None,
                active: None,
                size_bytes: saturating_i64(other),
                reclaimable_bytes: Some(0),
            },
        ],
        total_size_bytes: saturating_i64(total),
        total_reclaimable_bytes: saturating_i64(finished_bytes.saturating_add(files.log_bytes)),
        runs: verbose.then(|| records.into_iter().map(row).collect()),
    })
}

fn sum<'a>(mut records: impl Iterator<Item = &'a RunRecord>) -> Result<u64, SystemError> {
    records
        .try_fold(0_u64, |total, record| total.checked_add(record.size_bytes))
        .ok_or_else(|| SystemError::Store("run size overflow".to_owned()))
}

fn row(record: RunRecord) -> DiskUsageRunRow {
    DiskUsageRunRow {
        status: record.status.as_str().to_owned(),
        start_time: record.started_at.map(rfc3339).unwrap_or_default(),
        size_bytes: saturating_i64(record.size_bytes),
        reclaimable: !record.status.is_active(),
        run_id: record.id,
        workflow_name: record.workflow_name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measures_the_whole_tree_and_only_top_level_log_files() {
        let root = tempfile::tempdir().unwrap();
        let logs = root.path().join("logs");
        std::fs::create_dir_all(logs.join("nested")).unwrap();
        std::fs::create_dir_all(root.path().join("artifacts/a")).unwrap();
        std::fs::write(logs.join("server.log"), [0; 7]).unwrap();
        std::fs::write(logs.join("server.txt"), [0; 11]).unwrap();
        std::fs::write(logs.join("nested/old.log"), [0; 13]).unwrap();
        std::fs::write(root.path().join("artifacts/a/blob"), [0; 17]).unwrap();
        std::os::unix::fs::symlink(root.path(), root.path().join("loop")).unwrap();
        assert_eq!(
            measure_root(root.path()),
            StorageFiles {
                total_bytes: 48,
                log_count: 1,
                log_bytes: 7,
            }
        );
    }
}
