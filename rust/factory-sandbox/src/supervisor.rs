use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::bwrap::BwrapPlan;
use crate::paths::Scope;
use crate::{JobOutcome, JobSpec, JobStatus, SandboxError, Toolchain};

const BWRAP: &str = "/usr/bin/bwrap";
const PRLIMIT: &str = "/usr/bin/prlimit";
const PKILL: &str = "/usr/bin/pkill";
const CHUNK_SIZE: usize = 8192;
const REAP_ROUNDS: u32 = 100;
const REAP_INTERVAL: Duration = Duration::from_millis(10);

enum Completion {
    Normal(JobStatus, Option<i32>, Vec<u8>, Vec<u8>),
    Killed(JobStatus),
}

pub async fn run(
    spec: JobSpec,
    mut cancel: watch::Receiver<bool>,
) -> Result<JobOutcome, SandboxError> {
    let started = Instant::now();
    let scope = Scope::new(spec.roots.clone())?;
    ensure_present(BWRAP)?;
    crate::bwrap::ensure_isolated_root()?;
    if spec.cpu_seconds.is_some() {
        ensure_present(PRLIMIT)?;
    }
    stage_toolchain(&spec.toolchain, scope.temp())?;
    stage_vendor(scope.worktree(), scope.temp(), spec.staging_limit_bytes)?;
    let plan = BwrapPlan::build(&spec, &scope)?;
    let argv = command_argv(&spec, &plan);
    let Some((program, args)) = argv.split_first() else {
        return Err(SandboxError::Spawn {
            message: String::from("sandbox command is empty"),
        });
    };
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(plan.cwd())
        .process_group(0)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|error| SandboxError::Spawn {
        message: error.to_string(),
    })?;
    let Some(pgid) = child.id() else {
        return Err(SandboxError::Spawn {
            message: String::from("sandbox child has no pid"),
        });
    };
    let total = Arc::new(AtomicUsize::new(0));
    let overflow = Arc::new(AtomicBool::new(false));
    let limit = spec.output_limit_bytes;
    let mut stdout_task = Some(tokio::spawn(pump_stream(
        child.stdout.take(),
        total.clone(),
        overflow.clone(),
        limit,
        pgid,
    )));
    let mut stderr_task = Some(tokio::spawn(pump_stream(
        child.stderr.take(),
        total.clone(),
        overflow.clone(),
        limit,
        pgid,
    )));
    let timeout = tokio::time::sleep(spec.timeout);
    tokio::pin!(timeout);
    let completion = tokio::select! {
        joined = join_readers(&mut stdout_task, &mut stderr_task) => {
            match child.wait().await {
                Ok(waited) => {
                    let exit_code = waited.code();
                    let status = if overflow.load(Ordering::Relaxed) {
                        JobStatus::OutputLimit
                    } else {
                        match exit_code {
                            Some(0) => JobStatus::Succeeded,
                            other => JobStatus::Failed { code: other },
                        }
                    };
                    Completion::Normal(status, exit_code, joined.0, joined.1)
                }
                Err(error) => {
                    return Err(SandboxError::Spawn {
                        message: error.to_string(),
                    })
                }
            }
        }
        _ = timeout.as_mut() => Completion::Killed(JobStatus::TimedOut),
        _ = cancel_watched(&mut cancel) => Completion::Killed(JobStatus::Cancelled),
    };
    let (status, exit_code, stdout, stderr) = match completion {
        Completion::Normal(status, exit_code, stdout, stderr) => {
            (status, exit_code, stdout, stderr)
        }
        Completion::Killed(status) => {
            kill_group(pgid).await;
            let exit_code = match child.wait().await {
                Ok(waited) => waited.code(),
                Err(_) => None,
            };
            let (stdout, stderr) = join_readers(&mut stdout_task, &mut stderr_task).await;
            wait_for_group_reap(pgid, REAP_ROUNDS).await;
            (status, exit_code, stdout, stderr)
        }
    };
    let duration_millis = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    Ok(JobOutcome {
        status,
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
        exit_code,
        duration_millis,
        process_group: Some(pgid),
    })
}

fn ensure_present(program: &str) -> Result<(), SandboxError> {
    let path = PathBuf::from(program);
    match fs::metadata(&path) {
        Ok(_) => Ok(()),
        Err(_) => Err(SandboxError::MissingTool { path }),
    }
}

fn ensure_source(path: &Path) -> Result<(), SandboxError> {
    if !path.is_absolute() {
        return Err(SandboxError::MissingTool {
            path: path.to_path_buf(),
        });
    }
    match fs::metadata(path) {
        Ok(_) => Ok(()),
        Err(_) => Err(SandboxError::MissingTool {
            path: path.to_path_buf(),
        }),
    }
}

fn ensure_file(path: &Path) -> Result<(), SandboxError> {
    match fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => Ok(()),
        _ => Err(SandboxError::MissingTool {
            path: path.to_path_buf(),
        }),
    }
}

fn ensure_dir(path: &Path) -> Result<(), SandboxError> {
    match fs::metadata(path) {
        Ok(metadata) if metadata.is_dir() => Ok(()),
        _ => Err(SandboxError::MissingTool {
            path: path.to_path_buf(),
        }),
    }
}

fn toolchain_root(rustc: &Path) -> Result<PathBuf, SandboxError> {
    match rustc.parent().and_then(Path::parent) {
        Some(root) => Ok(root.to_path_buf()),
        None => Err(SandboxError::MissingTool {
            path: rustc.to_path_buf(),
        }),
    }
}

fn matching_libs(
    root: &Path,
    predicate: impl Fn(&str) -> bool,
) -> Result<Vec<PathBuf>, SandboxError> {
    let lib_dir = root.join("lib");
    let entries = match fs::read_dir(&lib_dir) {
        Ok(entries) => entries,
        Err(_) => {
            return Err(SandboxError::MissingTool { path: lib_dir });
        }
    };
    let libs: Vec<PathBuf> = entries
        .flatten()
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            predicate(&name)
        })
        .map(|entry| entry.path())
        .collect();
    if libs.is_empty() {
        return Err(SandboxError::MissingTool { path: lib_dir });
    }
    Ok(libs)
}

fn create_dir_all(path: &Path) -> Result<(), SandboxError> {
    match fs::create_dir_all(path) {
        Ok(_) => Ok(()),
        Err(error) => Err(SandboxError::Spawn {
            message: format!("staging {}: {error}", path.display()),
        }),
    }
}

const TOOLCHAIN_STAGE_LIMIT_BYTES: u64 = 2_147_483_648;
const STAGING_DEPTH_LIMIT: usize = 128;

#[derive(Clone, Copy)]
enum Symlinks {
    Reject,
    Recreate,
}

struct StageBudget {
    used: u64,
    limit: u64,
}

impl StageBudget {
    fn new(limit: u64) -> Self {
        Self { used: 0, limit }
    }

    fn charge(&mut self, path: &Path, bytes: u64) -> Result<(), SandboxError> {
        self.used = self.used.saturating_add(bytes);
        if self.used > self.limit {
            return Err(SandboxError::Staging {
                message: format!(
                    "staging {} exceeds the {}-byte limit",
                    path.display(),
                    self.limit
                ),
            });
        }
        Ok(())
    }
}

fn staging_error(source: &Path, error: std::io::Error) -> SandboxError {
    SandboxError::Staging {
        message: format!("staging {}: {error}", source.display()),
    }
}

fn copy_entry(
    source: &Path,
    dest: &Path,
    symlinks: Symlinks,
    budget: &mut StageBudget,
    depth: usize,
) -> Result<(), SandboxError> {
    if depth > STAGING_DEPTH_LIMIT {
        return Err(SandboxError::Staging {
            message: format!("staging {} exceeds the depth limit", source.display()),
        });
    }
    let metadata = fs::symlink_metadata(source).map_err(|error| staging_error(source, error))?;
    let file_type = metadata.file_type();
    if file_type.is_symlink() {
        match symlinks {
            Symlinks::Reject => {
                return Err(SandboxError::Staging {
                    message: format!(
                        "staging {}: symlink entries are not admitted",
                        source.display()
                    ),
                });
            }
            Symlinks::Recreate => {
                let target = fs::read_link(source).map_err(|error| staging_error(source, error))?;
                let _ = fs::remove_file(dest);
                std::os::unix::fs::symlink(target, dest)
                    .map_err(|error| staging_error(source, error))?;
            }
        }
    } else if file_type.is_dir() {
        fs::create_dir_all(dest).map_err(|error| staging_error(source, error))?;
        let _ = fs::set_permissions(dest, metadata.permissions());
        let children: Vec<PathBuf> = fs::read_dir(source)
            .map_err(|error| staging_error(source, error))?
            .flatten()
            .map(|entry| entry.path())
            .collect();
        children.into_iter().try_for_each(|child| {
            let name = match child.file_name() {
                Some(name) => name,
                None => return Ok(()),
            };
            copy_entry(&child, &dest.join(name), symlinks, budget, depth + 1)
        })?;
    } else {
        budget.charge(source, metadata.len())?;
        let _ = fs::remove_file(dest);
        fs::copy(source, dest).map_err(|error| staging_error(source, error))?;
        fs::set_permissions(dest, metadata.permissions())
            .map_err(|error| staging_error(source, error))?;
    }
    Ok(())
}

fn lock_packages(lock: &str) -> Vec<String> {
    let mut packages: Vec<String> = Vec::new();
    let mut name: Option<String> = None;
    let mut version: Option<String> = None;
    let mut registry = false;
    let flush = |name: &mut Option<String>,
                 version: &mut Option<String>,
                 registry: &mut bool,
                 packages: &mut Vec<String>| {
        if *registry
            && let (Some(name), Some(version)) = (name.take(), version.take())
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
            && version
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.' || c == '+')
        {
            packages.push(format!("{name}-{version}"));
        }
        *name = None;
        *version = None;
        *registry = false;
    };
    for line in lock.lines() {
        let line = line.trim();
        if line == "[[package]]" {
            flush(&mut name, &mut version, &mut registry, &mut packages);
        } else if let Some(value) = line.strip_prefix("name = ") {
            name = value
                .strip_prefix('"')
                .and_then(|value| value.strip_suffix('"'))
                .map(str::to_owned);
        } else if let Some(value) = line.strip_prefix("version = ") {
            version = value
                .strip_prefix('"')
                .and_then(|value| value.strip_suffix('"'))
                .map(str::to_owned);
        } else if let Some(value) = line.strip_prefix("source = ") {
            let value = value
                .strip_prefix('"')
                .and_then(|value| value.strip_suffix('"'))
                .unwrap_or(value);
            registry = value.starts_with("registry+");
        }
    }
    flush(&mut name, &mut version, &mut registry, &mut packages);
    packages.sort();
    packages.dedup();
    packages
}

fn stage_vendor(worktree: &Path, temp: &Path, limit: u64) -> Result<(), SandboxError> {
    let source = std::env::var_os("SCARLETT_CARGO_VENDOR").filter(|value| !value.is_empty());
    stage_vendor_from(source.as_deref().map(Path::new), worktree, temp, limit)
}

fn stage_vendor_from(
    source: Option<&Path>,
    worktree: &Path,
    temp: &Path,
    limit: u64,
) -> Result<(), SandboxError> {
    let vendor = temp.join("vendor");
    let lock = match fs::read_to_string(worktree.join("Cargo.lock")) {
        Ok(lock) => lock,
        Err(_) => return Ok(()),
    };
    let packages = lock_packages(&lock);
    if packages.is_empty() {
        return Ok(());
    }
    let Some(source) = source else {
        return Ok(());
    };
    let source = canonical_dir(source)?;
    create_dir_all(&vendor)?;
    let mut budget = StageBudget::new(limit);
    packages.into_iter().try_for_each(|package| {
        let entry = source.join(&package);
        if entry.is_dir() {
            copy_entry(
                &entry,
                &vendor.join(&package),
                Symlinks::Reject,
                &mut budget,
                0,
            )
        } else {
            Err(SandboxError::Staging {
                message: format!("vendor is missing {package}"),
            })
        }
    })?;
    let directory = vendor.to_string_lossy();
    if directory.contains('"') || directory.contains('\\') || directory.contains('\n') {
        return Err(SandboxError::Staging {
            message: format!("vendor path is not TOML-safe: {directory}"),
        });
    }
    let cargo_home = temp.join("cargo");
    create_dir_all(&cargo_home)?;
    let config = format!(
        "[source.crates-io]\nreplace-with = \"vendored-sources\"\n\n[source.vendored-sources]\ndirectory = \"{directory}\"\n"
    );
    fs::write(cargo_home.join("config.toml"), config).map_err(|error| SandboxError::Staging {
        message: format!("vendor config: {error}"),
    })
}

fn canonical_dir(path: &Path) -> Result<PathBuf, SandboxError> {
    let resolved = path.canonicalize().map_err(|_| SandboxError::PathEscape {
        path: path.to_path_buf(),
    })?;
    if !resolved.is_dir() {
        return Err(SandboxError::PathEscape {
            path: path.to_path_buf(),
        });
    }
    Ok(resolved)
}

fn stage_toolchain(toolchain: &Toolchain, temp: &Path) -> Result<(), SandboxError> {
    ensure_source(&toolchain.cargo)?;
    ensure_source(&toolchain.rustc)?;
    let root = toolchain_root(&toolchain.rustc)?;
    let bin_cargo = root.join("bin").join("cargo");
    let bin_rustc = root.join("bin").join("rustc");
    ensure_file(&bin_cargo)?;
    ensure_file(&bin_rustc)?;
    let driver_libs = matching_libs(&root, |name| {
        name.starts_with("librustc_driver-") && name.ends_with(".so")
    })?;
    let llvm_libs = matching_libs(&root, |name| {
        name.starts_with("libLLVM") && name.contains(".so")
    })?;
    let rustlib = root.join("lib").join("rustlib");
    ensure_dir(&rustlib)?;
    let staged_root = temp.join("toolchain");
    let staged_bin = staged_root.join("bin");
    let staged_lib = staged_root.join("lib");
    create_dir_all(&staged_bin)?;
    create_dir_all(&staged_lib)?;
    let mut budget = StageBudget::new(TOOLCHAIN_STAGE_LIMIT_BYTES);
    copy_entry(
        &bin_cargo,
        &staged_bin.join("cargo"),
        Symlinks::Recreate,
        &mut budget,
        0,
    )?;
    copy_entry(
        &bin_rustc,
        &staged_bin.join("rustc"),
        Symlinks::Recreate,
        &mut budget,
        0,
    )?;
    driver_libs
        .into_iter()
        .chain(llvm_libs)
        .try_for_each(|lib| {
            let name = match lib.file_name() {
                Some(name) => name,
                None => return Ok(()),
            };
            copy_entry(
                &lib,
                &staged_lib.join(name),
                Symlinks::Recreate,
                &mut budget,
                0,
            )
        })?;
    copy_entry(
        &rustlib,
        &staged_lib.join("rustlib"),
        Symlinks::Recreate,
        &mut budget,
        0,
    )
}

fn command_argv(spec: &JobSpec, plan: &BwrapPlan) -> Vec<OsString> {
    let mut argv: Vec<OsString> = Vec::new();
    if let Some(cpu) = spec.cpu_seconds {
        argv.push(OsString::from(PRLIMIT));
        argv.push(OsString::from(format!("--cpu={cpu}")));
        argv.push(OsString::from("--"));
    }
    argv.extend_from_slice(plan.argv());
    argv
}

async fn pump_stream<S>(
    stream: Option<S>,
    total: Arc<AtomicUsize>,
    overflow: Arc<AtomicBool>,
    limit: usize,
    pgid: u32,
) -> Vec<u8>
where
    S: AsyncRead + Unpin + Send + 'static,
{
    let mut buffer: Vec<u8> = Vec::new();
    if let Some(mut stream) = stream {
        pump_until_eof(&mut stream, &mut buffer, &total, &overflow, limit, pgid).await;
    }
    buffer
}

async fn pump_until_eof(
    stream: &mut (impl AsyncRead + Unpin),
    buffer: &mut Vec<u8>,
    total: &Arc<AtomicUsize>,
    overflow: &Arc<AtomicBool>,
    limit: usize,
    pgid: u32,
) {
    let mut chunk = [0_u8; CHUNK_SIZE];
    loop {
        match stream.read(&mut chunk).await {
            Ok(0) => return,
            Ok(bytes_read) => {
                let seen = total.fetch_add(bytes_read, Ordering::Relaxed) + bytes_read;
                if seen > limit && !overflow.swap(true, Ordering::Relaxed) {
                    kill_group(pgid).await;
                }
                let room = limit.saturating_sub(buffer.len());
                let room = room.min(bytes_read);
                buffer.extend_from_slice(&chunk[..room]);
            }
            Err(_) => return,
        }
    }
}

async fn join_readers(
    stdout_task: &mut Option<JoinHandle<Vec<u8>>>,
    stderr_task: &mut Option<JoinHandle<Vec<u8>>>,
) -> (Vec<u8>, Vec<u8>) {
    let stdout = match stdout_task.take() {
        Some(task) => task.await.unwrap_or_default(),
        None => Vec::new(),
    };
    let stderr = match stderr_task.take() {
        Some(task) => task.await.unwrap_or_default(),
        None => Vec::new(),
    };
    (stdout, stderr)
}

async fn cancel_watched(cancel: &mut watch::Receiver<bool>) -> bool {
    loop {
        match cancel.changed().await {
            Ok(()) => {
                if *cancel.borrow() {
                    return true;
                }
            }
            Err(_) => return core::future::pending::<bool>().await,
        }
    }
}

async fn kill_group(pgid: u32) {
    let _ = Command::new(PKILL)
        .arg("-KILL")
        .arg("-g")
        .arg(pgid.to_string())
        .status()
        .await;
}

async fn wait_for_group_reap(pgid: u32, rounds_left: u32) {
    let mut rounds = rounds_left;
    while rounds > 0 {
        if !group_has_member(pgid) {
            return;
        }
        tokio::time::sleep(REAP_INTERVAL).await;
        rounds -= 1;
    }
}

fn group_has_member(pgid: u32) -> bool {
    match fs::read_dir("/proc") {
        Ok(entries) => entries.flatten().any(|entry| stat_in_group(&entry, pgid)),
        Err(_) => false,
    }
}

fn stat_in_group(entry: &fs::DirEntry, pgid: u32) -> bool {
    let path = entry.path();
    let stat = match fs::read_to_string(&path) {
        Ok(stat) => stat,
        Err(_) => return false,
    };
    let close = match stat.rfind(')') {
        Some(close) => close,
        None => return false,
    };
    let pgrp_field = stat[close + 1..].split_whitespace().nth(2);
    pgrp_field.and_then(|value| value.parse::<u32>().ok()) == Some(pgid)
}

#[cfg(test)]
mod tests {
    use std::error::Error;
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::Path;

    use tempfile::TempDir;

    use super::{lock_packages, stage_vendor_from};
    use crate::SandboxError;

    fn vendor_fixture() -> Result<(TempDir, TempDir), Box<dyn Error>> {
        let worktree = TempDir::new()?;
        let temp = TempDir::new()?;
        fs::write(
            worktree.path().join("Cargo.lock"),
            "version = 4\n\n[[package]]\nname = \"alpha\"\nversion = \"1.0.0\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n\n[[package]]\nname = \"gitcrate\"\nversion = \"0.2.0\"\nsource = \"git+https://example.invalid/repo#abc\"\n",
        )?;
        Ok((worktree, temp))
    }

    fn package_dir(source: &Path, name: &str) -> Result<(), Box<dyn Error>> {
        let dir = source.join(name);
        fs::create_dir_all(&dir)?;
        fs::write(dir.join("Cargo.toml"), "[package]\n")?;
        Ok(())
    }

    #[test]
    fn lock_packages_excludes_git_but_keeps_registry_lookalikes_out() {
        let lock = "[[package]]\nname = \"lookalike\"\nversion = \"1.0.0\"\nsource = \"git+https://example.invalid/registry+x#abc\"\n";
        assert!(lock_packages(lock).is_empty());
    }

    #[test]
    fn staging_rejects_vendor_symlinks() -> Result<(), Box<dyn Error>> {
        let (worktree, temp) = vendor_fixture()?;
        let source = TempDir::new()?;
        package_dir(source.path(), "alpha-1.0.0")?;
        symlink("/etc/passwd", source.path().join("alpha-1.0.0/trap"))?;
        let result = stage_vendor_from(
            Some(source.path()),
            worktree.path(),
            temp.path(),
            crate::DEFAULT_STAGING_LIMIT_BYTES,
        );
        assert!(
            matches!(result, Err(SandboxError::Staging { .. })),
            "{result:?}"
        );
        Ok(())
    }

    #[test]
    fn staging_refuses_a_package_over_the_budget() -> Result<(), Box<dyn Error>> {
        let (worktree, temp) = vendor_fixture()?;
        let source = TempDir::new()?;
        package_dir(source.path(), "alpha-1.0.0")?;
        fs::write(source.path().join("alpha-1.0.0/blob"), vec![0_u8; 4096])?;
        let result = stage_vendor_from(Some(source.path()), worktree.path(), temp.path(), 1024);
        assert!(
            matches!(result, Err(SandboxError::Staging { .. })),
            "{result:?}"
        );
        Ok(())
    }

    #[test]
    fn staging_copies_only_registry_packages() -> Result<(), Box<dyn Error>> {
        let (worktree, temp) = vendor_fixture()?;
        let source = TempDir::new()?;
        package_dir(source.path(), "alpha-1.0.0")?;
        package_dir(source.path(), "gitcrate-0.2.0")?;
        stage_vendor_from(
            Some(source.path()),
            worktree.path(),
            temp.path(),
            crate::DEFAULT_STAGING_LIMIT_BYTES,
        )?;
        assert!(temp.path().join("vendor/alpha-1.0.0").is_dir());
        assert!(!temp.path().join("vendor/gitcrate-0.2.0").exists());
        Ok(())
    }

    #[test]
    fn staging_requires_every_registry_package() -> Result<(), Box<dyn Error>> {
        let (worktree, temp) = vendor_fixture()?;
        let source = TempDir::new()?;
        let result = stage_vendor_from(
            Some(source.path()),
            worktree.path(),
            temp.path(),
            crate::DEFAULT_STAGING_LIMIT_BYTES,
        );
        assert!(
            matches!(result, Err(SandboxError::Staging { .. })),
            "{result:?}"
        );
        Ok(())
    }

    #[test]
    fn lock_packages_keeps_only_registry_entries() {
        let lock = "version = 4\n\n[[package]]\nname = \"zeta\"\nversion = \"1.2.3\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\nchecksum = \"00\"\n\n[[package]]\nname = \"local\"\nversion = \"0.1.0\"\n\n[[package]]\nname = \"gitcrate\"\nversion = \"0.2.0\"\nsource = \"git+https://example.invalid/repo#abc\"\n\n[[package]]\nname = \"alpha\"\nversion = \"4.5.6\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n\n[[package]]\nname = \"wasi\"\nversion = \"0.11.1+wasi-snapshot-preview1\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n";
        assert_eq!(
            lock_packages(lock),
            vec![
                String::from("alpha-4.5.6"),
                String::from("wasi-0.11.1+wasi-snapshot-preview1"),
                String::from("zeta-1.2.3")
            ]
        );
    }

    #[test]
    fn lock_packages_rejects_unsafe_names() {
        let lock = "[[package]]\nname = \"../escape\"\nversion = \"1.0.0\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n";
        assert!(lock_packages(lock).is_empty());
    }
}
