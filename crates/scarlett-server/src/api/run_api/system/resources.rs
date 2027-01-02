use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use jiff::Timestamp;

use super::{
    RunStore, SystemCpuResources, SystemDiskResources, SystemError, SystemMemoryResources,
    SystemResourcesResponse, disk, saturating_i64,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CpuSample {
    pub logical_cpus: usize,
    pub total_ticks: u64,
    pub idle_ticks: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CgroupMemory {
    pub total_bytes: u64,
    pub available_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemorySample {
    pub host_total_bytes: u64,
    pub host_used_bytes: u64,
    pub host_available_bytes: u64,
    pub cgroup: Option<CgroupMemory>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskSample {
    pub mount_point: PathBuf,
    pub filesystem: String,
    pub total_bytes: u64,
    pub available_bytes: u64,
}

pub trait HostResources: Send + Sync {
    fn cpu(&self) -> Result<CpuSample, SystemError>;
    fn memory(&self) -> Result<MemorySample, SystemError>;
    fn disks(&self) -> Result<Vec<DiskSample>, SystemError>;
}

#[derive(Default)]
pub struct LinuxResources;

impl HostResources for LinuxResources {
    fn cpu(&self) -> Result<CpuSample, SystemError> {
        let raw = std::fs::read_to_string("/proc/stat")
            .map_err(|error| SystemError::Resources(error.to_string()))?;
        parse_proc_stat(&raw)
    }

    fn memory(&self) -> Result<MemorySample, SystemError> {
        let raw = std::fs::read_to_string("/proc/meminfo")
            .map_err(|error| SystemError::Resources(error.to_string()))?;
        let mut sample = parse_meminfo(&raw)?;
        let total = cgroup_value("/sys/fs/cgroup/memory.max");
        let current = cgroup_value("/sys/fs/cgroup/memory.current");
        sample.cgroup = match (total, current) {
            (Some(total), Some(current)) => Some(CgroupMemory {
                total_bytes: total,
                available_bytes: total.saturating_sub(current),
            }),
            _ => None,
        };
        Ok(sample)
    }

    fn disks(&self) -> Result<Vec<DiskSample>, SystemError> {
        let raw = std::fs::read_to_string("/proc/mounts")
            .map_err(|error| SystemError::Resources(error.to_string()))?;
        let disks = raw
            .lines()
            .filter_map(|line| {
                let mut fields = line.split_whitespace();
                fields.next()?;
                let mount_point = fields.next()?;
                let filesystem = fields.next()?;
                let stat = rustix::fs::statvfs(mount_point).ok()?;
                let fragment = stat.f_frsize.max(1);
                Some(DiskSample {
                    mount_point: PathBuf::from(mount_point),
                    filesystem: filesystem.to_owned(),
                    total_bytes: stat.f_blocks.saturating_mul(fragment),
                    available_bytes: stat.f_bavail.saturating_mul(fragment),
                })
            })
            .collect::<Vec<_>>();
        Ok(disks)
    }
}

pub struct ResourceSampler {
    host: Arc<dyn HostResources>,
    previous_cpu: Mutex<Option<(CpuSample, Instant)>>,
    storage_usage: tokio::sync::Mutex<Option<CachedStorageUsage>>,
    cache_ttl: Duration,
}

struct CachedStorageUsage {
    storage_root: String,
    sampled_at: Instant,
    managed_bytes: i64,
    reclaimable_bytes: i64,
}

impl ResourceSampler {
    pub fn new(host: Arc<dyn HostResources>) -> Self {
        Self::with_cache_ttl(host, Duration::from_secs(60))
    }

    pub fn with_cache_ttl(host: Arc<dyn HostResources>, cache_ttl: Duration) -> Self {
        Self {
            host,
            previous_cpu: Mutex::new(None),
            storage_usage: tokio::sync::Mutex::new(None),
            cache_ttl,
        }
    }

    pub fn linux() -> Self {
        Self::new(Arc::new(LinuxResources))
    }

    pub async fn managed_usage(
        &self,
        store: &dyn RunStore,
        storage_root: &str,
    ) -> Result<(i64, i64), SystemError> {
        let mut cached = self.storage_usage.lock().await;
        if let Some(usage) = cached.as_ref().filter(|usage| {
            usage.storage_root == storage_root && usage.sampled_at.elapsed() < self.cache_ttl
        }) {
            return Ok((usage.managed_bytes, usage.reclaimable_bytes));
        }
        let (host, files) =
            tokio::try_join!(store.host_usage(), disk::measure(storage_root.to_owned()))?;
        let managed = (
            saturating_i64(disk::managed_bytes(host, files)),
            saturating_i64(disk::reclaimable_bytes(host, files)),
        );
        *cached = Some(CachedStorageUsage {
            storage_root: storage_root.to_owned(),
            sampled_at: Instant::now(),
            managed_bytes: managed.0,
            reclaimable_bytes: managed.1,
        });
        Ok(managed)
    }

    pub fn sample(
        &self,
        storage_root: &str,
        managed_bytes: i64,
        reclaimable_bytes: i64,
    ) -> Result<SystemResourcesResponse, SystemError> {
        let cpu = self.cpu_sample();
        let memory = self
            .host
            .memory()
            .map(|sample| memory_response(select_memory(&sample)))
            .unwrap_or_else(unavailable_memory);
        let disks = self.host.disks()?;
        let disk = disk_response(
            Path::new(storage_root),
            &disks,
            managed_bytes,
            reclaimable_bytes,
        );
        Ok(SystemResourcesResponse {
            sampled_at: Timestamp::now(),
            cpu,
            memory,
            disk,
            notes: Vec::new(),
        })
    }

    fn cpu_sample(&self) -> SystemCpuResources {
        let sample = match self.host.cpu() {
            Ok(sample) => sample,
            Err(error) => return unavailable_cpu(error),
        };
        let now = Instant::now();
        let mut previous = self
            .previous_cpu
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let previous_sample = previous.take();
        let sample_window_ms = previous_sample
            .as_ref()
            .map(|(_, instant)| saturating_i64(now.duration_since(*instant).as_millis()));
        let usage_percent = previous_sample
            .as_ref()
            .and_then(|(before, instant)| {
                cpu_usage_percent(before, &sample, now.duration_since(*instant))
            })
            .map(round_one);
        *previous = Some((sample.clone(), now));
        SystemCpuResources {
            supported: true,
            scope: "server_environment",
            unavailable_reason: None,
            logical_cpus: Some(saturating_i64(sample.logical_cpus)),
            usage_percent,
            sample_window_ms,
        }
    }
}

pub fn round_one(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

pub fn percent(used: u64, total: u64) -> Option<f64> {
    (total > 0).then(|| round_one(used as f64 / total as f64 * 100.0))
}

pub fn cpu_usage_percent(before: &CpuSample, after: &CpuSample, elapsed: Duration) -> Option<f64> {
    if elapsed.is_zero()
        || after.total_ticks <= before.total_ticks
        || after.idle_ticks < before.idle_ticks
    {
        return None;
    }
    let total = after.total_ticks - before.total_ticks;
    let idle = after.idle_ticks - before.idle_ticks;
    percent(total.saturating_sub(idle), total)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemorySelection {
    pub cgroup: bool,
    pub total_bytes: u64,
    pub used_bytes: u64,
    pub available_bytes: u64,
    pub host_total_bytes: u64,
}

pub fn select_memory(sample: &MemorySample) -> Option<MemorySelection> {
    if let Some(cgroup) = sample.cgroup.filter(|cgroup| cgroup.total_bytes > 0) {
        let available_bytes = cgroup.available_bytes.min(cgroup.total_bytes);
        return Some(MemorySelection {
            cgroup: true,
            total_bytes: cgroup.total_bytes,
            used_bytes: cgroup.total_bytes.saturating_sub(available_bytes),
            available_bytes,
            host_total_bytes: sample.host_total_bytes,
        });
    }
    if sample.host_total_bytes == 0 {
        return None;
    }
    Some(MemorySelection {
        cgroup: false,
        total_bytes: sample.host_total_bytes,
        used_bytes: sample.host_used_bytes.min(sample.host_total_bytes),
        available_bytes: sample.host_available_bytes.min(sample.host_total_bytes),
        host_total_bytes: sample.host_total_bytes,
    })
}

pub fn select_storage_disk<'a>(
    storage_path: &Path,
    disks: &'a [DiskSample],
) -> Option<&'a DiskSample> {
    disks
        .iter()
        .filter(|disk| storage_path.starts_with(&disk.mount_point))
        .max_by_key(|disk| disk.mount_point.components().count())
}

fn cgroup_value(path: &str) -> Option<u64> {
    let raw = std::fs::read_to_string(path).ok()?;
    let raw = raw.trim();
    (raw != "max").then(|| raw.parse().ok()).flatten()
}

fn parse_proc_stat(raw: &str) -> Result<CpuSample, SystemError> {
    let line = raw
        .lines()
        .find(|line| line.starts_with("cpu "))
        .ok_or_else(|| SystemError::Resources("missing aggregate cpu line".to_owned()))?;
    let values = line
        .split_whitespace()
        .skip(1)
        .map(|value| {
            value
                .parse::<u64>()
                .map_err(|error| SystemError::Resources(error.to_string()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    if values.len() < 4 {
        return Err(SystemError::Resources(
            "short aggregate cpu line".to_owned(),
        ));
    }
    let logical_cpus = raw
        .lines()
        .filter(|line| {
            line.strip_prefix("cpu").is_some_and(|rest| {
                rest.chars()
                    .next()
                    .is_some_and(|character| character.is_ascii_digit())
            })
        })
        .count();
    Ok(CpuSample {
        logical_cpus,
        total_ticks: values.iter().take(8).sum(),
        idle_ticks: values[3].saturating_add(values.get(4).copied().unwrap_or(0)),
    })
}

fn parse_meminfo(raw: &str) -> Result<MemorySample, SystemError> {
    let value = |key: &str| {
        raw.lines()
            .find_map(|line| {
                line.strip_prefix(key)?
                    .split_whitespace()
                    .next()?
                    .parse::<u64>()
                    .ok()
            })
            .map(|kib| kib.saturating_mul(1024))
    };
    let host_total_bytes =
        value("MemTotal:").ok_or_else(|| SystemError::Resources("missing MemTotal".to_owned()))?;
    let host_available_bytes = value("MemAvailable:").unwrap_or(0).min(host_total_bytes);
    Ok(MemorySample {
        host_total_bytes,
        host_used_bytes: host_total_bytes.saturating_sub(host_available_bytes),
        host_available_bytes,
        cgroup: None,
    })
}

fn unavailable_cpu(error: SystemError) -> SystemCpuResources {
    SystemCpuResources {
        supported: false,
        scope: "server_environment",
        unavailable_reason: Some(error.to_string()),
        logical_cpus: None,
        usage_percent: None,
        sample_window_ms: None,
    }
}

fn unavailable_memory(error: SystemError) -> SystemMemoryResources {
    SystemMemoryResources {
        supported: false,
        scope: "host",
        unavailable_reason: Some(error.to_string()),
        total_bytes: None,
        used_bytes: None,
        available_bytes: None,
        used_percent: None,
        host_total_bytes: None,
    }
}

fn memory_response(selection: Option<MemorySelection>) -> SystemMemoryResources {
    let Some(selection) = selection else {
        return SystemMemoryResources {
            supported: false,
            scope: "host",
            unavailable_reason: Some("memory metrics reported zero total bytes".to_owned()),
            total_bytes: None,
            used_bytes: None,
            available_bytes: None,
            used_percent: None,
            host_total_bytes: None,
        };
    };
    SystemMemoryResources {
        supported: true,
        scope: if selection.cgroup { "cgroup" } else { "host" },
        unavailable_reason: None,
        total_bytes: Some(saturating_i64(selection.total_bytes)),
        used_bytes: Some(saturating_i64(selection.used_bytes)),
        available_bytes: Some(saturating_i64(selection.available_bytes)),
        used_percent: percent(selection.used_bytes, selection.total_bytes),
        host_total_bytes: Some(saturating_i64(selection.host_total_bytes)),
    }
}

fn disk_response(
    storage_path: &Path,
    disks: &[DiskSample],
    managed: i64,
    reclaimable: i64,
) -> SystemDiskResources {
    let Some(disk) = select_storage_disk(storage_path, disks) else {
        return SystemDiskResources {
            supported: false,
            scope: "storage_filesystem",
            unavailable_reason: Some(format!(
                "no filesystem mount matched storage path {}",
                storage_path.display()
            )),
            storage_path: storage_path.display().to_string(),
            mount_point: None,
            filesystem: None,
            total_bytes: None,
            used_bytes: None,
            available_bytes: None,
            used_percent: None,
            scarlett_managed_bytes: managed,
            scarlett_reclaimable_bytes: reclaimable,
        };
    };
    if disk.total_bytes == 0 {
        return SystemDiskResources {
            supported: false,
            scope: "storage_filesystem",
            unavailable_reason: Some(format!(
                "filesystem {} reported zero total bytes",
                disk.mount_point.display()
            )),
            storage_path: storage_path.display().to_string(),
            mount_point: Some(disk.mount_point.display().to_string()),
            filesystem: Some(disk.filesystem.clone()),
            total_bytes: None,
            used_bytes: None,
            available_bytes: None,
            used_percent: None,
            scarlett_managed_bytes: managed,
            scarlett_reclaimable_bytes: reclaimable,
        };
    }
    let available_bytes = disk.available_bytes.min(disk.total_bytes);
    let used_bytes = disk.total_bytes.saturating_sub(available_bytes);
    SystemDiskResources {
        supported: true,
        scope: "storage_filesystem",
        unavailable_reason: None,
        storage_path: storage_path.display().to_string(),
        mount_point: Some(disk.mount_point.display().to_string()),
        filesystem: Some(disk.filesystem.clone()),
        total_bytes: Some(saturating_i64(disk.total_bytes)),
        used_bytes: Some(saturating_i64(used_bytes)),
        available_bytes: Some(saturating_i64(available_bytes)),
        used_percent: percent(used_bytes, disk.total_bytes),
        scarlett_managed_bytes: managed,
        scarlett_reclaimable_bytes: reclaimable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proc_cpu_ticks_exclude_guest_time_and_count_logical_cpus() {
        let sample = parse_proc_stat(
            "cpu  1 2 3 4 5 6 7 8 100 200\ncpu0 1 2 3 4 5 6 7 8 9 10\ncpu1 1 2 3 4 5 6 7 8 9 10\n",
        )
        .unwrap();
        assert_eq!(sample.logical_cpus, 2);
        assert_eq!(sample.total_ticks, 36);
        assert_eq!(sample.idle_ticks, 9);
    }
}
