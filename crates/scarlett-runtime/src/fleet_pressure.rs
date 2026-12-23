use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use scarlett_core::fleet::ResourceBudget;
use thiserror::Error;

const MAX_SAMPLE_INTERVAL: Duration = Duration::from_secs(60);
const MAX_SAMPLE_AGE: Duration = Duration::from_secs(120);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PressureConfig {
    pub checkout: PathBuf,
    pub low_disk_bytes: u64,
    pub low_memory_bytes: u64,
    pub sample_interval: Duration,
    pub max_age: Duration,
}

fn valid_intervals(sample_interval: Duration, max_age: Duration) -> bool {
    !sample_interval.is_zero()
        && !max_age.is_zero()
        && sample_interval <= max_age
        && sample_interval <= MAX_SAMPLE_INTERVAL
        && max_age <= MAX_SAMPLE_AGE
}

impl PressureConfig {
    pub fn new(
        checkout: impl Into<PathBuf>,
        low_disk_bytes: u64,
        low_memory_bytes: u64,
        sample_interval: Duration,
        max_age: Duration,
    ) -> Result<Self, PressureError> {
        if !valid_intervals(sample_interval, max_age) {
            return Err(PressureError::InvalidConfig);
        }
        Ok(Self {
            checkout: checkout.into(),
            low_disk_bytes,
            low_memory_bytes,
            sample_interval,
            max_age,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PressureStatus {
    Ready,
    BelowDiskWatermark,
    BelowMemoryWatermark,
    Unavailable(String),
    Stale,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PressureSnapshot {
    pub available_disk_bytes: Option<u64>,
    pub available_memory_bytes: Option<u64>,
    pub budget: ResourceBudget,
    pub sampled_at: Option<Instant>,
    pub status: PressureStatus,
}

impl PressureSnapshot {
    pub fn is_ready(&self) -> bool {
        self.status == PressureStatus::Ready
    }
}

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum PressureError {
    #[error("invalid pressure sampling configuration")]
    InvalidConfig,
    #[error("resource pressure sample is stale")]
    Stale,
    #[error("resource availability is below a configured low watermark")]
    BelowWatermark,
    #[error("resource pressure sample unavailable: {0}")]
    Unavailable(String),
}

#[derive(Clone)]
pub struct PressureMonitor {
    config: PressureConfig,
    sample: Arc<Mutex<Option<RawSample>>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RawSample {
    sampled_at: Instant,
    available_disk_bytes: Option<u64>,
    available_memory_bytes: Option<u64>,
    failure: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct AvailableResources {
    disk_bytes: u64,
    memory_bytes: u64,
}

impl PressureMonitor {
    pub fn new(config: PressureConfig) -> Result<Self, PressureError> {
        if config.checkout.as_os_str().is_empty()
            || !valid_intervals(config.sample_interval, config.max_age)
        {
            return Err(PressureError::InvalidConfig);
        }
        Ok(Self {
            config,
            sample: Arc::new(Mutex::new(None)),
        })
    }

    pub fn snapshot(&self, now: Instant) -> PressureSnapshot {
        let Ok(mut cached) = self.sample.lock() else {
            return unavailable_snapshot("pressure sample lock poisoned".to_owned());
        };
        let should_sample = cached.as_ref().is_none_or(|sample| {
            now.checked_duration_since(sample.sampled_at)
                .is_some_and(|age| age >= self.config.sample_interval)
        });
        if should_sample {
            let sample = match sample_resources(&self.config.checkout) {
                Ok(resources) => RawSample {
                    sampled_at: now,
                    available_disk_bytes: Some(resources.disk_bytes),
                    available_memory_bytes: Some(resources.memory_bytes),
                    failure: None,
                },
                Err(error) => RawSample {
                    sampled_at: now,
                    available_disk_bytes: None,
                    available_memory_bytes: None,
                    failure: Some(error),
                },
            };
            *cached = Some(sample);
        }
        cached.as_ref().map_or_else(
            || unavailable_snapshot("pressure sample unavailable".to_owned()),
            |sample| self.make_snapshot(sample, now),
        )
    }

    pub fn admit(&self, now: Instant) -> Result<PressureSnapshot, PressureError> {
        let snapshot = self.snapshot(now);
        match &snapshot.status {
            PressureStatus::Ready => Ok(snapshot),
            PressureStatus::BelowDiskWatermark | PressureStatus::BelowMemoryWatermark => {
                Err(PressureError::BelowWatermark)
            }
            PressureStatus::Unavailable(reason) => Err(PressureError::Unavailable(reason.clone())),
            PressureStatus::Stale => Err(PressureError::Stale),
        }
    }

    fn make_snapshot(&self, sample: &RawSample, now: Instant) -> PressureSnapshot {
        let age = now.checked_duration_since(sample.sampled_at);
        let status = if age.is_none_or(|duration| duration > self.config.max_age) {
            PressureStatus::Stale
        } else if let Some(failure) = &sample.failure {
            PressureStatus::Unavailable(failure.clone())
        } else {
            match (sample.available_disk_bytes, sample.available_memory_bytes) {
                (Some(disk), Some(_)) if disk < self.config.low_disk_bytes => {
                    PressureStatus::BelowDiskWatermark
                }
                (Some(_), Some(memory)) if memory < self.config.low_memory_bytes => {
                    PressureStatus::BelowMemoryWatermark
                }
                (Some(_), Some(_)) => PressureStatus::Ready,
                _ => PressureStatus::Unavailable("required resource signal missing".to_owned()),
            }
        };
        let budget = match (sample.available_disk_bytes, sample.available_memory_bytes) {
            (Some(disk), Some(memory)) if sample.failure.is_none() => ResourceBudget {
                builds: u16::MAX,
                gpu_slots: u16::MAX,
                disk_bytes: disk.saturating_sub(self.config.low_disk_bytes),
                memory_bytes: memory.saturating_sub(self.config.low_memory_bytes),
            },
            _ => ResourceBudget {
                builds: 0,
                gpu_slots: 0,
                disk_bytes: 0,
                memory_bytes: 0,
            },
        };
        PressureSnapshot {
            available_disk_bytes: sample.available_disk_bytes,
            available_memory_bytes: sample.available_memory_bytes,
            budget,
            sampled_at: Some(sample.sampled_at),
            status,
        }
    }
}

fn unavailable_snapshot(reason: String) -> PressureSnapshot {
    PressureSnapshot {
        available_disk_bytes: None,
        available_memory_bytes: None,
        budget: ResourceBudget {
            builds: 0,
            gpu_slots: 0,
            memory_bytes: 0,
            disk_bytes: 0,
        },
        sampled_at: None,
        status: PressureStatus::Unavailable(reason),
    }
}

fn sample_resources(checkout: &Path) -> Result<AvailableResources, String> {
    let disk_bytes = available_disk_bytes(checkout)?;
    let host_memory_bytes = host_available_memory_bytes()?;
    let cgroup_memory_bytes = cgroup_available_memory_bytes()?;
    Ok(AvailableResources {
        disk_bytes,
        memory_bytes: minimum_available_memory(host_memory_bytes, cgroup_memory_bytes),
    })
}

fn minimum_available_memory(host_available: u64, cgroup_available: u64) -> u64 {
    host_available.min(cgroup_available)
}

fn disk_bytes_from_blocks(available_blocks: u64, fragment_size: u64) -> Result<u64, String> {
    available_blocks
        .checked_mul(fragment_size)
        .ok_or_else(|| "filesystem available disk space overflow".to_owned())
}

fn available_disk_bytes(checkout: &Path) -> Result<u64, String> {
    let stats = rustix::fs::statvfs(checkout)
        .map_err(|error| format!("checkout filesystem space: {error}"))?;
    disk_bytes_from_blocks(stats.f_bavail, stats.f_frsize)
}

fn host_available_memory_bytes() -> Result<u64, String> {
    let contents =
        fs::read_to_string("/proc/meminfo").map_err(|error| format!("host memory: {error}"))?;
    contents
        .lines()
        .find_map(|line| parse_meminfo_kib(line, "MemAvailable:"))
        .ok_or_else(|| "MemAvailable missing or invalid".to_owned())
}

fn parse_meminfo_kib(line: &str, key: &str) -> Option<u64> {
    let mut fields = line.strip_prefix(key)?.split_whitespace();
    let value = fields.next()?.parse::<u64>().ok()?;
    if fields.next()? != "kB" || fields.next().is_some() {
        return None;
    }
    value.checked_mul(1024)
}

struct MemoryCgroup {
    version: CgroupVersion,
    mountpoint: PathBuf,
    leaf: PathBuf,
}

fn own_memory_cgroup() -> Result<MemoryCgroup, String> {
    let contents = fs::read_to_string("/proc/self/cgroup")
        .map_err(|error| format!("cgroup membership: {error}"))?;
    let membership = parse_memory_cgroup(&contents)
        .ok_or_else(|| "memory cgroup membership missing".to_owned())?;
    let mounts = fs::read_to_string("/proc/self/mountinfo")
        .map_err(|error| format!("cgroup mount information: {error}"))?;
    let mount = parse_cgroup_mount(&mounts, membership.version)
        .ok_or_else(|| "memory cgroup mount missing".to_owned())?;
    let relative = cgroup_effective_path(&mount.root, &membership.path)
        .ok_or_else(|| "cgroup membership outside memory mount root".to_owned())?;
    let leaf = mount.mountpoint.join(relative);
    Ok(MemoryCgroup {
        version: membership.version,
        mountpoint: mount.mountpoint,
        leaf,
    })
}

/// Processes the kernel has killed for lack of memory in this service's
/// cgroup, or `None` when the counter cannot be read.
pub(crate) fn own_oom_kills() -> Option<u64> {
    let cgroup = own_memory_cgroup().ok()?;
    let events = match cgroup.version {
        CgroupVersion::V2 => "memory.events",
        CgroupVersion::V1 => "memory.oom_control",
    };
    keyed_value(
        &fs::read_to_string(cgroup.leaf.join(events)).ok()?,
        "oom_kill",
    )
}

fn keyed_value(contents: &str, key: &str) -> Option<u64> {
    contents.lines().find_map(|line| {
        let (name, value) = line.split_once(' ')?;
        (name == key).then(|| value.trim().parse().ok()).flatten()
    })
}

/// File cache the kernel drops before it runs out of memory, so it is not used
/// memory. Active pages are likely to be read again, so only half of them
/// count. A missing statistic counts as nothing reclaimable.
fn reclaimable_cache_bytes(stat: &str, version: CgroupVersion) -> u64 {
    let (inactive, active) = match version {
        CgroupVersion::V2 => ("inactive_file", "active_file"),
        CgroupVersion::V1 => ("total_inactive_file", "total_active_file"),
    };
    let bytes = |key| keyed_value(stat, key).unwrap_or(0);
    bytes(inactive).saturating_add(bytes(active) / 2)
}

fn cgroup_reclaimable_bytes(directory: &Path, version: CgroupVersion) -> u64 {
    fs::read_to_string(directory.join("memory.stat"))
        .map_or(0, |stat| reclaimable_cache_bytes(&stat, version))
}

fn cgroup_available_memory_bytes() -> Result<u64, String> {
    let MemoryCgroup {
        version,
        mountpoint,
        leaf,
    } = own_memory_cgroup()?;
    let walk_limit = cgroup_walk_limit(&mountpoint, &leaf)
        .ok_or_else(|| "invalid memory cgroup hierarchy".to_owned())?;
    let (limit_name, current_name) = match version {
        CgroupVersion::V2 => ("memory.max", "memory.current"),
        CgroupVersion::V1 => ("memory.limit_in_bytes", "memory.usage_in_bytes"),
    };
    let mut directory = leaf.clone();
    let mut available = u64::MAX;
    let mut has_signal = false;
    for _ in 0..walk_limit {
        let is_leaf = directory == leaf;
        let headroom = if version == CgroupVersion::V2 {
            read_cgroup_memory_pair_optional(
                &directory,
                limit_name,
                current_name,
                directory == mountpoint,
            )?
        } else if is_leaf || v1_hierarchy_enabled(&directory)? {
            Some(read_cgroup_memory_pair(
                &directory,
                limit_name,
                current_name,
            )?)
        } else {
            None
        };
        if let Some(headroom) = headroom {
            available = minimum_cgroup_headroom(available, headroom);
            has_signal = true;
        }
        if directory == mountpoint {
            return if has_signal {
                Ok(available)
            } else {
                Err("memory cgroup memory signal missing".to_owned())
            };
        }
        if !directory.pop() || !directory.starts_with(&mountpoint) {
            return Err("invalid memory cgroup hierarchy".to_owned());
        }
    }
    Err("invalid memory cgroup hierarchy".to_owned())
}

fn read_cgroup_memory_pair(
    directory: &Path,
    limit_name: &str,
    current_name: &str,
) -> Result<u64, String> {
    let limit = read_cgroup_number(&directory.join(limit_name))?;
    let current = read_cgroup_number(&directory.join(current_name))?;
    let reclaimable = cgroup_reclaimable_bytes(directory, CgroupVersion::V1);
    Ok(limit.saturating_sub(current.saturating_sub(reclaimable)))
}

fn read_cgroup_memory_pair_optional(
    directory: &Path,
    limit_name: &str,
    current_name: &str,
    allow_both_missing: bool,
) -> Result<Option<u64>, String> {
    let limit = fs::read_to_string(directory.join(limit_name));
    let current = fs::read_to_string(directory.join(current_name));
    match (limit, current) {
        (Ok(limit), Ok(current)) => {
            let limit = parse_cgroup_number(&limit)?;
            let current = parse_cgroup_number(&current)?;
            let reclaimable = cgroup_reclaimable_bytes(directory, CgroupVersion::V2);
            Ok(Some(
                limit.saturating_sub(current.saturating_sub(reclaimable)),
            ))
        }
        (Err(limit), Err(current))
            if allow_both_missing
                && limit.kind() == std::io::ErrorKind::NotFound
                && current.kind() == std::io::ErrorKind::NotFound =>
        {
            Ok(None)
        }
        (Err(error), _) | (_, Err(error)) => Err(format!("cgroup memory signal: {error}")),
    }
}

fn parse_cgroup_number(value: &str) -> Result<u64, String> {
    let value = value.trim();
    if value == "max" {
        return Ok(u64::MAX);
    }
    value
        .parse::<u64>()
        .map_err(|_| "cgroup memory signal invalid".to_owned())
}

fn minimum_cgroup_headroom(current_headroom: u64, ancestor_headroom: u64) -> u64 {
    current_headroom.min(ancestor_headroom)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CgroupMount {
    root: PathBuf,
    mountpoint: PathBuf,
}

fn parse_cgroup_mount(contents: &str, version: CgroupVersion) -> Option<CgroupMount> {
    contents.lines().find_map(|line| {
        let (mount_fields, filesystem_fields) = line.split_once(" - ")?;
        let mount_fields: Vec<&str> = mount_fields.split_whitespace().collect();
        let filesystem_fields: Vec<&str> = filesystem_fields.split_whitespace().collect();
        let root = PathBuf::from(unescape_mount_path(mount_fields.get(3)?));
        let mountpoint = PathBuf::from(unescape_mount_path(mount_fields.get(4)?));
        let filesystem = *filesystem_fields.first()?;
        let controllers = filesystem_fields.get(2).copied().unwrap_or("");
        let matches = match version {
            CgroupVersion::V2 => filesystem == "cgroup2",
            CgroupVersion::V1 => {
                filesystem == "cgroup" && controllers.split(',').any(|value| value == "memory")
            }
        };
        let normalized_absolute = |path: &Path| {
            path.is_absolute()
                && path.components().all(|component| {
                    !matches!(
                        component,
                        std::path::Component::ParentDir | std::path::Component::CurDir
                    )
                })
        };
        if matches && normalized_absolute(&root) && normalized_absolute(&mountpoint) {
            Some(CgroupMount { root, mountpoint })
        } else {
            None
        }
    })
}

fn unescape_mount_path(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'\\' && index + 3 < bytes.len() {
            let escape = &bytes[index + 1..index + 4];
            let decoded_byte = match escape {
                b"040" => Some(b' '),
                b"011" => Some(b'\t'),
                b"012" => Some(b'\n'),
                b"134" => Some(b'\\'),
                _ => None,
            };
            if let Some(byte) = decoded_byte {
                decoded.push(byte);
                index += 4;
                continue;
            }
        }
        decoded.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

fn v1_hierarchy_enabled(directory: &Path) -> Result<bool, String> {
    let value = fs::read_to_string(directory.join("memory.use_hierarchy"))
        .map_err(|error| format!("cgroup hierarchy signal: {error}"))?;
    match value.trim() {
        "0" => Ok(false),
        "1" => Ok(true),
        _ => Err("cgroup hierarchy signal invalid".to_owned()),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CgroupVersion {
    V1,
    V2,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CgroupMembership {
    version: CgroupVersion,
    path: PathBuf,
}

fn parse_memory_cgroup(contents: &str) -> Option<CgroupMembership> {
    contents.lines().find_map(|line| {
        let mut fields = line.splitn(3, ':');
        let _hierarchy = fields.next()?;
        let controllers = fields.next()?;
        let path = fields.next()?;
        let version = if controllers.is_empty() {
            CgroupVersion::V2
        } else if controllers
            .split(',')
            .any(|controller| controller == "memory")
        {
            CgroupVersion::V1
        } else {
            return None;
        };
        let path = safe_cgroup_path(path)?;
        Some(CgroupMembership { version, path })
    })
}

fn safe_cgroup_path(path: &str) -> Option<PathBuf> {
    let parsed = Path::new(path);
    if !parsed.is_absolute()
        || parsed.components().any(|component| {
            !matches!(
                component,
                std::path::Component::RootDir | std::path::Component::Normal(_)
            )
        })
    {
        return None;
    }
    parsed.strip_prefix("/").ok().map(Path::to_path_buf)
}

fn cgroup_walk_limit(mountpoint: &Path, leaf: &Path) -> Option<usize> {
    let relative = leaf.strip_prefix(mountpoint).ok()?;
    if relative
        .components()
        .any(|component| !matches!(component, std::path::Component::Normal(_)))
    {
        return None;
    }
    relative.components().count().checked_add(1)
}

fn cgroup_effective_path(mount_root: &Path, membership: &Path) -> Option<PathBuf> {
    let mount_root = mount_root.strip_prefix("/").ok()?;
    let safe_relative = |path: &Path| {
        path.components()
            .all(|component| matches!(component, std::path::Component::Normal(_)))
    };
    if !safe_relative(mount_root) || !safe_relative(membership) {
        return None;
    }
    membership
        .strip_prefix(mount_root)
        .ok()
        .map(Path::to_path_buf)
}

#[cfg(test)]
fn cgroup_effective_headroom(readings: &[(&str, &str)]) -> Option<u64> {
    let mut minimum = None;
    for (limit, current) in readings {
        let headroom = read_cgroup_memory_values(limit, current)?;
        minimum = Some(minimum.map_or(headroom, |value: u64| value.min(headroom)));
    }
    minimum
}

#[cfg(test)]
fn read_cgroup_memory_values(limit: &str, current: &str) -> Option<u64> {
    let limit = if limit == "max" {
        u64::MAX
    } else {
        limit.parse::<u64>().ok()?
    };
    let current = current.parse::<u64>().ok()?;
    Some(limit.saturating_sub(current))
}
fn read_cgroup_number(path: &Path) -> Result<u64, String> {
    let value =
        fs::read_to_string(path).map_err(|error| format!("cgroup memory signal: {error}"))?;
    parse_cgroup_number(&value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn meminfo_parsing_requires_valid_units_and_does_not_overflow() {
        assert_eq!(
            parse_meminfo_kib("MemAvailable: 42 kB", "MemAvailable:"),
            Some(43_008)
        );
        assert_eq!(parse_meminfo_kib("MemFree: 42 kB", "MemAvailable:"), None);
        assert_eq!(
            parse_meminfo_kib("MemAvailable: nope kB", "MemAvailable:"),
            None
        );
        assert_eq!(parse_meminfo_kib("MemAvailable: 42", "MemAvailable:"), None);
        assert_eq!(
            parse_meminfo_kib("MemAvailable: 42 MB", "MemAvailable:"),
            None
        );
        assert_eq!(
            parse_meminfo_kib("MemAvailable: 42 kB extra", "MemAvailable:"),
            None
        );
        assert_eq!(
            parse_meminfo_kib("MemAvailable: 18446744073709551615 kB", "MemAvailable:"),
            None
        );
    }

    #[test]
    fn filesystem_space_conversion_fails_closed_on_overflow() {
        assert_eq!(disk_bytes_from_blocks(8, 512), Ok(4096));
        assert_eq!(
            disk_bytes_from_blocks(u64::MAX, 2),
            Err("filesystem available disk space overflow".to_owned())
        );
    }

    #[test]
    fn cgroup_mount_parser_matches_version_and_mount_root() {
        let mounts = "36 25 0:32 /delegated /sys/fs/cgroup rw - cgroup2 cgroup rw\n37 25 0:33 / /sys/fs/cgroup/memory rw - cgroup cgroup rw,memory";
        assert_eq!(
            parse_cgroup_mount(mounts, CgroupVersion::V2),
            Some(CgroupMount {
                root: PathBuf::from("/delegated"),
                mountpoint: PathBuf::from("/sys/fs/cgroup"),
            })
        );
        assert_eq!(
            parse_cgroup_mount(mounts, CgroupVersion::V1),
            Some(CgroupMount {
                root: PathBuf::from("/"),
                mountpoint: PathBuf::from("/sys/fs/cgroup/memory"),
            })
        );
        assert_eq!(unescape_mount_path("/work\\040tree"), "/work tree");
        assert_eq!(unescape_mount_path("/work\\134tree"), "/work\\tree");
    }

    #[test]
    fn cgroup_parser_selects_memory_controller_and_rejects_unsafe_paths() {
        assert_eq!(
            parse_memory_cgroup("0::/worker/a"),
            Some(CgroupMembership {
                version: CgroupVersion::V2,
                path: PathBuf::from("worker/a"),
            })
        );
        assert_eq!(
            parse_memory_cgroup("2:cpu,memory:/group/worker"),
            Some(CgroupMembership {
                version: CgroupVersion::V1,
                path: PathBuf::from("group/worker"),
            })
        );
        assert_eq!(parse_memory_cgroup("2:cpu:/group/worker"), None);
        assert_eq!(parse_memory_cgroup("0::/../../host"), None);
        assert_eq!(
            cgroup_effective_path(Path::new("/delegated"), Path::new("delegated/worker")),
            Some(PathBuf::from("worker"))
        );
        assert_eq!(
            cgroup_effective_path(Path::new("/delegated"), Path::new("worker")),
            None
        );
        assert_eq!(
            cgroup_effective_path(Path::new("/delegated"), Path::new("../host")),
            None
        );
        let deep = PathBuf::from(
            (0..65)
                .map(|index| format!("level{index}"))
                .collect::<Vec<_>>()
                .join("/"),
        );
        let mountpoint = Path::new("/sys/fs/cgroup");
        let deep_leaf = mountpoint.join(&deep);
        assert_eq!(cgroup_walk_limit(mountpoint, &deep_leaf), Some(66));
        assert_eq!(cgroup_walk_limit(mountpoint, mountpoint), Some(1));
        assert_eq!(cgroup_walk_limit(mountpoint, Path::new("/outside")), None);
        assert_eq!(cgroup_effective_path(Path::new("/"), &deep), Some(deep));
    }

    #[test]
    fn cgroup_effective_availability_uses_minimum_limit_and_saturates() {
        assert_eq!(read_cgroup_memory_values("max", "10"), Some(u64::MAX - 10));
        assert_eq!(read_cgroup_memory_values("100", "125"), Some(0));
        assert_eq!(read_cgroup_memory_values("bad", "1"), None);
        assert_eq!(minimum_available_memory(900, 300), 300);
        assert_eq!(minimum_available_memory(100, u64::MAX), 100);
    }

    #[test]
    fn cgroup_headroom_uses_tightest_ancestor_and_requires_a_signal() {
        assert_eq!(minimum_cgroup_headroom(7 * 1024, 124), 124);
    }

    #[test]
    fn cgroup_v2_allows_unavailable_mount_root_only_when_descendant_has_signal() {
        let temp = tempdir().expect("temporary cgroup root");
        let mount_root = temp.path();
        let child = mount_root.join("slice");
        fs::create_dir(&child).expect("child cgroup");
        fs::write(child.join("memory.max"), "8192\n").expect("child limit");
        fs::write(child.join("memory.current"), "1024\n").expect("child usage");

        assert_eq!(
            read_cgroup_memory_pair_optional(mount_root, "memory.max", "memory.current", true),
            Ok(None)
        );
        assert_eq!(
            read_cgroup_memory_pair_optional(&child, "memory.max", "memory.current", false),
            Ok(Some(7168))
        );
        assert!(
            read_cgroup_memory_pair_optional(mount_root, "memory.max", "memory.current", false)
                .is_err()
        );

        fs::remove_file(child.join("memory.current")).expect("remove child usage");
        assert!(
            read_cgroup_memory_pair_optional(&child, "memory.max", "memory.current", false)
                .is_err()
        );
    }

    #[test]
    fn cgroup_hierarchy_uses_tightest_available_ancestor_and_fails_on_missing_value() {
        assert_eq!(
            cgroup_effective_headroom(&[("8192", "1024"), ("1024", "900")]),
            Some(124)
        );
        assert_eq!(
            cgroup_effective_headroom(&[("max", "1024")]),
            Some(u64::MAX - 1024)
        );
        assert_eq!(
            cgroup_effective_headroom(&[("8192", "1024"), ("bad", "900")]),
            None
        );
        assert_eq!(cgroup_effective_headroom(&[]), None);
    }

    #[test]
    fn snapshots_enforce_watermarks_and_bounded_freshness() {
        let start = Instant::now();
        let config = PressureConfig::new(
            "/",
            100,
            200,
            Duration::from_secs(5),
            Duration::from_secs(15),
        );
        let Ok(config) = config else {
            panic!("valid config rejected")
        };
        let monitor = PressureMonitor {
            config,
            sample: Arc::new(Mutex::new(Some(RawSample {
                sampled_at: start,
                available_disk_bytes: Some(100),
                available_memory_bytes: Some(200),
                failure: None,
            }))),
        };
        let ready = monitor.snapshot(start);
        assert_eq!(ready.status, PressureStatus::Ready);
        assert_eq!(ready.budget.disk_bytes, 0);
        assert_eq!(ready.budget.memory_bytes, 0);
        assert!(monitor.admit(start).is_ok());
        let cached = RawSample {
            sampled_at: start,
            available_disk_bytes: Some(100),
            available_memory_bytes: Some(200),
            failure: None,
        };
        assert_eq!(
            monitor
                .make_snapshot(&cached, start + Duration::from_secs(15))
                .status,
            PressureStatus::Ready
        );
        assert_eq!(
            monitor
                .make_snapshot(
                    &cached,
                    start + Duration::from_secs(15) + Duration::from_nanos(1)
                )
                .status,
            PressureStatus::Stale
        );
        let future_sample = RawSample {
            sampled_at: start + Duration::from_secs(1),
            ..cached
        };
        assert_eq!(
            monitor.make_snapshot(&future_sample, start).status,
            PressureStatus::Stale
        );
        assert_eq!(
            monitor.admit(start - Duration::from_secs(1)),
            Err(PressureError::Stale)
        );
    }

    #[test]
    fn low_watermark_failure_is_fail_closed() {
        let start = Instant::now();
        let Ok(config) = PressureConfig::new(
            "/",
            100,
            200,
            Duration::from_secs(5),
            Duration::from_secs(15),
        ) else {
            panic!("valid config rejected")
        };
        let monitor = PressureMonitor {
            config,
            sample: Arc::new(Mutex::new(Some(RawSample {
                sampled_at: start,
                available_disk_bytes: Some(99),
                available_memory_bytes: Some(300),
                failure: None,
            }))),
        };
        assert_eq!(
            monitor.snapshot(start).status,
            PressureStatus::BelowDiskWatermark
        );
        assert_eq!(monitor.admit(start), Err(PressureError::BelowWatermark));
    }

    #[test]
    fn reclaimable_file_cache_counts_as_available() -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempdir()?;
        let write = |name: &str, value: &str| fs::write(directory.path().join(name), value);
        write("memory.max", "1000\n")?;
        write("memory.current", "900\n")?;
        let v2 = || {
            read_cgroup_memory_pair_optional(
                directory.path(),
                "memory.max",
                "memory.current",
                false,
            )
        };
        assert_eq!(
            v2()?,
            Some(100),
            "no statistics means nothing is reclaimable"
        );
        write(
            "memory.stat",
            "anon 200\nfile 700\nshmem 100\ninactive_anon 50\nactive_file 200\ninactive_file 400\n",
        )?;
        assert_eq!(v2()?, Some(600));
        write("memory.stat", "inactive_file broken\nactive_file\n")?;
        assert_eq!(v2()?, Some(100));
        // More cache than usage must not report more than the limit.
        write("memory.stat", "inactive_file 5000\n")?;
        assert_eq!(v2()?, Some(1000));
        // cgroup v1 usage is hierarchical, so its hierarchical counters apply.
        write(
            "memory.stat",
            "inactive_file 1\nactive_file 1\ntotal_inactive_file 300\ntotal_active_file 100\n",
        )?;
        assert_eq!(
            read_cgroup_memory_pair(directory.path(), "memory.max", "memory.current")?,
            450
        );
        Ok(())
    }

    #[test]
    fn oom_kill_counter_is_read_from_its_exact_key() {
        let events = "low 0\nhigh 7\nmax 9\noom 3\noom_kill 2\noom_group_kill 1\n";
        assert_eq!(keyed_value(events, "oom_kill"), Some(2));
        assert_eq!(
            keyed_value("oom_kill_disable 0\nunder_oom 0\n", "oom_kill"),
            None
        );
        assert_eq!(keyed_value("oom_kill x\n", "oom_kill"), None);
    }

    #[test]
    fn config_rejects_zero_or_unbounded_sampling_intervals() {
        assert_eq!(
            PressureConfig::new("/", 1, 1, Duration::ZERO, Duration::from_secs(10)),
            Err(PressureError::InvalidConfig)
        );
        assert_eq!(
            PressureConfig::new("/", 1, 1, Duration::from_secs(10), Duration::ZERO),
            Err(PressureError::InvalidConfig)
        );
        assert_eq!(
            PressureConfig::new("/", 1, 1, Duration::from_secs(5), Duration::from_secs(4)),
            Err(PressureError::InvalidConfig)
        );
        assert_eq!(
            PressureConfig::new("/", 1, 1, Duration::from_secs(61), Duration::from_secs(61)),
            Err(PressureError::InvalidConfig)
        );
    }
}
