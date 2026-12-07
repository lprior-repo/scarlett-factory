//! Reap stale Cargo targets system-wide while protecting personal/model data
//! (port of `rust_clean.py`).

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime};

use anyhow::{Result, bail};
use walkdir::WalkDir;

use crate::util::resolve;

const PROTECTED_DIR_NAMES: [&str; 19] = [
    "downloads",
    "documents",
    "steam",
    ".steam",
    "steamapps",
    "models",
    "model-store",
    "model_store",
    ".ollama",
    "ollama",
    "huggingface",
    "transformers",
    "llama.cpp",
    "fuzz",
    "evidence",
    "receipts",
    "backups",
    "snapshots",
    ".snapshots",
];
const PSEUDO_OR_EXTERNAL_DIR_NAMES: [&str; 6] = ["proc", "sys", "dev", "run", "mnt", "media"];
const THREE_GIB: u64 = 3 * 1024 * 1024 * 1024;
const PROTECTED_CACHE_PREFIXES: [&str; 4] = ["athletic-", "split-", "q01l-", "r14"];
const PROTECTED_CACHE_NAMES: [&str; 4] = [
    "cen-native-vm",
    "titania-check-tests",
    "vb-cleanup-30r-audit",
    "test-quota",
];

pub struct Options {
    pub root: PathBuf,
    pub age_days: u32,
    pub dry_run: bool,
    pub skip_protected_report: bool,
    pub reaper: PathBuf,
}

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default()
}

pub fn default_reaper() -> PathBuf {
    home().join(".local/bin/target-reaper")
}

fn protected_paths() -> Vec<PathBuf> {
    let home = home();
    [
        home.join("Documents"),
        home.join("Downloads"),
        home.join(".cache/r2-kernel-baseline-Os9ai0"),
        home.join(".cache/athletic-agent-worktrees"),
        home.join(".local/share/athletic-rust-pipeline"),
        home.join("ninfer-turbofusion/out"),
        PathBuf::from("/var/cache/pacman/pkg"),
        PathBuf::from("/var/lib"),
        PathBuf::from("/var/log"),
        PathBuf::from("/var/spool"),
        PathBuf::from("/var/db"),
    ]
    .iter()
    .map(|path| resolve(path))
    .collect()
}

fn protected_dir_names() -> BTreeSet<String> {
    PROTECTED_DIR_NAMES
        .iter()
        .map(|name| name.to_string())
        .collect()
}

pub fn is_protected(path: &Path) -> bool {
    protected_paths()
        .iter()
        .any(|protected| path.starts_with(protected))
}

fn which(program: &str) -> Option<PathBuf> {
    std::env::var_os("PATH")?
        .to_string_lossy()
        .split(':')
        .map(|dir| Path::new(dir).join(program))
        .find(|candidate| candidate.is_file())
}

fn scan_roots(root: &Path) -> Vec<PathBuf> {
    if root != Path::new("/") {
        return vec![root.to_path_buf()];
    }
    let Some(findmnt) = which("findmnt") else {
        eprintln!("findmnt not found; only scanning / (mounted subvolumes may be skipped)");
        return vec![root.to_path_buf()];
    };
    let root_mount = Command::new(&findmnt)
        .args(["-n", "-T"])
        .arg(root)
        .args(["-o", "SOURCE,FSTYPE"])
        .output();
    let fields: Vec<String> = match &root_mount {
        Ok(output) if output.status.success() => String::from_utf8_lossy(&output.stdout)
            .split_whitespace()
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    };
    if fields.len() != 2 || fields[1] != "btrfs" {
        eprintln!("root is not Btrfs; scanning only /");
        return vec![root.to_path_buf()];
    }
    let source_device = fields[0].split('[').next().unwrap_or("").to_string();
    let mounts = Command::new(&findmnt)
        .args(["-rn", "-t", "btrfs", "-o", "TARGET,SOURCE"])
        .output();
    let mut roots: BTreeSet<String> = BTreeSet::new();
    roots.insert(root.to_string_lossy().into_owned());
    if let Ok(output) = mounts {
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            let mount_fields: Vec<&str> = line.split_whitespace().collect();
            let [mountpoint, source] = mount_fields.as_slice() else {
                continue;
            };
            if source.split('[').next().unwrap_or("") != source_device {
                continue;
            }
            if !is_protected(Path::new(mountpoint)) {
                roots.insert((*mountpoint).to_string());
            }
        }
    }
    roots.into_iter().map(PathBuf::from).collect()
}

fn target_roots(root: &Path) -> Result<Vec<PathBuf>> {
    if is_protected(root) {
        return Ok(Vec::new());
    }
    let Some(find) = which("find") else {
        bail!("find is required for a system-wide directory scan")
    };
    let mut prune: Vec<String> = Vec::new();
    let mut add_or = |term: Vec<String>| {
        if !prune.is_empty() {
            prune.push("-o".to_string());
        }
        prune.extend(term);
    };
    for protected in protected_paths() {
        add_or(vec![
            "-path".into(),
            protected.to_string_lossy().into_owned(),
        ]);
    }
    let mut names: BTreeSet<String> = protected_dir_names();
    names.extend(
        PSEUDO_OR_EXTERNAL_DIR_NAMES
            .iter()
            .map(|name| name.to_string()),
    );
    for name in names {
        add_or(vec!["-iname".into(), name]);
    }
    // Avoid project/runtime state directories named `var`, while allowing the
    // system /var tree so Cargo targets under /var/cache remain discoverable.
    add_or(vec![
        "-name".into(),
        "var".into(),
        "!".into(),
        "-path".into(),
        "/var".into(),
    ]);

    let output = Command::new(find)
        .arg(root)
        .arg("-xdev")
        .arg("(")
        .args(&prune)
        .args([
            ")", "-prune", "-o", "-type", "d", "-name", "target", "-print0",
        ])
        .output()?;
    let code = output.status.code().unwrap_or(2);
    if code > 1 {
        let detail = String::from_utf8_lossy(&output.stderr).trim().to_string();
        if !detail.is_empty() {
            eprintln!("{detail}");
        }
        bail!("find exited with status {code}");
    }
    if code == 1 {
        eprintln!(
            "find skipped {} inaccessible paths; scanning accessible paths",
            String::from_utf8_lossy(&output.stderr).lines().count()
        );
    }
    Ok(output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|item| !item.is_empty())
        .map(|item| PathBuf::from(OsStr::from_bytes(item)))
        .collect())
}

fn print_tool_output(output: &std::process::Output) {
    let stdout = String::from_utf8_lossy(&output.stdout);
    if !stdout.trim().is_empty() {
        println!("{}", stdout.trim_end());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !stderr.trim().is_empty() {
        eprintln!("{}", stderr.trim_end());
    }
}

fn report_large_protected_items() {
    println!("\nProtected Documents/Downloads items over 3 GiB (report only):");
    for root in [home().join("Documents"), home().join("Downloads")] {
        if !root.is_dir() {
            continue;
        }
        println!("\n{} \u{2014} directories through depth 4:", root.display());
        if let Some(du) = which("du")
            && let Ok(output) = Command::new(du)
                .args(["-x", "-h", "--max-depth=4", "--threshold=3G"])
                .arg(&root)
                .output()
        {
            print_tool_output(&output);
        }
        if let Some(find) = which("find") {
            println!("{} \u{2014} individual files over 3 GiB:", root.display());
            if let Ok(output) = Command::new(find)
                .arg(&root)
                .args(["-xdev", "-type", "f", "-size"])
                .arg(format!("+{THREE_GIB}c"))
                .args(["-printf", "%s\t%p\n"])
                .output()
            {
                print_tool_output(&output);
            }
        }
    }
}

fn reap(roots: &[PathBuf], options: &Options) -> bool {
    println!(
        "Found {} Cargo target directories under {}",
        roots.len(),
        options.root.display()
    );
    let mut failed = false;
    for chunk in roots.chunks(100) {
        let mut command = Command::new(&options.reaper);
        command.args(["--age-days", &options.age_days.to_string()]);
        if !options.dry_run {
            command.arg("--execute");
        }
        for target in chunk {
            command.arg("--root").arg(target);
        }
        failed = failed
            || !command
                .status()
                .map(|status| status.success())
                .unwrap_or(false);
    }
    !failed
}

fn cache_root() -> PathBuf {
    home().join(".cache")
}

fn has_recent_change(entry: &Path, cutoff: SystemTime) -> bool {
    for child in WalkDir::new(entry).min_depth(1).follow_links(false) {
        let Ok(child) = child else { return true };
        if child.path_is_symlink() {
            continue;
        }
        match child.metadata().ok().and_then(|meta| meta.modified().ok()) {
            Some(modified) if modified >= cutoff => return true,
            Some(_) => {}
            None => return true,
        }
    }
    false
}

/// Whole `~/.cache` entries with no recent reads or writes.
pub fn cache_candidates(age_days: u32) -> Vec<PathBuf> {
    let root = cache_root();
    let Ok(listing) = std::fs::read_dir(&root) else {
        return Vec::new();
    };
    let cutoff = SystemTime::now() - Duration::from_secs(u64::from(age_days) * 24 * 60 * 60);
    let protected_names = protected_dir_names();
    let mut entries: Vec<PathBuf> = listing
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .collect();
    entries.sort();
    let mut candidates = Vec::new();
    for entry in entries {
        let name = entry
            .file_name()
            .map(|name| name.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let Ok(meta) = std::fs::symlink_metadata(&entry) else {
            println!("[CACHE SKIP] cannot inspect {}", entry.display());
            continue;
        };
        if meta.file_type().is_symlink()
            || !meta.is_dir()
            || protected_names.contains(&name)
            || PROTECTED_CACHE_NAMES.contains(&name.as_str())
            || PROTECTED_CACHE_PREFIXES
                .iter()
                .any(|prefix| name.starts_with(prefix))
            || is_protected(&resolve(&entry))
        {
            continue;
        }
        if meta
            .modified()
            .map(|modified| modified >= cutoff)
            .unwrap_or(true)
            || has_recent_change(&entry, cutoff)
        {
            continue;
        }
        if process_uses_path(&entry) {
            println!("[CACHE SKIP] in use by a process: {}", entry.display());
            continue;
        }
        candidates.push(entry);
    }
    candidates
}

/// Check process file descriptors and working directories without lsof's recursive walk.
pub fn process_uses_path(path: &Path) -> bool {
    let proc = Path::new("/proc");
    if !proc.is_dir() {
        return true;
    }
    let target = resolve(path).to_string_lossy().into_owned();
    let Ok(processes) = std::fs::read_dir(proc) else {
        return true;
    };
    for process in processes.filter_map(Result::ok) {
        let name = process.file_name().to_string_lossy().into_owned();
        if name.is_empty() || !name.chars().all(|ch| ch.is_ascii_digit()) {
            continue;
        }
        let mut locations = vec![process.path().join("cwd")];
        match std::fs::read_dir(process.path().join("fd")) {
            Ok(fds) => locations.extend(fds.filter_map(Result::ok).map(|fd| fd.path())),
            Err(_) => continue,
        }
        for location in locations {
            let Ok(opened) = std::fs::read_link(&location) else {
                continue;
            };
            let opened = opened.to_string_lossy().into_owned();
            let opened = opened.strip_suffix(" (deleted)").unwrap_or(&opened);
            if opened == target || opened.starts_with(&format!("{target}/")) {
                return true;
            }
        }
    }
    false
}

fn clean_cache_dirs(dry_run: bool, age_days: u32) -> bool {
    let candidates = cache_candidates(age_days);
    println!(
        "Found {} stale cache directories under {}",
        candidates.len(),
        cache_root().display()
    );
    let mut success = true;
    let du = which("du");
    for path in candidates {
        let size = du
            .as_ref()
            .and_then(|du| {
                Command::new(du)
                    .arg("-sh")
                    .arg(&path)
                    .stderr(Stdio::null())
                    .output()
                    .ok()
            })
            .filter(|output| output.status.success())
            .and_then(|output| {
                String::from_utf8_lossy(&output.stdout)
                    .split_whitespace()
                    .next()
                    .map(str::to_string)
            })
            .unwrap_or_else(|| "size unknown".to_string());
        if dry_run {
            println!("[DRY RUN] {size} {}", path.display());
            continue;
        }
        match std::fs::remove_dir_all(&path) {
            Ok(()) => println!("[REMOVED] {size} {}", path.display()),
            Err(error) => {
                eprintln!("[CACHE ERROR] {}: {error}", path.display());
                success = false;
            }
        }
    }
    success
}

/// Exit status of the whole run (0 ok, 1 partial failure, 2 refused).
pub fn run(options: &Options) -> Result<u8> {
    if options.age_days < 1 {
        eprintln!("refusing age cutoffs below 1 day");
        return Ok(2);
    }
    if !options.root.is_dir() {
        eprintln!("root is not a directory: {}", options.root.display());
        return Ok(2);
    }
    if !options.reaper.is_file() {
        eprintln!("target-reaper not found: {}", options.reaper.display());
        return Ok(2);
    }
    if !options.skip_protected_report {
        report_large_protected_items();
    }
    let scan_points = scan_roots(&resolve(&options.root));
    println!(
        "Scanning local filesystem roots: {}",
        scan_points
            .iter()
            .map(|point| point.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(", ")
    );
    let mut roots: BTreeSet<String> = BTreeSet::new();
    for point in &scan_points {
        roots.extend(
            target_roots(point)?
                .into_iter()
                .map(|target| target.to_string_lossy().into_owned()),
        );
    }
    let roots: Vec<PathBuf> = roots.into_iter().map(PathBuf::from).collect();
    let mut success = reap(&roots, options);
    success = clean_cache_dirs(options.dry_run, options.age_days) && success;
    Ok(u8::from(!success))
}
