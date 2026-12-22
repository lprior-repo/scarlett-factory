//! Reproducible, machine-readable identity for a Scarlett trial run.
//!
//! Prints one JSON object to stdout. The environment digest covers operator-supplied
//! trial identity and observed machine facts; it excludes timestamps, paths, hostnames,
//! command lines, and environment-variable values. Collection is read-only and does not
//! access the network. Toolchain commands run with a cleared environment (PATH only).
//!
//! Required inputs: commit, seed, profile, cache warmth, and database placement class.
//! Values are validated and errors never echo user-supplied strings, preventing an
//! accidental secret passed as a malformed value from appearing in diagnostics.
//!
//! Run: `cargo run -p scarlett-core --example trial_environment -- --commit <sha> --seed <n> --profile <name> --cache-warmth cold --db-placement local`

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::process::{Command, ExitCode};

const HELP: &str = "trial_environment: reproducible trial identity collector\n\
Required options:\n\
  --commit <sha>       Commit hash (7-64 hexadecimal characters)\n\
  --seed <u64>         Deterministic trial seed\n\
  --profile <name>     Profile name ([A-Za-z0-9._-], 1-64 characters)\n\
  --cache-warmth <v>   cold | warm\n\
  --db-placement <v>   local | remote | ephemeral\n\
  --help               Show this help\n";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CacheWarmth {
    Cold,
    Warm,
}

impl CacheWarmth {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "cold" => Some(Self::Cold),
            "warm" => Some(Self::Warm),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Cold => "cold",
            Self::Warm => "warm",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DbPlacement {
    Local,
    Remote,
    Ephemeral,
}

impl DbPlacement {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "local" => Some(Self::Local),
            "remote" => Some(Self::Remote),
            "ephemeral" => Some(Self::Ephemeral),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Remote => "remote",
            Self::Ephemeral => "ephemeral",
        }
    }
}

#[derive(Debug)]
struct Args {
    commit: String,
    seed: u64,
    profile: String,
    cache_warmth: CacheWarmth,
    db_placement: DbPlacement,
}

fn parse_args(args: &[String]) -> Result<Args, String> {
    let mut commit = None;
    let mut seed = None;
    let mut profile = None;
    let mut cache_warmth = None;
    let mut db_placement = None;
    let mut seen_commit = false;
    let mut seen_seed = false;
    let mut seen_profile = false;
    let mut seen_cache_warmth = false;
    let mut seen_db_placement = false;
    let mut i = 0;

    while i < args.len() {
        let option = args[i].as_str();
        i += 1;
        let value = match option {
            "--commit" | "--seed" | "--profile" | "--cache-warmth" | "--db-placement" => {
                let value = args
                    .get(i)
                    .ok_or_else(|| format!("missing value for {option}"))?;
                i += 1;
                value.as_str()
            }
            _ if option.starts_with('-') => return Err("unknown option".into()),
            _ => return Err("unexpected positional argument".into()),
        };

        match option {
            "--commit" => {
                if seen_commit {
                    return Err("--commit may only be given once".into());
                }
                seen_commit = true;
                if !(7..=64).contains(&value.len()) || !value.bytes().all(|b| b.is_ascii_hexdigit())
                {
                    return Err("--commit must contain 7-64 hexadecimal characters".into());
                }
                commit = Some(value.to_owned());
            }
            "--seed" => {
                if seen_seed {
                    return Err("--seed may only be given once".into());
                }
                seen_seed = true;
                seed = Some(
                    value
                        .parse::<u64>()
                        .map_err(|_| "--seed must be a u64 integer")?,
                );
            }
            "--profile" => {
                if seen_profile {
                    return Err("--profile may only be given once".into());
                }
                seen_profile = true;
                if value.is_empty() || value.len() > 64 || !value.bytes().all(is_profile_char) {
                    return Err("--profile must use 1-64 characters from [A-Za-z0-9._-]".into());
                }
                profile = Some(value.to_owned());
            }
            "--cache-warmth" => {
                if seen_cache_warmth {
                    return Err("--cache-warmth may only be given once".into());
                }
                seen_cache_warmth = true;
                cache_warmth = Some(CacheWarmth::parse(value).ok_or("invalid --cache-warmth")?);
            }
            "--db-placement" => {
                if seen_db_placement {
                    return Err("--db-placement may only be given once".into());
                }
                seen_db_placement = true;
                db_placement = Some(DbPlacement::parse(value).ok_or("invalid --db-placement")?);
            }
            _ => return Err("unknown option".into()),
        }
    }

    Ok(Args {
        commit: commit.ok_or("missing required --commit")?,
        seed: seed.ok_or("missing required --seed")?,
        profile: profile.ok_or("missing required --profile")?,
        cache_warmth: cache_warmth.ok_or("missing required --cache-warmth")?,
        db_placement: db_placement.ok_or("missing required --db-placement")?,
    })
}

fn is_profile_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-')
}

#[derive(Debug, Clone, Copy)]
enum CpuQuota {
    Limited { quota_us: u64, period_us: u64 },
    Unlimited,
    Unavailable(&'static str),
}

#[derive(Debug, Clone, Copy)]
enum MemoryLimit {
    Limited(u64),
    Unlimited,
    Unavailable(&'static str),
}

fn read_limited(path: &Path, max_bytes: usize) -> Result<Vec<u8>, &'static str> {
    let file = File::open(path).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => "missing",
        _ => "unavailable",
    })?;
    let mut bytes = Vec::with_capacity(max_bytes.min(4096));
    file.take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| "unavailable")?;
    if bytes.len() > max_bytes {
        return Err("too-large");
    }
    Ok(bytes)
}

fn read_text(path: &Path, max_bytes: usize) -> Result<String, &'static str> {
    let bytes = read_limited(path, max_bytes)?;
    String::from_utf8(bytes).map_err(|_| "invalid-utf8")
}

fn parse_cpu_max(text: &str) -> Result<CpuQuota, &'static str> {
    let mut fields = text.split_ascii_whitespace();
    let quota = fields.next().ok_or("invalid-value")?;
    let period = fields.next().ok_or("invalid-value")?;
    if fields.next().is_some() {
        return Err("invalid-value");
    }
    let period_us = period.parse::<u64>().map_err(|_| "invalid-value")?;
    if period_us == 0 {
        return Err("invalid-value");
    }
    if quota == "max" {
        return Ok(CpuQuota::Unlimited);
    }
    let quota_us = quota.parse::<u64>().map_err(|_| "invalid-value")?;
    if quota_us == 0 {
        return Err("invalid-value");
    }
    Ok(CpuQuota::Limited {
        quota_us,
        period_us,
    })
}

fn parse_memory_max(text: &str) -> Result<MemoryLimit, &'static str> {
    let value = text.trim();
    if value == "max" {
        return Ok(MemoryLimit::Unlimited);
    }
    let bytes = value.parse::<u64>().map_err(|_| "invalid-value")?;
    if bytes == 0 {
        return Err("invalid-value");
    }
    Ok(MemoryLimit::Limited(bytes))
}

fn current_cgroup_dir(root: &Path, membership: &str) -> Option<PathBuf> {
    let membership_path = membership.lines().find_map(|line| {
        let (controllers, path) = line.split_once("::")?;
        (controllers == "0").then_some(path)
    })?;
    let mut result = root.to_path_buf();
    for component in Path::new(membership_path).components() {
        match component {
            Component::RootDir | Component::CurDir => {}
            Component::Normal(name) => result.push(name),
            Component::ParentDir | Component::Prefix(_) => return None,
        }
    }
    result.starts_with(root).then_some(result)
}

fn cgroup_dirs(root: &Path, membership: &str) -> Vec<PathBuf> {
    let Some(current) = current_cgroup_dir(root, membership) else {
        return vec![root.to_path_buf()];
    };
    let mut dirs = Vec::new();
    let mut dir = current;
    loop {
        dirs.push(dir.clone());
        if dir.as_path() == root {
            break;
        }
        let Some(parent) = dir.parent() else {
            break;
        };
        if !parent.starts_with(root) {
            break;
        }
        dir = parent.to_path_buf();
    }
    dirs
}

fn collect_cpu_quota(root: &Path, dirs: &[PathBuf]) -> CpuQuota {
    let mut tightest: Option<(u64, u64)> = None;
    let mut unavailable = None;
    for dir in dirs {
        match read_text(&dir.join("cpu.max"), 128).and_then(|text| parse_cpu_max(&text)) {
            Ok(CpuQuota::Limited {
                quota_us,
                period_us,
            }) => {
                let is_tighter = tightest.is_none_or(|(old_quota, old_period)| {
                    (u128::from(quota_us) * u128::from(old_period))
                        < (u128::from(old_quota) * u128::from(period_us))
                });
                if is_tighter {
                    tightest = Some((quota_us, period_us));
                }
            }
            Ok(CpuQuota::Unlimited) => {}
            Ok(CpuQuota::Unavailable(reason)) | Err(reason) => {
                unavailable.get_or_insert(reason);
            }
        };
    }
    match tightest {
        Some((quota_us, period_us)) => CpuQuota::Limited {
            quota_us,
            period_us,
        },
        None if unavailable.is_some() => CpuQuota::Unavailable(unavailable.unwrap_or("missing")),
        None if dirs.is_empty() || !root.exists() => CpuQuota::Unavailable("missing"),
        None => CpuQuota::Unlimited,
    }
}

fn collect_memory_limit(root: &Path, dirs: &[PathBuf]) -> MemoryLimit {
    let mut smallest: Option<u64> = None;
    let mut unavailable = None;
    for dir in dirs {
        match read_text(&dir.join("memory.max"), 128).and_then(|text| parse_memory_max(&text)) {
            Ok(MemoryLimit::Limited(bytes)) => {
                smallest = Some(smallest.map_or(bytes, |current| current.min(bytes)));
            }
            Ok(MemoryLimit::Unlimited) => {}
            Ok(MemoryLimit::Unavailable(reason)) | Err(reason) => {
                unavailable.get_or_insert(reason);
            }
        };
    }
    match smallest {
        Some(bytes) => MemoryLimit::Limited(bytes),
        None if unavailable.is_some() => MemoryLimit::Unavailable(unavailable.unwrap_or("missing")),
        None if dirs.is_empty() || !root.exists() => MemoryLimit::Unavailable("missing"),
        None => MemoryLimit::Unlimited,
    }
}

fn cpu_model() -> Option<String> {
    let text = read_text(Path::new("/proc/cpuinfo"), 2 * 1024 * 1024).ok()?;
    let model = text.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        matches!(key.trim(), "model name" | "Hardware").then_some(value.trim())
    })?;
    let clean = model
        .chars()
        .filter(|character| !character.is_control())
        .take(256)
        .collect::<String>();
    (!clean.is_empty()).then_some(clean)
}

fn tool_version(program: &str, prefix: &str) -> String {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let Ok(output) = Command::new(program)
        .env_clear()
        .env("PATH", path)
        .arg("--version")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return "unknown".into();
    };
    if !output.status.success() || output.stdout.len() > 1024 {
        return "unknown".into();
    }
    let Ok(line) = std::str::from_utf8(&output.stdout) else {
        return "unknown".into();
    };
    let mut fields = line.split_ascii_whitespace();
    if fields.next() != Some(prefix) {
        return "unknown".into();
    }
    let Some(version) = fields.next() else {
        return "unknown".into();
    };
    if version.len() > 64
        || !version
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'+'))
    {
        return "unknown".into();
    }
    version.to_owned()
}

fn machine_kernel() -> String {
    read_text(Path::new("/proc/sys/kernel/osrelease"), 256)
        .ok()
        .and_then(|text| text.lines().next().map(str::trim).map(str::to_owned))
        .filter(|release| !release.is_empty() && !release.chars().any(char::is_control))
        .unwrap_or_else(|| "unknown".into())
}

fn identity(args: &Args) -> Value {
    let cgroup_root = Path::new("/sys/fs/cgroup");
    let cgroup_membership =
        read_text(Path::new("/proc/self/cgroup"), 16 * 1024).unwrap_or_default();
    let dirs = cgroup_dirs(cgroup_root, &cgroup_membership);
    let cpu_quota = collect_cpu_quota(cgroup_root, &dirs);
    let memory_limit = collect_memory_limit(cgroup_root, &dirs);
    let cpu_quota_json = match cpu_quota {
        CpuQuota::Limited {
            quota_us,
            period_us,
        } => json!({
            "quota_us": quota_us,
            "period_us": period_us,
        }),
        CpuQuota::Unlimited => json!({ "unlimited": true }),
        CpuQuota::Unavailable(reason) => json!({ "unavailable": reason }),
    };
    let memory_limit_json = match memory_limit {
        MemoryLimit::Limited(bytes) => json!({ "bytes": bytes }),
        MemoryLimit::Unlimited => json!({ "unlimited": true }),
        MemoryLimit::Unavailable(reason) => json!({ "unavailable": reason }),
    };
    let mut toolchain = BTreeMap::new();
    toolchain.insert("cargo".to_string(), tool_version("cargo", "cargo"));
    toolchain.insert("rustc".to_string(), tool_version("rustc", "rustc"));
    let os = if cfg!(target_os = "linux") {
        "linux"
    } else {
        std::env::consts::OS
    };

    json!({
        "trial": {
            "commit": args.commit,
            "seed": args.seed,
            "profile": args.profile,
            "cache_warmth": args.cache_warmth.as_str(),
            "db_placement": args.db_placement.as_str(),
        },
        "machine": {
            "os": os,
            "arch": std::env::consts::ARCH,
            "kernel": machine_kernel(),
            "cpu_model": cpu_model().unwrap_or_else(|| "unknown".into()),
            "cpu_quota": cpu_quota_json,
            "memory_limit": memory_limit_json,
        },
        "toolchain": toolchain,
    })
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.as_slice() == ["--help"] {
        print!("{HELP}");
        return ExitCode::SUCCESS;
    }
    let parsed = match parse_args(&args) {
        Ok(parsed) => parsed,
        Err(error) => {
            eprintln!("trial_environment: {error}\n{HELP}");
            return ExitCode::from(2);
        }
    };
    let mut report = identity(&parsed);
    let canonical = match serde_json::to_vec(&report) {
        Ok(canonical) => canonical,
        Err(_) => {
            eprintln!("trial_environment: failed to serialize identity");
            return ExitCode::FAILURE;
        }
    };
    report["environment_digest"] = json!(format!("{:x}", Sha256::digest(canonical)));
    println!("{report}");
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_args() -> Vec<String> {
        [
            "--commit",
            "0123456789abcdef",
            "--seed",
            "17",
            "--profile",
            "release",
            "--cache-warmth",
            "cold",
            "--db-placement",
            "local",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect()
    }

    #[test]
    fn accepts_complete_trial_identity() {
        let parsed = parse_args(&valid_args()).expect("valid trial inputs");
        assert_eq!(parsed.seed, 17);
        assert_eq!(parsed.cache_warmth, CacheWarmth::Cold);
        assert_eq!(parsed.db_placement, DbPlacement::Local);
    }

    #[test]
    fn rejects_missing_critical_inputs() {
        let error = parse_args(&[]).expect_err("empty options are incomplete");
        assert!(error.contains("--commit"));
        for drop in [0, 2, 4, 6, 8] {
            let mut args = valid_args();
            args.drain(drop..drop + 2);
            assert!(parse_args(&args).is_err());
        }
    }

    #[test]
    fn rejects_unknown_and_malformed_options() {
        let mut unknown = valid_args();
        unknown.extend(["--mystery".into(), "value".into()]);
        assert_eq!(parse_args(&unknown).unwrap_err(), "unknown option");

        for malformed in [
            vec!["--commit".into()],
            vec!["--seed".into(), "not-a-number".into()],
            vec!["--cache-warmth".into(), "lukewarm".into()],
            vec!["--db-placement".into(), "somewhere".into()],
            vec!["--profile".into(), "contains secret".into()],
            vec!["positional".into()],
        ] {
            let error = parse_args(&malformed).unwrap_err();
            assert!(!error.contains("secret"));
        }
    }

    #[test]
    fn parses_linux_cgroup_v2_limits() {
        assert!(matches!(
            parse_cpu_max("200000 100000"),
            Ok(CpuQuota::Limited {
                quota_us: 200000,
                period_us: 100000
            })
        ));
        assert!(matches!(
            parse_cpu_max("max 100000"),
            Ok(CpuQuota::Unlimited)
        ));
        assert!(matches!(
            parse_memory_max("4294967296"),
            Ok(MemoryLimit::Limited(4_294_967_296))
        ));
        assert!(matches!(
            parse_memory_max("max"),
            Ok(MemoryLimit::Unlimited)
        ));
        assert!(parse_cpu_max("bad").is_err());
        assert!(parse_memory_max("-1").is_err());
    }
}
