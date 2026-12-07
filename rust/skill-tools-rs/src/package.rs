//! Package a validated skill folder as a `.skill` archive (port of `package_skill.py`).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::UNIX_EPOCH;

use anyhow::{Result, bail};
use walkdir::WalkDir;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipWriter};

use crate::util::{expand_user, glob_match, parse_skill_md, resolve, skill_dir};
use crate::validate::validate_skill;

const EXCLUDED_DIRS: [&str; 14] = [
    ".git",
    ".hg",
    ".svn",
    "__pycache__",
    ".mypy_cache",
    ".pytest_cache",
    ".ruff_cache",
    "node_modules",
    "dist",
    "target",
    ".venv",
    "venv",
    "evals",
    "workspaces",
];
const EXCLUDED_FILES: [&str; 8] = [
    ".DS_Store",
    ".env",
    "feedback.json",
    "benchmark.json",
    "benchmark.md",
    "review.html",
    "description_optimization.json",
    "description_optimization.html",
];
const EXCLUDED_PATTERNS: [&str; 6] = [
    "*.pyc",
    "*.pyo",
    "*.tmp",
    "*.log",
    "*.skill",
    "*-workspace/*",
];

pub fn should_exclude(path: &Path, root: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(root) else {
        return false;
    };
    let parts: Vec<String> = relative
        .components()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .collect();
    if parts
        .iter()
        .any(|part| EXCLUDED_DIRS.contains(&part.as_str()))
    {
        return true;
    }
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    if EXCLUDED_FILES.contains(&name.as_str()) {
        return true;
    }
    let relative_text = parts.join("/");
    EXCLUDED_PATTERNS
        .iter()
        .any(|pattern| glob_match(pattern, &relative_text))
}

fn mtime_seconds(path: &Path) -> Option<i64> {
    let modified = std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()?;
    i64::try_from(modified.duration_since(UNIX_EPOCH).ok()?.as_secs()).ok()
}

fn utc_time(seconds: i64) -> DateTime {
    time::OffsetDateTime::from_unix_timestamp(seconds)
        .ok()
        .and_then(|stamp| DateTime::try_from(stamp).ok())
        .unwrap_or_default()
}

/// Zip entries carry local wall-clock time (what `zipfile` records). One `date -f`
/// call converts every mtime; if `date` is unavailable the UTC time is used.
fn local_times(seconds: &[Option<i64>]) -> Vec<DateTime> {
    let fallback = || {
        seconds
            .iter()
            .map(|secs| secs.map(utc_time).unwrap_or_default())
            .collect()
    };
    let mut input = String::new();
    for secs in seconds {
        input.push_str(&format!("@{}\n", secs.unwrap_or(0)));
    }
    let Ok(mut child) = Command::new("date")
        .args(["-f", "-", "+%Y %m %d %H %M %S"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return fallback();
    };
    if let Some(mut stdin) = child.stdin.take()
        && stdin.write_all(input.as_bytes()).is_err()
    {
        return fallback();
    }
    let Ok(output) = child.wait_with_output() else {
        return fallback();
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let parsed: Vec<DateTime> = text
        .lines()
        .map(|line| {
            let n: Vec<u16> = line
                .split(' ')
                .filter_map(|part| part.parse().ok())
                .collect();
            match n.as_slice() {
                [y, mo, d, h, mi, s] => DateTime::from_date_and_time(
                    *y, *mo as u8, *d as u8, *h as u8, *mi as u8, *s as u8,
                )
                .unwrap_or_default(),
                _ => DateTime::default(),
            }
        })
        .collect();
    if parsed.len() == seconds.len() {
        parsed
    } else {
        fallback()
    }
}

pub fn package_skill(skill_path: &Path, output_dir: &Path) -> Result<PathBuf> {
    let errors = validate_skill(skill_path)?;
    if !errors.is_empty() {
        bail!("validation failed: {}", errors.join("; "));
    }
    let parsed = parse_skill_md(skill_path)?;
    let root = skill_dir(skill_path);
    let output = resolve(&expand_user(output_dir));
    std::fs::create_dir_all(&output)?;
    let archive = output.join(format!("{}.skill", parsed.name));

    let mut files: Vec<PathBuf> = WalkDir::new(&root)
        .min_depth(1)
        .into_iter()
        .filter_map(Result::ok)
        .map(walkdir::DirEntry::into_path)
        .filter(|path| !path.is_dir() && !should_exclude(path, &root))
        .collect();
    files.sort();

    let stamps = local_times(
        &files
            .iter()
            .map(|file| mtime_seconds(file))
            .collect::<Vec<_>>(),
    );
    let mut writer = ZipWriter::new(std::fs::File::create(&archive)?);
    for (file, stamp) in files.iter().zip(stamps) {
        let relative = file
            .strip_prefix(&root)?
            .components()
            .map(|part| part.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        let mode = {
            use std::os::unix::fs::PermissionsExt;
            std::fs::metadata(file)?.permissions().mode() & 0o7777
        };
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .last_modified_time(stamp)
            .unix_permissions(mode | 0o100000);
        writer.start_file(relative, options)?;
        writer.write_all(&std::fs::read(file)?)?;
    }
    writer.finish()?;
    Ok(archive)
}
