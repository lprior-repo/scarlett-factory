use crate::build_web::{self, BuildWebOptions};
use crate::sha256;
use std::fs::{self, OpenOptions, TryLockError};
use std::io;
#[cfg(unix)]
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

const BUILD_MODE_MARKER: &str = "scarlett-build-mode:native-only";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageNativeOptions {
    pub prefix: PathBuf,
    pub bin: PathBuf,
    pub repo_root: Option<PathBuf>,
}

pub fn cli_main(prog_name: &str, args: &[String]) -> ExitCode {
    let opts = match parse_args(prog_name, args) {
        Ok(Some(opts)) => opts,
        Ok(None) => return ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("package-native: {msg}");
            return ExitCode::FAILURE;
        }
    };
    match run(&opts) {
        Ok(_) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("package-native: {msg}");
            ExitCode::FAILURE
        }
    }
}

pub fn parse_args(
    prog_name: &str,
    args: &[String],
) -> Result<Option<PackageNativeOptions>, String> {
    let mut prefix: Option<String> = None;
    let mut bin: Option<String> = None;
    let mut repo_root: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--prefix" => {
                let Some(val) = args.get(i + 1) else {
                    return Err("--prefix needs a directory".to_owned());
                };
                prefix = Some(val.clone());
                i += 2;
            }
            "--bin" => {
                let Some(val) = args.get(i + 1) else {
                    return Err("--bin needs a path".to_owned());
                };
                bin = Some(val.clone());
                i += 2;
            }
            "--repo-root" => {
                let Some(val) = args.get(i + 1) else {
                    return Err("--repo-root needs a directory".to_owned());
                };
                repo_root = Some(PathBuf::from(val));
                i += 2;
            }
            "-h" | "--help" => {
                println!("Usage: {prog_name} --prefix DIRECTORY --bin RUST_SERVER");
                return Ok(None);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    let Some(prefix_str) = prefix.filter(|s| !s.is_empty()) else {
        return Err("--prefix is required".to_owned());
    };
    let Some(bin_str) = bin.filter(|s| !s.is_empty()) else {
        return Err("--bin is required".to_owned());
    };
    Ok(Some(PackageNativeOptions {
        prefix: PathBuf::from(prefix_str),
        bin: PathBuf::from(bin_str),
        repo_root,
    }))
}

pub fn is_valid_release_target(target: &str) -> bool {
    let Some(rest) = target.strip_prefix("releases/") else {
        return false;
    };
    let b = rest.as_bytes();
    if b.len() < 29 {
        return false;
    }
    if !b[0..8].iter().all(u8::is_ascii_digit) {
        return false;
    }
    if b[8] != b'T' {
        return false;
    }
    if !b[9..15].iter().all(u8::is_ascii_digit) {
        return false;
    }
    if b[15] != b'Z' || b[16] != b'-' {
        return false;
    }
    if !b[17..29]
        .iter()
        .all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
    {
        return false;
    }
    if b.len() == 29 {
        return true;
    }
    b[29] == b'-' && b.len() > 30 && b[30..].iter().all(u8::is_ascii_digit)
}

pub fn format_utc_timestamp(now: SystemTime) -> Result<String, String> {
    let secs = now
        .duration_since(UNIX_EPOCH)
        .map_err(|e| format!("system clock before UNIX epoch: {e}"))?
        .as_secs();
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;

    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    if year > 9999 {
        return Err("release timestamp year exceeds four digits".to_owned());
    }

    Ok(format!(
        "{year:04}{m:02}{d:02}T{hour:02}{minute:02}{second:02}Z"
    ))
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn check_mode(bin: &Path) -> Result<(), String> {
    let output = Command::new(bin)
        .arg("--build-mode")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .map_err(|_| format!("{} --build-mode failed", bin.display()))?;
    if !output.status.success() {
        return Err(format!("{} --build-mode failed", bin.display()));
    }
    let out = String::from_utf8_lossy(&output.stdout);
    let trimmed = out.trim_end_matches('\n');
    if trimmed != BUILD_MODE_MARKER {
        return Err(format!(
            "{} reports build mode '{trimmed}', expected '{BUILD_MODE_MARKER}'",
            bin.display()
        ));
    }
    Ok(())
}

fn install_dir(dir: &Path, mode: u32) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        fs::set_permissions(dir, fs::Permissions::from_mode(mode))?;
    }
    #[cfg(not(unix))]
    {
        let _ = mode;
    }
    Ok(())
}

#[cfg(unix)]
fn atomic_symlink(target: &str, tmp_link: &Path, dst_link: &Path) -> io::Result<()> {
    if fs::symlink_metadata(tmp_link).is_ok() {
        fs::remove_file(tmp_link)?;
    }
    symlink(target, tmp_link)?;
    fs::rename(tmp_link, dst_link)
}

#[cfg(not(unix))]
fn atomic_symlink(_target: &str, _tmp_link: &Path, _dst_link: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "symlinks require a Unix platform",
    ))
}

fn chmod_stage_tree(root: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        let mut stack = vec![(root.to_owned(), 0usize)];
        let mut entries = 0usize;
        while let Some((path, depth)) = stack.pop() {
            let meta = fs::symlink_metadata(&path)?;
            if meta.is_dir() {
                fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
                for entry in fs::read_dir(path)? {
                    if entries >= 100_000 || depth >= 64 {
                        return Err(io::Error::other("stage tree exceeds traversal limits"));
                    }
                    entries += 1;
                    stack.push((entry?.path(), depth + 1));
                }
            } else if meta.is_file() {
                fs::set_permissions(path, fs::Permissions::from_mode(0o644))?;
            }
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let _ = root;
        Ok(())
    }
}

fn remove_stale_stages(releases_dir: &Path) -> io::Result<()> {
    for entry in fs::read_dir(releases_dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if name.to_string_lossy().starts_with(".stage-") {
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                fs::remove_dir_all(&path)?;
            } else {
                fs::remove_file(&path)?;
            }
        }
    }
    Ok(())
}

struct RollbackGuard {
    prefix: PathBuf,
    prev: Option<String>,
    id: String,
    rel: PathBuf,
    stage: PathBuf,
    bin_link_made: bool,
    rel_made: bool,
    switched: bool,
    committed: bool,
}

impl Drop for RollbackGuard {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        let mut keep_release = false;
        if self.switched {
            if let Some(prev) = &self.prev {
                let tmp = self.prefix.join("current.new");
                let cur = self.prefix.join("current");
                if atomic_symlink(prev, &tmp, &cur).is_ok() {
                    eprintln!("package-native: failed; current restored to {prev}");
                } else {
                    let _ = fs::remove_file(&tmp);
                    keep_release = true;
                    eprintln!(
                        "package-native: failed AND could not restore current; current still names new release {}, kept with its bin/dev",
                        self.id
                    );
                }
            } else {
                let _ = fs::remove_file(self.prefix.join("current"));
            }
        }
        if !keep_release && self.bin_link_made {
            let _ = fs::remove_file(self.prefix.join("bin").join("dev"));
        }
        if self.rel_made && !keep_release {
            let _ = fs::remove_dir_all(&self.rel);
        }
        if !self.rel_made {
            let _ = fs::remove_dir_all(&self.stage);
        }
    }
}

pub fn run(opts: &PackageNativeOptions) -> Result<String, String> {
    if !is_executable_file(&opts.bin) {
        return Err(format!("{} is not an executable file", opts.bin.display()));
    }
    check_mode(&opts.bin)?;

    install_dir(&opts.prefix, 0o755)
        .map_err(|e| format!("failed to create {}: {e}", opts.prefix.display()))?;

    let lock_path = opts.prefix.join(".package-native.lock");
    let _lock_file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&lock_path)
        .map_err(|e| format!("failed to open {}: {e}", lock_path.display()))?;
    match _lock_file.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            return Err(format!(
                "another package-native run holds {}",
                lock_path.display()
            ));
        }
        Err(TryLockError::Error(e)) => {
            return Err(format!("failed to lock {}: {e}", lock_path.display()));
        }
    }

    let current_path = opts.prefix.join("current");
    let prev = match fs::symlink_metadata(&current_path) {
        Ok(meta) => {
            if !meta.file_type().is_symlink() {
                return Err(format!(
                    "{} is not a symlink; move it aside first",
                    current_path.display()
                ));
            }
            let target_path = fs::read_link(&current_path)
                .map_err(|e| format!("failed to read {}: {e}", current_path.display()))?;
            let target_str = target_path.to_string_lossy().into_owned();
            if !is_valid_release_target(&target_str) {
                return Err(format!(
                    "{} points at '{target_str}', not a releases/<id> this tool made",
                    current_path.display()
                ));
            }
            let prev_bin = opts.prefix.join(&target_str).join("bin").join("dev");
            if !is_executable_file(&prev_bin) {
                return Err(format!(
                    "{} points at {target_str}, which has no bin/dev",
                    current_path.display()
                ));
            }
            Some(target_str)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => {
            return Err(format!("failed to inspect {}: {e}", current_path.display()));
        }
    };

    let bin_dev_path = opts.prefix.join("bin").join("dev");
    let bin_link_made = match fs::symlink_metadata(&bin_dev_path) {
        Ok(meta) => {
            let valid = meta.file_type().is_symlink()
                && fs::read_link(&bin_dev_path)
                    .is_ok_and(|target| target == Path::new("../current/bin/dev"));
            if !valid {
                return Err(format!(
                    "{} exists and is not a link to ../current/bin/dev; move it aside first",
                    bin_dev_path.display()
                ));
            }
            false
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => true,
        Err(e) => {
            return Err(format!("failed to inspect {}: {e}", bin_dev_path.display()));
        }
    };

    let releases_dir = opts.prefix.join("releases");
    let bin_dir = opts.prefix.join("bin");
    install_dir(&releases_dir, 0o755)
        .map_err(|e| format!("failed to create {}: {e}", releases_dir.display()))?;
    install_dir(&bin_dir, 0o755)
        .map_err(|e| format!("failed to create {}: {e}", bin_dir.display()))?;
    remove_stale_stages(&releases_dir)
        .map_err(|e| format!("failed to clean stale staging directories: {e}"))?;

    let timestamp = format_utc_timestamp(SystemTime::now())?;
    let full_hash = sha256::hash_file(&opts.bin)
        .map_err(|e| format!("failed to hash {}: {e}", opts.bin.display()))?;
    let short_hash = &full_hash[..12];
    let pid = std::process::id();
    let id = format!("{timestamp}-{short_hash}-{pid}");

    let rel = releases_dir.join(&id);
    let stage = releases_dir.join(format!(".stage-{id}"));
    if fs::symlink_metadata(&rel).is_ok() {
        return Err(format!("{} already exists", rel.display()));
    }

    let mut guard = RollbackGuard {
        prefix: opts.prefix.clone(),
        prev,
        id: id.clone(),
        rel: rel.clone(),
        stage: stage.clone(),
        bin_link_made,
        rel_made: false,
        switched: false,
        committed: false,
    };

    install_dir(&stage.join("bin"), 0o755)
        .map_err(|e| format!("failed to create stage/bin: {e}"))?;
    let staged_bin = stage.join("bin").join("dev");
    build_web::install_file(&opts.bin, &staged_bin, 0o755)
        .map_err(|e| format!("failed to install binary into stage: {e}"))?;
    check_mode(&staged_bin)?;

    let web_dest = stage.join("share").join("scarlett").join("studio");
    build_web::run(&BuildWebOptions {
        repo_root: opts.repo_root.clone(),
        dest_dir: Some(web_dest),
    })?;

    chmod_stage_tree(&stage).map_err(|e| format!("failed to set stage permissions: {e}"))?;
    #[cfg(unix)]
    fs::set_permissions(&staged_bin, fs::Permissions::from_mode(0o755))
        .map_err(|e| format!("failed to chmod staged binary: {e}"))?;

    fs::rename(&stage, &rel)
        .map_err(|e| format!("failed to move stage to {}: {e}", rel.display()))?;
    guard.rel_made = true;

    let current_new = opts.prefix.join("current.new");
    atomic_symlink(&format!("releases/{id}"), &current_new, &current_path)
        .map_err(|e| format!("failed to switch current symlink: {e}"))?;
    guard.switched = true;

    if bin_link_made {
        #[cfg(unix)]
        symlink("../current/bin/dev", &bin_dev_path)
            .map_err(|e| format!("failed to create {}: {e}", bin_dev_path.display()))?;
    }

    check_mode(&bin_dev_path)?;
    guard.committed = true;
    println!("packaged {} (release {id})", bin_dev_path.display());
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn validates_release_targets() {
        assert!(is_valid_release_target(
            "releases/20261214T221459Z-0123456789ab"
        ));
        assert!(is_valid_release_target(
            "releases/20261214T221459Z-0123456789ab-4219"
        ));
        assert!(!is_valid_release_target(
            "releases/20261214T221459Z-0123456789AB-1"
        ));
        assert!(!is_valid_release_target(
            "../releases/20261214T221459Z-0123456789ab"
        ));
        assert!(!is_valid_release_target(
            "releases/20261214T221459Z-0123456789ab-"
        ));
        assert!(!is_valid_release_target("releases/bad"));
    }

    #[test]
    fn release_timestamp_respects_release_id_year_width() {
        let last = UNIX_EPOCH + Duration::from_secs(253_402_300_799);
        assert_eq!(
            format_utc_timestamp(last).ok().as_deref(),
            Some("99991231T235959Z")
        );
        assert!(is_valid_release_target(
            "releases/99991231T235959Z-0123456789ab-1"
        ));
        assert!(format_utc_timestamp(last + Duration::from_secs(1)).is_err());
    }

    #[test]
    fn formats_utc_timestamps_accurately() {
        assert_eq!(
            format_utc_timestamp(UNIX_EPOCH).ok().as_deref(),
            Some("19700101T000000Z")
        );
        let y2k_leap = UNIX_EPOCH + Duration::from_secs(951_868_799);
        assert_eq!(
            format_utc_timestamp(y2k_leap).ok().as_deref(),
            Some("20000229T235959Z")
        );
        let y2024_leap = UNIX_EPOCH + Duration::from_secs(1_709_210_096);
        assert_eq!(
            format_utc_timestamp(y2024_leap).ok().as_deref(),
            Some("20240229T123456Z")
        );
    }

    #[test]
    fn parses_cli_flags_and_reports_errors() {
        let missing = parse_args("package-native", &[]);
        assert_eq!(missing.err().as_deref(), Some("--prefix is required"));

        let unknown = parse_args("package-native", &["--bogus".to_owned()]);
        assert_eq!(unknown.err().as_deref(), Some("unknown argument: --bogus"));

        let parsed = parse_args(
            "package-native",
            &[
                "--prefix".to_owned(),
                "/tmp/pfx".to_owned(),
                "--bin".to_owned(),
                "/tmp/dev".to_owned(),
            ],
        );
        assert_eq!(
            parsed.ok().flatten(),
            Some(PackageNativeOptions {
                prefix: PathBuf::from("/tmp/pfx"),
                bin: PathBuf::from("/tmp/dev"),
                repo_root: None,
            })
        );
    }
}
