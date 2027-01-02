use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use rustix::fs::{self as rustix_fs, FileType, FlockOperation, Mode, OFlags, ResolveFlags};
use rustix::process::{Pid, Signal, kill_process};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::fleet_pressure::own_oom_kills;
use crate::sandbox::bwrap::BwrapPlan;
use crate::sandbox::compiler_image::{
    CompilerImageStore, PinnedToolchain, snapshot_workspace, toolchain_root,
};
use crate::sandbox::paths::Scope;
use crate::sandbox::vendor::LockedSources;
use crate::sandbox::{
    FetchCancellation, JobOutcome, JobSpec, JobStatus, ResourceLimits, SandboxError, Toolchain,
};

const JOB_SLOT_LIMIT: usize = 4;
const JOB_SLOT_POLL: Duration = Duration::from_millis(10);
const JOB_SLOT_DIRECTORY_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC);
const JOB_SLOT_NO_SYMLINKS: ResolveFlags = ResolveFlags::BENEATH.union(ResolveFlags::NO_SYMLINKS);

static JOB_SLOTS: LazyLock<Result<SlotPool, SandboxError>> =
    LazyLock::new(|| SlotPool::open_default(JOB_SLOT_LIMIT));

struct SlotPool {
    directory: fs::File,
    limit: usize,
}

#[derive(Debug)]
struct SlotGuard {
    file: fs::File,
    _index: usize,
}

impl Drop for SlotGuard {
    fn drop(&mut self) {
        // A child being spawned holds a copy of the descriptor until it execs,
        // so closing ours alone can leave the slot taken. Closing still releases
        // it if the unlock fails.
        let _ = rustix_fs::flock(&self.file, FlockOperation::Unlock);
    }
}

impl SlotPool {
    fn open_default(limit: usize) -> Result<Self, SandboxError> {
        if limit == 0 {
            return Err(SandboxError::Spawn {
                message: "sandbox slot limit must be positive".into(),
            });
        }
        let temp =
            rustix_fs::open("/tmp", JOB_SLOT_DIRECTORY_FLAGS, Mode::empty()).map_err(slot_error)?;
        let name = format!(
            ".scarlett-sandbox-job-slots-{}",
            rustix::process::geteuid().as_raw()
        );
        match rustix_fs::mkdirat(&temp, name.as_str(), Mode::from_bits_retain(0o700)) {
            Ok(()) | Err(rustix::io::Errno::EXIST) => (),
            Err(error) => return Err(slot_error(error)),
        }
        let directory = rustix_fs::openat2(
            &temp,
            name.as_str(),
            JOB_SLOT_DIRECTORY_FLAGS | OFlags::NOFOLLOW,
            Mode::empty(),
            JOB_SLOT_NO_SYMLINKS,
        )
        .map_err(slot_error)?;
        let directory = Self::verified_directory(directory)?;
        Ok(Self { directory, limit })
    }

    fn open(path: &Path, limit: usize) -> Result<Self, SandboxError> {
        if limit == 0 {
            return Err(SandboxError::Spawn {
                message: "sandbox slot limit must be positive".into(),
            });
        }
        let directory = rustix_fs::open(
            path,
            JOB_SLOT_DIRECTORY_FLAGS | OFlags::NOFOLLOW,
            Mode::empty(),
        )
        .map_err(slot_error)?;
        let directory = Self::verified_directory(directory)?;
        Ok(Self { directory, limit })
    }

    fn verified_directory(directory: rustix::fd::OwnedFd) -> Result<fs::File, SandboxError> {
        let stat = rustix_fs::fstat(&directory).map_err(slot_error)?;
        if stat.st_uid != rustix::process::geteuid().as_raw()
            || stat.st_mode & 0o077 != 0
            || FileType::from_raw_mode(stat.st_mode) != FileType::Directory
        {
            return Err(SandboxError::Spawn {
                message: "sandbox slot directory is unsafe".into(),
            });
        }
        Ok(fs::File::from(directory))
    }

    fn try_acquire(&self) -> Result<Option<SlotGuard>, SandboxError> {
        for index in 0..self.limit {
            let name = format!("slot-{index}.lock");
            let descriptor = rustix_fs::openat2(
                &self.directory,
                name.as_str(),
                OFlags::RDWR.union(OFlags::CREATE).union(OFlags::CLOEXEC),
                Mode::from_bits_retain(0o600),
                JOB_SLOT_NO_SYMLINKS,
            )
            .map_err(slot_error)?;
            let stat = rustix_fs::fstat(&descriptor).map_err(slot_error)?;
            if stat.st_uid != rustix::process::geteuid().as_raw()
                || stat.st_mode & 0o077 != 0
                || FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile
            {
                return Err(SandboxError::Spawn {
                    message: "sandbox slot file is unsafe".into(),
                });
            }
            match rustix_fs::flock(&descriptor, FlockOperation::NonBlockingLockExclusive) {
                Ok(()) => {
                    return Ok(Some(SlotGuard {
                        file: fs::File::from(descriptor),
                        _index: index,
                    }));
                }
                Err(rustix::io::Errno::WOULDBLOCK | rustix::io::Errno::INTR) => continue,
                Err(error) => return Err(slot_error(error)),
            }
        }
        Ok(None)
    }
}

fn slot_error(error: rustix::io::Errno) -> SandboxError {
    SandboxError::Spawn {
        message: format!("sandbox slot admission failed: {error}"),
    }
}

async fn admit_slots(
    slots: &SlotPool,
    cancel: &mut watch::Receiver<bool>,
) -> Result<Option<SlotGuard>, SandboxError> {
    loop {
        if *cancel.borrow() {
            return Ok(None);
        }
        if let Some(slot) = slots.try_acquire()? {
            return Ok(Some(slot));
        }
        tokio::select! {
            biased;
            _ = cancel_watched(cancel) => return Ok(None),
            _ = tokio::time::sleep(JOB_SLOT_POLL) => {}
        }
    }
}

const CHUNK_SIZE: usize = 8192;
const REAP_ROUNDS: u32 = 100;
const REAP_INTERVAL: Duration = Duration::from_millis(10);
const RESWEEP_ROUNDS: u32 = 3;
const RESWEEP_INTERVAL: Duration = Duration::from_millis(150);
const STOP_ROUNDS: u32 = 100;
const STOP_INTERVAL: Duration = Duration::from_millis(1);
const MONITOR_EXIT_ROUNDS: u32 = 50;
const TASK_CHECK_INTERVAL: Duration = Duration::from_millis(250);
const DRAIN_READ_BUDGET: Duration = Duration::from_millis(500);
const OLDER_TOOLCHAIN_STAGING_ENV: &str = "SCARLETT_LEGACY_TOOLCHAIN_STAGING";

enum JobToolchain {
    Cached {
        store: CompilerImageStore,
        pinned: PinnedToolchain,
    },
    OlderData(PathBuf),
}

fn parse_older_staging_selection(value: Option<&OsStr>) -> Result<bool, SandboxError> {
    match value {
        None => Ok(false),
        Some(value) => match value.to_str() {
            Some("0") => Ok(false),
            Some("1") => Ok(true),
            _ => Err(SandboxError::Staging {
                message: format!("{OLDER_TOOLCHAIN_STAGING_ENV} must be 0 or 1"),
            }),
        },
    }
}

fn prepare_job_toolchain(
    toolchain: &Toolchain,
    job_root: &Path,
    store: Option<CompilerImageStore>,
) -> Result<JobToolchain, SandboxError> {
    let Some(store) = store else {
        let staged = job_root.join("toolchain");
        stage_toolchain_to(toolchain, &staged)?;
        return Ok(JobToolchain::OlderData(staged));
    };
    let pinned = store.prepare_toolchain_pinned(toolchain, |destination| {
        stage_toolchain_to(toolchain, destination)
    })?;
    Ok(JobToolchain::Cached { store, pinned })
}

fn select_job_toolchain(
    spec: &JobSpec,
    job_root: &Path,
    older_selection: Option<&OsStr>,
    image_store: impl FnOnce() -> Result<CompilerImageStore, SandboxError>,
) -> Result<JobToolchain, SandboxError> {
    let older_data = parse_older_staging_selection(older_selection)?;
    let store = if older_data {
        None
    } else {
        Some(image_store()?)
    };
    prepare_job_toolchain(&spec.toolchain, job_root, store)
}

enum Completion {
    Normal(JobStatus, Option<i32>, Vec<u8>, Vec<u8>),
    Killed(JobStatus),
    WaitFailed(String),
}

/// Outcome for a job cancelled before its child was spawned: no process
/// group exists, so `process_group` stays `None` to mark "never started".
fn cancelled_outcome(started: Instant) -> JobOutcome {
    JobOutcome {
        status: JobStatus::Cancelled,
        stdout: String::new(),
        stderr: String::new(),
        exit_code: None,
        duration_millis: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        process_group: None,
    }
}

fn spawn_if_active(
    command: &mut tokio::process::Command,
    cancel: &watch::Receiver<bool>,
) -> Result<Option<tokio::process::Child>, SandboxError> {
    // Serialize the spawn decision with watch::Sender::send, not just its initial read.
    let cancelled = cancel.borrow();
    if *cancelled {
        return Ok(None);
    }
    command
        .spawn()
        .map(Some)
        .map_err(|error| SandboxError::Spawn {
            message: error.to_string(),
        })
}

pub async fn run(spec: JobSpec, cancel: watch::Receiver<bool>) -> Result<JobOutcome, SandboxError> {
    run_with_toolchain_store(
        spec,
        cancel,
        std::env::var_os(OLDER_TOOLCHAIN_STAGING_ENV).as_deref(),
        CompilerImageStore::from_environment,
        None,
    )
    .await
}

pub struct SourceMutation {
    pub file: std::path::PathBuf,
    pub original: String,
    pub replacement: String,
}

pub async fn run_mutated_test(
    spec: JobSpec,
    cancel: watch::Receiver<bool>,
    mutation: SourceMutation,
) -> Result<JobOutcome, SandboxError> {
    if !matches!(
        spec.request,
        crate::sandbox::JobRequest::ExactCargoTest { .. }
    ) {
        return Err(SandboxError::Staging {
            message: "mutation requires an exact Cargo test".into(),
        });
    }
    run_with_toolchain_store(
        spec,
        cancel,
        std::env::var_os(OLDER_TOOLCHAIN_STAGING_ENV).as_deref(),
        CompilerImageStore::from_environment,
        Some(mutation),
    )
    .await
}

fn apply_source_mutation(workspace: &Path, mutation: SourceMutation) -> Result<(), SandboxError> {
    let path = workspace.join(&mutation.file);
    let resolved = path
        .canonicalize()
        .map_err(|error| staging_error(&path, error))?;
    if mutation
        .file
        .components()
        .any(|part| !matches!(part, std::path::Component::Normal(_)))
        || resolved != path
        || !resolved.is_file()
    {
        return Err(SandboxError::PathEscape { path });
    }
    let bytes = fs::read(&resolved).map_err(|error| staging_error(&resolved, error))?;
    if bytes != mutation.original.as_bytes() {
        return Err(SandboxError::Staging {
            message: "the mutation source does not match the reviewed head".into(),
        });
    }
    fs::write(&resolved, mutation.replacement).map_err(|error| staging_error(&resolved, error))
}

async fn stage_moon_history(source: &Path, workspace: &Path, base: &str) -> Result<(), SandboxError> {
    if !matches!(base.len(), 40 | 64) || !base.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(SandboxError::Staging { message: "invalid Moon verifier base".into() });
    }
    let git = workspace.join(".git");
    let mut init = moon_git(workspace);
    init.args(["init", "--quiet", "--template=", "--initial-branch=main"]);
    if base.len() == 64 { init.arg("--object-format=sha256"); }
    bounded_git(init, workspace).await?;
    let mut fetch = moon_git(workspace);
    fetch.args(["-c", "core.hooksPath=/dev/null", "fetch", "--quiet", "--no-tags", "--depth=1", "--"])
        .arg(source).arg(base);
    bounded_git(fetch, workspace).await?;
    let mut reset = moon_git(workspace);
    reset.args(["reset", "--mixed", "--quiet", base]);
    bounded_git(reset, &git).await
}

fn moon_git(workspace: &Path) -> tokio::process::Command {
    let mut git = tokio::process::Command::new("/usr/bin/git");
    git.env_clear().env("PATH", "/usr/bin:/bin").env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null").current_dir(workspace).kill_on_drop(true)
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    git
}

async fn bounded_git(mut git: tokio::process::Command, workspace: &Path) -> Result<(), SandboxError> {
    match tokio::time::timeout(Duration::from_secs(30), git.status()).await {
        Ok(Ok(status)) if status.success() => Ok(()),
        Ok(Err(error)) => Err(staging_error(workspace, error)),
        _ => Err(SandboxError::Staging { message: "cannot stage trusted Moon base".into() }),
    }
}

async fn run_with_toolchain_store(
    spec: JobSpec,
    mut cancel: watch::Receiver<bool>,
    older_selection: Option<&OsStr>,
    image_store: impl FnOnce() -> Result<CompilerImageStore, SandboxError> + Send,
    mutation: Option<SourceMutation>,
) -> Result<JobOutcome, SandboxError> {
    let started = Instant::now();
    let slots = JOB_SLOTS.as_ref().map_err(|error| error.clone())?;
    let Some(_slot) = admit_slots(slots, &mut cancel).await? else {
        return Ok(cancelled_outcome(started));
    };
    let configured = Scope::new(spec.roots.clone())?;
    let job = tempfile::Builder::new()
        .prefix("job-")
        .tempdir_in(configured.temp())
        .map_err(|error| staging_error(configured.temp(), error))?;
    let workspace = job.path().join("workspace");
    let source_digest =
        snapshot_workspace(configured.worktree(), &workspace, spec.staging_limit_bytes)?;
    let history = match &spec.request {
        crate::sandbox::JobRequest::MoonCi { executable, base } => {
            ensure_file(executable)?;
            Some(base.as_str())
        }
        crate::sandbox::JobRequest::RustGate { check, .. } => check.base(),
        _ => None,
    };
    if let Some(base) = history {
        tokio::select! {
            biased;
            _ = cancel_watched(&mut cancel) => return Ok(cancelled_outcome(started)),
            result = stage_moon_history(configured.worktree(), &workspace, base) => result?,
        }
    }
    if let Some(mutation) = mutation {
        apply_source_mutation(&workspace, mutation)?;
    }
    // Drain cancel lands between phases instead of after the whole snapshot.
    if *cancel.borrow() {
        return Ok(cancelled_outcome(started));
    }
    if let Some(directory) = spec.directory.as_ref() {
        let source_directory = configured.cargo_directory(directory)?;
        let relative = source_directory
            .strip_prefix(configured.worktree())
            .map_err(|_| SandboxError::PathEscape {
                path: source_directory.clone(),
            })?;
        let snapshot_directory = workspace.join(relative);
        if !snapshot_directory.join("Cargo.toml").is_file()
            || !snapshot_directory.join("Cargo.lock").is_file()
        {
            return Err(SandboxError::Staging {
                message: "workspace changed before its Cargo directory was snapshotted".into(),
            });
        }
    }
    // Only scratch may be mounted writable. Mounting its parent would also
    // expose the source snapshot under a second, writable path.
    let temp_root = job.path().join("scratch");
    fs::create_dir(&temp_root).map_err(|error| staging_error(&temp_root, error))?;
    let mut isolated_roots = spec.roots.clone();
    isolated_roots.worktree = workspace;
    isolated_roots.temp = temp_root.clone();
    let scope = Scope::new(isolated_roots)?;
    let required_tools: &[&str] = match &spec.request {
        crate::sandbox::JobRequest::RustGate { check, .. } => check.tools(),
        crate::sandbox::JobRequest::CargoFmt => &["cargo-fmt", "rustfmt"],
        crate::sandbox::JobRequest::CargoClippy { .. } => &["cargo-clippy", "clippy-driver"],
        _ => &[],
    };
    if !required_tools.is_empty() {
        let bin = toolchain_root(&spec.toolchain)?.join("bin");
        for tool in required_tools {
            ensure_file(&bin.join(tool))?;
        }
    }
    let toolchain = select_job_toolchain(&spec, job.path(), older_selection, image_store)?;
    if *cancel.borrow() {
        return Ok(cancelled_outcome(started));
    }
    crate::sandbox::bwrap::ensure_isolated_root()?;
    let mut cached_spec = spec.clone();
    if let crate::sandbox::JobRequest::Probe(crate::sandbox::Probe::Stat { path }) =
        &mut cached_spec.request
        && path.starts_with(configured.worktree())
    {
        let resolved = configured.validate(path, crate::sandbox::paths::Root::Worktree)?;
        let relative =
            resolved
                .strip_prefix(configured.worktree())
                .map_err(|_| SandboxError::PathEscape {
                    path: resolved.clone(),
                })?;
        *path = scope.worktree().join(relative);
    }
    cached_spec.roots.worktree = scope.worktree().to_path_buf();
    let cargo_directory = match &spec.directory {
        Some(directory) => scope.cargo_directory(directory)?,
        None => scope.worktree().to_path_buf(),
    };
    crate::sandbox::vendor_fetch::fetch_missing(
        &cargo_directory,
        FetchCancellation::Watch(cancel.clone()),
    )
    .await;
    if *cancel.borrow() {
        return Ok(cancelled_outcome(started));
    }
    stage_vendor(&cargo_directory, scope.temp(), spec.staging_limit_bytes)?;
    let plan = match &toolchain {
        JobToolchain::Cached { .. } => {
            BwrapPlan::build_with_pinned_toolchain(&cached_spec, &scope)?
        }
        JobToolchain::OlderData(path) => {
            BwrapPlan::build_with_toolchain(&cached_spec, &scope, path)?
        }
    };
    let vendor = scope.temp().join("vendor");
    let vendor = vendor.is_dir().then_some(vendor.as_path());
    let target_dir = scope.temp().join("target");
    if *cancel.borrow() {
        return Ok(cancelled_outcome(started));
    }
    let mut target_cache = match &toolchain {
        JobToolchain::Cached { store, pinned } => tokio::select! {
            biased;
            _ = cancel_watched(&mut cancel) => return Ok(cancelled_outcome(started)),
            cache = store.prepare_target(
                scope.worktree(), &cargo_directory, source_digest.as_deref(), vendor,
                &pinned.image_key, &spec.request, &target_dir,
            ) => cache?,
        },
        JobToolchain::OlderData(_) => {
            fs::create_dir_all(&target_dir).map_err(|error| staging_error(&target_dir, error))?;
            None
        }
    };
    fs::set_permissions(&target_dir, fs::Permissions::from_mode(0o700))
        .map_err(|error| staging_error(&target_dir, error))?;

    if let crate::sandbox::JobRequest::RustGate { check, .. } = &spec.request {
        use super::rust_gate::RustCheck;
        if matches!(check, RustCheck::Fuzz { .. }) {
            create_dir_all(&target_dir.join("corpus"))?;
        }
        if matches!(check, RustCheck::Audit) {
            ensure_dir(&toolchain_root(&spec.toolchain)?.join("lib/rustlib/advisory-db"))?;
        }
    }
    let mut command = if let Some(cpu) = spec.cpu_seconds {
        ensure_file(Path::new("/usr/bin/prlimit"))?;
        let mut command = tokio::process::Command::new("/usr/bin/prlimit");
        command
            .arg(format!("--cpu={cpu}"))
            .arg("--")
            .args(plan.argv());
        command
    } else {
        let mut command = tokio::process::Command::new("/usr/bin/bwrap");
        command.args(plan.argv().iter().skip(1));
        command
    };
    // The plan's `--ro-bind-fd 0 /toolchain` reads this descriptor from stdin and
    // bwrap closes it after mounting, so the job runs on the directory that was
    // verified even if its cache path was swapped since. Safe Rust can hand a
    // child only fds 0-2; stdin is the one this job never needs.
    let stdin = match &toolchain {
        JobToolchain::Cached { pinned, .. } => Stdio::from(
            pinned
                .try_clone_file()
                .map_err(|error| staging_error(Path::new("/toolchain"), error))?,
        ),
        JobToolchain::OlderData(_) => Stdio::null(),
    };
    command
        .kill_on_drop(true)
        .env_clear()
        .current_dir(&temp_root)
        .process_group(0)
        .stdin(stdin)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let oom_kills_before = own_oom_kills();
    let Some(mut child) = spawn_if_active(&mut command, &cancel)? else {
        return Ok(cancelled_outcome(started));
    };
    let Some(pgid) = child.id() else {
        // Never leave an unattended sandbox child behind on the no-pid path.
        let _ = child.start_kill();
        let _ = child.wait().await;
        return Err(SandboxError::Spawn {
            message: String::from("sandbox child has no pid"),
        });
    };
    let total = Arc::new(AtomicUsize::new(0));
    let overflow = Arc::new(AtomicBool::new(false));
    let limit = spec.output_limit_bytes;
    let stdout_task = crate::background::spawn(pump_stream(
        child.stdout.take(),
        total.clone(),
        overflow.clone(),
        limit,
        pgid,
    ));
    let stderr_task = crate::background::spawn(pump_stream(
        child.stderr.take(),
        total.clone(),
        overflow.clone(),
        limit,
        pgid,
    ));
    let abort = [stdout_task.abort_handle(), stderr_task.abort_handle()];
    let timeout = tokio::time::sleep(spec.timeout);
    let readers = join_readers(stdout_task, stderr_task);
    tokio::pin!(timeout, readers);
    let mut task_check = tokio::time::interval(TASK_CHECK_INTERVAL);
    task_check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut joined = None;
    let completion = {
        let child_wait = child.wait();
        tokio::pin!(child_wait);
        let mut waited = None;
        loop {
            tokio::select! {
                result = &mut child_wait, if waited.is_none() => match result {
                    Ok(status) => waited = Some(status),
                    Err(error) => break Completion::WaitFailed(error.to_string()),
                },
                output = &mut readers, if joined.is_none() => joined = Some(output),
                _ = timeout.as_mut() => break Completion::Killed(JobStatus::TimedOut),
                _ = cancel_watched(&mut cancel) => break Completion::Killed(JobStatus::Cancelled),
                _ = task_check.tick(), if waited.is_none() => {
                    if job_tasks(pgid) >= spec.resources.tasks() {
                        break Completion::Killed(JobStatus::ResourceLimit);
                    }
                }
            }
            if waited.is_some() && joined.is_some() {
                let Some(waited) = waited.take() else {
                    continue;
                };
                let Some(joined) = joined.take() else {
                    continue;
                };
                let exit_code = waited.code();
                let status = if overflow.load(Ordering::Relaxed) {
                    JobStatus::OutputLimit
                } else {
                    match exit_code {
                        Some(0) => JobStatus::Succeeded,
                        other => JobStatus::Failed { code: other },
                    }
                };
                break Completion::Normal(status, exit_code, joined.0, joined.1);
            }
        }
    };
    let finished = match completion {
        Completion::Normal(status, exit_code, stdout, stderr) => {
            if overflow.load(Ordering::Relaxed) {
                // The pumps already killed the tree on overflow; sweep again
                // so a late fork cannot outlive the job.
                let process_groups = terminate_process_tree(pgid).await;
                wait_for_process_groups_reap(&process_groups, REAP_ROUNDS).await;
            }
            Ok((status, exit_code, stdout, stderr))
        }
        Completion::WaitFailed(message) => {
            let process_groups = terminate_process_tree(pgid).await;
            let _ = child.wait().await;
            let _ = drain_readers(&mut readers, &mut joined, abort).await;
            wait_for_process_groups_reap(&process_groups, REAP_ROUNDS).await;
            Err(SandboxError::Spawn { message })
        }
        Completion::Killed(status) => {
            let process_groups = terminate_process_tree(pgid).await;
            let exit_code = match child.wait().await {
                Ok(waited) => waited.code(),
                Err(_) => None,
            };
            let (stdout, stderr) = drain_readers(&mut readers, &mut joined, abort).await;
            wait_for_process_groups_reap(&process_groups, REAP_ROUNDS).await;
            Ok((status, exit_code, stdout, stderr))
        }
    };
    if let JobToolchain::Cached { store, pinned } = toolchain {
        tokio::task::spawn_blocking(move || store.verify_completed_toolchain(&pinned))
            .await
            .map_err(|error| SandboxError::Staging {
                message: error.to_string(),
            })??;
    }
    let (status, exit_code, stdout, mut stderr) = finished?;
    let (status, note) = match status {
        JobStatus::ResourceLimit => (
            status,
            Some(format!(
                "sandbox: the job was stopped at its limit of {} processes and threads",
                spec.resources.tasks()
            )),
        ),
        JobStatus::Failed { .. } if was_sigkilled(exit_code, &stdout, &stderr) => {
            sigkill_verdict(status, oom_kills_before, own_oom_kills())
        }
        JobStatus::Failed { .. } => {
            let note = limit_note(&spec.resources, &stdout, &stderr);
            (status, note)
        }
        _ => (status, None),
    };
    if let Some(note) = note {
        stderr.extend_from_slice(format!("\n{note}\n").as_bytes());
    }
    let duration_millis = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    if let Some(cache) = target_cache.take() {
        cache.publish(status == JobStatus::Succeeded);
    }
    Ok(JobOutcome {
        status,
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
        exit_code,
        duration_millis,
        process_group: Some(pgid),
    })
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
        // The owner keeps access, or a read-only source could be neither filled nor removed.
        let mode = metadata.permissions().mode() | 0o700;
        fs::set_permissions(dest, fs::Permissions::from_mode(mode))
            .map_err(|error| staging_error(source, error))?;
        for entry in fs::read_dir(source).map_err(|error| staging_error(source, error))? {
            let entry = entry.map_err(|error| staging_error(source, error))?;
            copy_entry(
                &entry.path(),
                &dest.join(entry.file_name()),
                symlinks,
                budget,
                depth + 1,
            )?;
        }
    } else if !file_type.is_file() {
        // Copying a FIFO would block until something writes to it.
        return Err(SandboxError::Staging {
            message: format!("staging {}: unsupported file type", source.display()),
        });
    } else {
        budget.charge(source, metadata.len())?;
        let _ = fs::remove_file(dest);
        fs::copy(source, dest).map_err(|error| staging_error(source, error))?;
        fs::set_permissions(dest, metadata.permissions())
            .map_err(|error| staging_error(source, error))?;
    }
    Ok(())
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
    let lock_path = worktree.join("Cargo.lock");
    if lock_path.is_symlink() {
        return Err(SandboxError::PathEscape { path: lock_path });
    }
    let lock = match fs::read_to_string(lock_path) {
        Ok(lock) => lock,
        Err(_) => return Ok(()),
    };
    let sources = LockedSources::parse(&lock);
    let mut packages = sources.directories().peekable();
    if packages.peek().is_none() {
        return Ok(());
    }
    let Some(source) = source else {
        return Ok(());
    };
    let source = canonical_dir(source)?;
    create_dir_all(&vendor)?;
    let mut budget = StageBudget::new(limit);
    packages.try_for_each(|package| {
        let entry = source.join(&package);
        if entry.is_dir() {
            let target = vendor.join(&package);
            if let Some(parent) = target.parent() {
                create_dir_all(parent)?;
            }
            copy_entry(&entry, &target, Symlinks::Reject, &mut budget, 0)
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
    let config = sources.cargo_config(&directory);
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

fn stage_toolchain_to(toolchain: &Toolchain, staged_root: &Path) -> Result<(), SandboxError> {
    let root = toolchain_root(toolchain)?;
    let bin = root.join("bin");
    let driver_libs = matching_libs(root, |name| {
        name.starts_with("librustc_driver-") && name.ends_with(".so")
    })?;
    let llvm_libs = matching_libs(root, |name| {
        name.starts_with("libLLVM") && name.contains(".so")
    })?;
    let rustlib = root.join("lib").join("rustlib");
    ensure_dir(&rustlib)?;
    let staged_bin = staged_root.join("bin");
    let staged_lib = staged_root.join("lib");
    create_dir_all(&staged_bin)?;
    create_dir_all(&staged_lib)?;
    let mut budget = StageBudget::new(TOOLCHAIN_STAGE_LIMIT_BYTES);
    let required = ["cargo", "rustc", "rustdoc"].into_iter().map(|tool| (tool, false));
    let optional = super::rust_gate::OPTIONAL_TOOLS.iter().map(|&tool| (tool, true));
    for (name, optional) in required.chain(optional) {
        let source = bin.join(name);
        if optional && !source.exists() {
            continue;
        }
        ensure_file(&source)?;
        copy_entry(
            &source,
            &staged_bin.join(name),
            Symlinks::Recreate,
            &mut budget,
            0,
        )?;
    }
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
                    let _ = kill_process_tree(pgid).await;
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
    stdout_task: JoinHandle<Vec<u8>>,
    stderr_task: JoinHandle<Vec<u8>>,
) -> (Vec<u8>, Vec<u8>) {
    let (stdout, stderr) = tokio::join!(stdout_task, stderr_task);
    let output = |result: Result<Vec<u8>, tokio::task::JoinError>| match result {
        Ok(bytes) => bytes,
        Err(error) => {
            tracing::warn!(%error, "Sandbox output reader did not finish");
            Vec::new()
        }
    };
    (output(stdout), output(stderr))
}

/// Bound the pipe drain after a kill: a holdout in uninterruptible state
/// would otherwise pin the job slot until the sandbox timeout expires.
async fn drain_readers(
    readers: &mut (impl Future<Output = (Vec<u8>, Vec<u8>)> + Unpin),
    joined: &mut Option<(Vec<u8>, Vec<u8>)>,
    abort: [tokio::task::AbortHandle; 2],
) -> (Vec<u8>, Vec<u8>) {
    if let Some(output) = joined.take() {
        return output;
    }
    match tokio::time::timeout(DRAIN_READ_BUDGET, readers).await {
        Ok(output) => output,
        Err(_) => {
            for handle in abort {
                handle.abort();
            }
            (Vec::new(), Vec::new())
        }
    }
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

async fn pkill_group(pgid: u32) {
    let _ = tokio::process::Command::new("/usr/bin/pkill")
        .arg("-KILL")
        .arg("-g")
        .arg(pgid.to_string())
        .arg(".")
        .status()
        .await;
}

/// Kill the root's children while it is stopped, then let it reap them and exit.
///
/// Until the sandbox init calls setsid it shares the bwrap monitor's process
/// group. Killing that group at once can kill the monitor first, and its dead
/// child then stays a member of the group until PID 1 gets round to reaping it.
/// Stopping the monitor also keeps it from starting a child we did not see.
async fn kill_children_before_root(root_pid: u32) {
    let Some(root) = raw_pid(root_pid) else {
        return;
    };
    let _ = kill_process(root, Signal::STOP);
    for _ in 0..STOP_ROUNDS {
        match process_stat(root_pid) {
            Some(stat) if !matches!(stat.state, b'T' | b't' | b'Z' | b'X') => {
                tokio::time::sleep(STOP_INTERVAL).await;
            }
            _ => break,
        }
    }
    let children: Vec<Pid> = process_table()
        .get(&root_pid)
        .into_iter()
        .flatten()
        .filter_map(|child| raw_pid(child.pid))
        .collect();
    for child in &children {
        let _ = kill_process(*child, Signal::KILL);
    }
    if children.is_empty() {
        return;
    }
    let _ = kill_process(root, Signal::CONT);
    for _ in 0..MONITOR_EXIT_ROUNDS {
        if process_stat(root_pid).is_none_or(|stat| matches!(stat.state, b'Z' | b'X')) {
            return;
        }
        tokio::time::sleep(REAP_INTERVAL).await;
    }
}

fn raw_pid(pid: u32) -> Option<Pid> {
    i32::try_from(pid).ok().and_then(Pid::from_raw)
}

async fn kill_process_tree(root_pid: u32) -> Vec<u32> {
    let process_groups = descendant_process_groups(root_pid);
    kill_children_before_root(root_pid).await;
    for pgid in process_groups.iter().rev().copied() {
        pkill_group(pgid).await;
    }
    process_groups
}

/// Recheck known groups while members are alive, including descendants
/// that moved to separate sessions before the first sweep.
async fn terminate_process_tree(root_pid: u32) -> Vec<u32> {
    let mut groups = kill_process_tree(root_pid).await;
    for _ in 0..RESWEEP_ROUNDS {
        if groups.iter().all(|&pgid| !group_has_live_member(pgid)) {
            break;
        }
        tokio::time::sleep(RESWEEP_INTERVAL).await;
        for pgid in descendant_process_groups(root_pid) {
            if !groups.contains(&pgid) {
                groups.push(pgid);
            }
        }
        for &pgid in groups.iter().rev() {
            if group_has_live_member(pgid) {
                pkill_group(pgid).await;
            }
        }
    }
    groups
}

/// Nothing in the supervisor kills a job that is still reported as failed, so
/// a SIGKILL there came from the kernel or from the job itself.
fn was_sigkilled(exit_code: Option<i32>, stdout: &[u8], stderr: &[u8]) -> bool {
    const SIGKILL_EXIT: i32 = 128 + 9;
    matches!(exit_code, None | Some(SIGKILL_EXIT))
        || [stdout, stderr].into_iter().any(|output| {
            let output = String::from_utf8_lossy(output);
            // Cargo, the standard library and gcc each word it differently.
            [
                "signal: 9, SIGKILL",
                "signal: 9 (SIGKILL)",
                "signal 9 [Killed]",
            ]
            .into_iter()
            .any(|message| output.contains(message))
        })
}

/// The kernel's own counter decides whether a SIGKILL was an out-of-memory
/// kill. Jobs share the service's cgroup, so the counter covers all of them;
/// it is only consulted for a job that also lost a process to SIGKILL.
fn sigkill_verdict(
    failed: JobStatus,
    before: Option<u64>,
    after: Option<u64>,
) -> (JobStatus, Option<String>) {
    match (before, after) {
        (Some(before), Some(after)) if after > before => (
            JobStatus::ResourceLimit,
            Some(String::from(
                "sandbox: the kernel killed a process of this job because the service ran out of memory",
            )),
        ),
        (Some(_), Some(_)) => (
            failed,
            Some(String::from(
                "sandbox: a process of this job was killed by SIGKILL; the kernel recorded no out-of-memory kill",
            )),
        ),
        _ => (
            failed,
            Some(String::from(
                "sandbox: a process of this job was killed by SIGKILL, possibly for lack of memory; the kernel's counter is not readable",
            )),
        ),
    }
}

/// A process that hits a limit only sees a failed call, so name the limits
/// beside the job's own error. This never changes the job's status.
fn limit_note(limits: &ResourceLimits, stdout: &[u8], stderr: &[u8]) -> Option<String> {
    let refused = [stdout, stderr].into_iter().any(|output| {
        let output = String::from_utf8_lossy(output);
        [
            "memory allocation of ",
            "LLVM ERROR: out of memory",
            "Cannot allocate memory",
            "Resource temporarily unavailable",
            "No space left on device",
        ]
        .into_iter()
        .any(|message| output.contains(message))
    });
    refused.then(|| {
        format!(
            "sandbox limits: {} bytes of memory per process, {} processes and threads, {} bytes in /tmp",
            limits.memory_bytes(),
            limits.tasks(),
            limits.tmpfs_bytes()
        )
    })
}

/// Processes and threads of the job below its bwrap monitor. Orphans stay in
/// the job's pid namespace, so they remain descendants and are counted.
fn job_tasks(root_pid: u32) -> u64 {
    let table = process_table();
    let mut pending = vec![root_pid];
    let mut visited = HashSet::from([root_pid]);
    let mut tasks = 0_u64;
    while let Some(parent) = pending.pop() {
        for child in table.get(&parent).into_iter().flatten() {
            if visited.insert(child.pid) {
                pending.push(child.pid);
                tasks = tasks.saturating_add(child.threads.max(1));
            }
        }
    }
    tasks
}

fn descendant_process_groups(root_pid: u32) -> Vec<u32> {
    let table = process_table();
    let mut pending = vec![root_pid];
    let mut visited = HashSet::from([root_pid]);
    let mut groups = vec![root_pid];
    while let Some(parent) = pending.pop() {
        for child in table.get(&parent).into_iter().flatten() {
            if visited.insert(child.pid) {
                pending.push(child.pid);
                if !matches!(child.state, b'Z' | b'X')
                    && child.group != 0
                    && !groups.contains(&child.group)
                {
                    groups.push(child.group);
                }
            }
        }
    }
    groups
}

async fn wait_for_process_groups_reap(groups: &[u32], rounds_left: u32) {
    let mut rounds = rounds_left;
    while rounds > 0 {
        if groups.iter().all(|&pgid| !group_has_live_member(pgid)) {
            return;
        }
        tokio::time::sleep(REAP_INTERVAL).await;
        rounds -= 1;
    }
}

fn group_has_live_member(pgid: u32) -> bool {
    match fs::read_dir("/proc") {
        Ok(entries) => entries.flatten().any(|entry| {
            parse_stat(&entry.path())
                .is_some_and(|stat| stat.group == pgid && !matches!(stat.state, b'Z' | b'X'))
        }),
        Err(_) => false,
    }
}

struct ProcessStat {
    pid: u32,
    state: u8,
    parent: u32,
    group: u32,
    threads: u64,
}

/// Every visible process, keyed by its parent.
fn process_table() -> HashMap<u32, Vec<ProcessStat>> {
    let mut children: HashMap<u32, Vec<ProcessStat>> = HashMap::new();
    if let Ok(entries) = fs::read_dir("/proc") {
        for stat in entries
            .flatten()
            .filter_map(|entry| parse_stat(&entry.path()))
        {
            children.entry(stat.parent).or_default().push(stat);
        }
    }
    children
}

fn process_stat(pid: u32) -> Option<ProcessStat> {
    parse_stat(&Path::new("/proc").join(pid.to_string()))
}

fn parse_stat(process: &Path) -> Option<ProcessStat> {
    let pid = process.file_name()?.to_str()?.parse().ok()?;
    let stat = fs::read_to_string(process.join("stat")).ok()?;
    let close = stat.rfind(')')?;
    let mut fields = stat[close + 1..].split_whitespace();
    let state = fields.next()?.as_bytes().first().copied()?;
    let parent = fields.next()?.parse().ok()?;
    let group = fields.next()?.parse().ok()?;
    // num_threads is field 20 of proc(5) stat; the group just read is field 5.
    let threads = fields.nth(14)?.parse().ok()?;
    Some(ProcessStat {
        pid,
        state,
        parent,
        group,
        threads,
    })
}

#[cfg(test)]
mod tests {
    use super::{
        group_has_live_member, parse_older_staging_selection, select_job_toolchain,
        stage_vendor_from, terminate_process_tree,
    };
    use crate::sandbox::compiler_image::{make_removable, toolchain_root};
    use crate::sandbox::{JobSpec, SandboxError, Toolchain};
    use std::error::Error;
    use std::fs;
    use std::future::Future;
    use std::os::unix::fs::symlink;
    use std::path::Path;
    use std::process::Stdio;
    use std::time::Duration;
    use tempfile::TempDir;
    use tokio::io::AsyncReadExt;

    struct RemovableTempDir(TempDir);

    impl RemovableTempDir {
        fn new() -> std::io::Result<Self> {
            TempDir::new().map(Self)
        }

        fn path(&self) -> &Path {
            self.0.path()
        }
    }

    impl Drop for RemovableTempDir {
        fn drop(&mut self) {
            make_removable(self.0.path());
        }
    }

    #[test]
    fn staging_fills_read_only_directories_and_refuses_pipes() -> Result<(), Box<dyn Error>> {
        use super::{StageBudget, Symlinks, copy_entry};
        use std::os::unix::fs::PermissionsExt;

        let source = RemovableTempDir::new()?;
        let dest = TempDir::new()?;
        let sealed = source.path().join("sealed");
        fs::create_dir(&sealed)?;
        fs::write(sealed.join("file"), b"content")?;
        fs::set_permissions(&sealed, fs::Permissions::from_mode(0o555))?;
        let staged = dest.path().join("sealed");
        let mut budget = StageBudget::new(1024);
        copy_entry(&sealed, &staged, Symlinks::Reject, &mut budget, 0)?;
        assert_eq!(fs::read(staged.join("file"))?, b"content");
        fs::remove_dir_all(&staged)?;

        let pipe = source.path().join("pipe");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&pipe)
                .status()?
                .success()
        );
        let refused = copy_entry(
            &pipe,
            &dest.path().join("pipe"),
            Symlinks::Reject,
            &mut budget,
            0,
        );
        assert!(matches!(refused, Err(SandboxError::Staging { .. })));
        Ok(())
    }

    #[test]
    fn older_staging_selector_is_explicit_and_rejects_other_values() {
        use std::ffi::OsStr;

        assert!(!parse_older_staging_selection(None).unwrap());
        assert!(!parse_older_staging_selection(Some(OsStr::new("0"))).unwrap());
        assert!(parse_older_staging_selection(Some(OsStr::new("1"))).unwrap());
        assert!(parse_older_staging_selection(Some(OsStr::new("true"))).is_err());
        assert!(parse_older_staging_selection(Some(OsStr::new(""))).is_err());
        assert!(parse_older_staging_selection(Some(OsStr::new("2"))).is_err());
    }

    #[test]
    fn corrupt_configured_image_fails_before_spawn() -> Result<(), Box<dyn Error>> {
        use std::os::unix::fs::PermissionsExt;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let source = TempDir::new()?;
        let cache = RemovableTempDir::new()?;
        let job = TempDir::new()?;
        let bindir = source.path().join("bin");
        fs::create_dir_all(&bindir)?;
        fs::create_dir_all(source.path().join("lib/rustlib"))?;
        for name in ["cargo", "rustc", "rustdoc"] {
            let executable = bindir.join(name);
            fs::write(&executable, b"source")?;
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o755))?;
        }
        let toolchain = Toolchain {
            cargo: bindir.join("cargo"),
            rustc: bindir.join("rustc"),
        };
        let store = super::CompilerImageStore::new(cache.path())?;
        let (image, _) = store.prepare_toolchain(&toolchain, |destination| {
            fs::create_dir_all(destination.join("bin")).map_err(|error| SandboxError::Staging {
                message: error.to_string(),
            })?;
            fs::create_dir_all(destination.join("lib/rustlib")).map_err(|error| {
                SandboxError::Staging {
                    message: error.to_string(),
                }
            })?;
            for name in ["cargo", "rustc", "rustdoc"] {
                let executable = destination.join("bin").join(name);
                fs::write(&executable, b"verified").map_err(|error| SandboxError::Staging {
                    message: error.to_string(),
                })?;
                fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).map_err(
                    |error| SandboxError::Staging {
                        message: error.to_string(),
                    },
                )?;
            }
            fs::write(destination.join("lib/rustlib/marker"), b"verified").map_err(|error| {
                SandboxError::Staging {
                    message: error.to_string(),
                }
            })?;
            Ok(())
        })?;
        fs::set_permissions(image.join("bin/rustc"), fs::Permissions::from_mode(0o644))?;
        fs::write(image.join("bin/rustc"), b"corrupt")?;

        let spec = JobSpec {
            roots: crate::sandbox::AllowedRoots {
                worktree: source.path().to_path_buf(),
                temp: job.path().to_path_buf(),
            },
            toolchain,
            request: crate::sandbox::JobRequest::CargoCheck {
                package: String::from("fixture"),
            },
            directory: None,
            timeout: Duration::from_secs(1),
            output_limit_bytes: 1024,
            staging_limit_bytes: 1024,
            cpu_seconds: None,
            resources: crate::sandbox::ResourceLimits::default(),
        };
        let spawned = AtomicUsize::new(0);
        let result =
            select_job_toolchain(&spec, job.path(), Some(std::ffi::OsStr::new("0")), || {
                Ok(store.clone())
            })
            .and_then(|verified| {
                let _verified = verified;
                spawned.fetch_add(1, Ordering::SeqCst);
                Ok(())
            });
        assert!(matches!(result, Err(SandboxError::Staging { .. })));
        assert_eq!(spawned.load(Ordering::SeqCst), 0);
        Ok(())
    }

    enum ImageMutation {
        PreservePath,
        ReplacePath,
        CancelJob,
    }

    #[tokio::test]
    async fn compiler_image_mutated_in_place_during_job_rejects_result()
    -> Result<(), Box<dyn Error>> {
        check_live_image_mutation(ImageMutation::PreservePath).await
    }

    #[tokio::test]
    async fn changed_pin_never_quarantines_a_replacement_directory() -> Result<(), Box<dyn Error>> {
        check_live_image_mutation(ImageMutation::ReplacePath).await
    }

    #[tokio::test]
    async fn cancelled_job_checks_the_changed_compiler_image() -> Result<(), Box<dyn Error>> {
        check_live_image_mutation(ImageMutation::CancelJob).await
    }

    async fn check_live_image_mutation(mutation: ImageMutation) -> Result<(), Box<dyn Error>> {
        use std::os::unix::fs::PermissionsExt;

        let lab = RemovableTempDir::new()?;
        let worktree = lab.path().join("worktree");
        let jobs = lab.path().join("jobs");
        let images = lab.path().join("cache");
        let toolchain = lab.path().join("source");
        fs::create_dir(&worktree)?;
        fs::write(
            worktree.join("Cargo.toml"),
            "[package]\nname = \"fixture\"\n",
        )?;
        fs::write(worktree.join("Cargo.lock"), "version = 4\n")?;
        fs::create_dir(&jobs)?;
        fs::create_dir_all(toolchain.join("bin"))?;
        fs::create_dir_all(toolchain.join("lib/rustlib"))?;
        fs::write(toolchain.join("lib/librustc_driver-fixture.so"), b"driver")?;
        fs::write(toolchain.join("lib/libLLVM-fixture.so"), b"llvm")?;
        for (name, contents) in [
            (
                "cargo",
                "#!/bin/sh\nset -eu\n: > /target/started\nwhile [ ! -f /target/release ]; do sleep 0.01; done\n",
            ),
            ("rustc", "#!/bin/sh\nexit 0\n"),
            ("rustdoc", "#!/bin/sh\nexit 0\n"),
        ] {
            let file = toolchain.join("bin").join(name);
            fs::write(&file, contents)?;
            fs::set_permissions(file, fs::Permissions::from_mode(0o755))?;
        }
        let spec = JobSpec {
            roots: crate::sandbox::AllowedRoots {
                worktree,
                temp: jobs.clone(),
            },
            toolchain: Toolchain {
                cargo: toolchain.join("bin/cargo"),
                rustc: toolchain.join("bin/rustc"),
            },
            request: crate::sandbox::JobRequest::CargoCheck {
                package: "fixture".into(),
            },
            directory: None,
            timeout: Duration::from_secs(5),
            output_limit_bytes: 1024,
            staging_limit_bytes: 8192,
            cpu_seconds: None,
            resources: crate::sandbox::ResourceLimits::default(),
        };
        let store = super::CompilerImageStore::new(&images)?;
        let (cancel, rx) = tokio::sync::watch::channel(false);
        let run = super::run_with_toolchain_store(spec, rx, None, || Ok(store), None);
        tokio::pin!(run);
        let target = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                for entry in fs::read_dir(&jobs)? {
                    let target = entry?.path().join("scratch/target");
                    if target.join("started").is_file() {
                        return Ok::<_, std::io::Error>(target);
                    }
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        });
        let target = tokio::select! {
            early = &mut run => return Err(format!("job did not reach barrier: {early:?}").into()),
            target = target => target??,
        };
        let image = fs::read_dir(images.join("images"))?
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .find(|entry| entry.path().join("toolchain/bin/rustc").is_file())
            .ok_or("no pinned image")?;
        let replaced = matches!(mutation, ImageMutation::ReplacePath);
        let pinned_path = if replaced {
            let moved = lab.path().join("displaced");
            fs::rename(image.path(), &moved)?;
            fs::create_dir_all(image.path().join("toolchain/bin"))?;
            fs::write(image.path().join("toolchain/bin/rustc"), b"replacement")?;
            moved
        } else {
            image.path()
        };
        let rustc = pinned_path.join("toolchain/bin/rustc");
        fs::set_permissions(&rustc, fs::Permissions::from_mode(0o755))?;
        fs::write(&rustc, b"changed after pin")?;
        if matches!(mutation, ImageMutation::CancelJob) {
            cancel.send(true)?;
        } else {
            fs::write(target.join("release"), [])?;
        }

        let result = run.await;
        assert!(
            matches!(result, Err(SandboxError::CompilerImageChanged { .. })),
            "modified compiler image was accepted: {result:?}"
        );
        if replaced {
            assert_eq!(
                fs::read(image.path().join("toolchain/bin/rustc"))?,
                b"replacement"
            );
        } else {
            assert!(!image.path().exists());
            let quarantine = fs::read_dir(images.join("images"))?
                .collect::<Result<Vec<_>, _>>()?
                .into_iter()
                .find(|entry| {
                    entry
                        .file_name()
                        .as_encoded_bytes()
                        .starts_with(b"quarantine-")
                })
                .ok_or("invalid image not quarantined")?;
            assert_eq!(
                fs::read(
                    quarantine
                        .path()
                        .join(image.file_name())
                        .join("toolchain/bin/rustc")
                )?,
                b"changed after pin"
            );
        }
        for entry in fs::read_dir(images.join("targets"))? {
            assert!(
                !entry?.path().join("integrity").exists(),
                "invalid result was cached"
            );
        }
        Ok(())
    }

    #[test]
    fn older_toolchain_is_staged_into_each_private_job_directory() -> Result<(), Box<dyn Error>> {
        use super::JobToolchain;
        use std::os::unix::fs::PermissionsExt;

        let source = TempDir::new()?;
        let first_job = TempDir::new()?;
        let second_job = TempDir::new()?;
        let bindir = source.path().join("bin");
        fs::create_dir_all(&bindir)?;
        fs::create_dir_all(source.path().join("lib/rustlib"))?;
        fs::write(
            source.path().join("lib/librustc_driver-fixture.so"),
            b"driver",
        )?;
        fs::write(source.path().join("lib/libLLVM-fixture.so"), b"llvm")?;
        for name in ["cargo", "rustc", "rustdoc"] {
            let executable = bindir.join(name);
            fs::write(&executable, format!("source {name}"))?;
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o755))?;
        }
        fs::write(source.path().join("lib/rustlib/marker"), b"toolchain data")?;
        let toolchain = Toolchain {
            cargo: bindir.join("cargo"),
            rustc: bindir.join("rustc"),
        };

        let first = select_job_toolchain(
            &JobSpec {
                roots: crate::sandbox::AllowedRoots {
                    worktree: source.path().to_path_buf(),
                    temp: first_job.path().to_path_buf(),
                },
                toolchain: toolchain.clone(),
                request: crate::sandbox::JobRequest::CargoCheck {
                    package: String::new(),
                },
                directory: None,
                timeout: Duration::from_secs(1),
                output_limit_bytes: 1024,
                staging_limit_bytes: 1024,
                cpu_seconds: None,
                resources: crate::sandbox::ResourceLimits::default(),
            },
            first_job.path(),
            Some(std::ffi::OsStr::new("1")),
            || {
                Err(SandboxError::Staging {
                    message: "image store must not be consulted".into(),
                })
            },
        )?;
        let second = select_job_toolchain(
            &JobSpec {
                roots: crate::sandbox::AllowedRoots {
                    worktree: source.path().to_path_buf(),
                    temp: second_job.path().to_path_buf(),
                },
                toolchain: toolchain.clone(),
                request: crate::sandbox::JobRequest::CargoCheck {
                    package: String::new(),
                },
                directory: None,
                timeout: Duration::from_secs(1),
                output_limit_bytes: 1024,
                staging_limit_bytes: 1024,
                cpu_seconds: None,
                resources: crate::sandbox::ResourceLimits::default(),
            },
            second_job.path(),
            Some(std::ffi::OsStr::new("1")),
            || {
                Err(SandboxError::Staging {
                    message: "image store must not be consulted".into(),
                })
            },
        )?;
        let JobToolchain::OlderData(first_path) = first else {
            return Err("legacy selector unexpectedly used the compiler image".into());
        };
        let JobToolchain::OlderData(second_path) = second else {
            return Err("legacy selector unexpectedly used the compiler image".into());
        };
        assert_ne!(first_path, second_path);
        assert_eq!(fs::read(first_path.join("bin/cargo"))?, b"source cargo");
        assert_eq!(
            fs::read(second_path.join("lib/rustlib/marker"))?,
            b"toolchain data"
        );
        assert_eq!(
            fs::read(first_path.join("lib/librustc_driver-fixture.so"))?,
            b"driver"
        );
        assert_eq!(
            fs::read(second_path.join("lib/libLLVM-fixture.so"))?,
            b"llvm"
        );
        assert_ne!(
            fs::canonicalize(first_path.join("bin/rustc"))?,
            fs::canonicalize(bindir.join("rustc"))?
        );
        Ok(())
    }

    /// `SlotPool` refuses a directory other users can access, and the umask decides
    /// what `TempDir::new` grants.
    fn private_tempdir() -> std::io::Result<TempDir> {
        use std::os::unix::fs::PermissionsExt;
        let directory = TempDir::new()?;
        fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o700))?;
        Ok(directory)
    }

    #[tokio::test]
    async fn queued_cancel_does_not_consume_the_next_slot() -> Result<(), Box<dyn Error>> {
        let directory = private_tempdir()?;
        let slots = super::SlotPool::open(directory.path(), 1)?;
        let busy = slots.try_acquire()?.ok_or("expected a free slot")?;
        let (tx, mut rx) = tokio::sync::watch::channel(false);
        let waiting = super::admit_slots(&slots, &mut rx);
        tokio::pin!(waiting);
        tokio::select! {
            biased;
            _ = &mut waiting => panic!("admitted while saturated"),
            _ = std::future::ready(()) => {}
        }
        tx.send(true)?;
        assert!(
            tokio::time::timeout(std::time::Duration::from_secs(1), waiting)
                .await??
                .is_none()
        );
        drop(busy);
        assert!(slots.try_acquire()?.is_some());
        Ok(())
    }

    #[tokio::test]
    async fn job_slots_are_host_wide_and_release_after_a_process_crash()
    -> Result<(), Box<dyn Error>> {
        use std::io::{BufRead, BufReader};
        use std::process::{Command, Stdio};
        const HOLDER_DIR: &str = "SCARLETT_TEST_SLOT_HOLDER_DIR";
        const TEST_NAME: &str =
            "sandbox::supervisor::tests::job_slots_are_host_wide_and_release_after_a_process_crash";
        if let Some(directory) = std::env::var_os(HOLDER_DIR) {
            let slots = super::SlotPool::open(Path::new(&directory), 1)?;
            let _held = slots
                .try_acquire()?
                .ok_or("holder could not acquire its slot")?;
            println!("slots-held");
            std::thread::sleep(Duration::from_secs(60));
            return Ok(());
        }
        let directory = private_tempdir()?;
        let slots = super::SlotPool::open(directory.path(), 1)?;
        let initial = slots.try_acquire()?.ok_or("expected a free slot")?;
        drop(initial);
        let mut child = Command::new(std::env::current_exe()?)
            .args(["--exact", TEST_NAME, "--nocapture"])
            .env(HOLDER_DIR, directory.path())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let outcome = (|| -> Result<(bool, bool), Box<dyn Error>> {
            let stdout = child.stdout.take().ok_or("missing child stdout")?;
            let mut lines = BufReader::new(stdout).lines();
            let mut saw_ready = false;
            for line in lines.by_ref() {
                if line?.contains("slots-held") {
                    saw_ready = true;
                    break;
                }
            }
            let blocked = if saw_ready {
                slots.try_acquire()?.is_none()
            } else {
                false
            };
            Ok((saw_ready, blocked))
        })();
        let _ = child.kill();
        if let Err(error) = child.wait() {
            return Err(error.into());
        }
        let (saw_ready, blocked) = outcome?;
        if !saw_ready {
            return Err("holder process did not acquire the slot".into());
        }
        assert!(
            blocked,
            "a second process acquired a slot beyond the shared limit"
        );
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(slot) = slots.try_acquire()? {
                drop(slot);
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "slot stayed locked after the holder process crashed"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Ok(())
    }

    #[tokio::test]
    async fn cancellation_after_command_setup_prevents_spawn() -> Result<(), Box<dyn Error>> {
        let (tx, rx) = tokio::sync::watch::channel(false);
        let mut command = tokio::process::Command::new("/usr/bin/true");
        tx.send(true)?;
        assert!(super::spawn_if_active(&mut command, &rx)?.is_none());
        Ok(())
    }

    #[test]
    fn configured_cargo_must_match_the_staged_toolchain() {
        for cargo in ["/other/bin/cargo", "/tools/bin/wrapper", "tools/bin/cargo"] {
            let tools = Toolchain {
                cargo: cargo.into(),
                rustc: "/tools/bin/rustc".into(),
            };
            assert!(matches!(
                toolchain_root(&tools),
                Err(SandboxError::Staging { .. })
            ));
        }
    }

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
    fn staging_rejects_vendor_symlinks() -> Result<(), Box<dyn Error>> {
        let (worktree, temp) = vendor_fixture()?;
        let source = TempDir::new()?;
        package_dir(source.path(), "alpha-1.0.0")?;
        symlink("/etc/passwd", source.path().join("alpha-1.0.0/trap"))?;
        let result = stage_vendor_from(
            Some(source.path()),
            worktree.path(),
            temp.path(),
            crate::sandbox::DEFAULT_STAGING_LIMIT_BYTES,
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
            crate::sandbox::DEFAULT_STAGING_LIMIT_BYTES,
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
            crate::sandbox::DEFAULT_STAGING_LIMIT_BYTES,
        );
        assert!(
            matches!(result, Err(SandboxError::Staging { .. })),
            "{result:?}"
        );
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn pending_duplex_drain_is_bounded_while_admission_is_occupied()
    -> Result<(), Box<dyn Error>> {
        let directory = private_tempdir()?;
        let slots = super::SlotPool::open(directory.path(), 1)?;
        let (_cancel_tx, mut cancel) = tokio::sync::watch::channel(false);
        let occupied = super::admit_slots(&slots, &mut cancel)
            .await?
            .ok_or("sandbox unexpectedly cancelled")?;
        let waiting = super::admit_slots(&slots, &mut cancel);
        tokio::pin!(waiting);
        tokio::select! {
            biased;
            result = &mut waiting => panic!("admitted with an occupied slot: {result:?}"),
            _ = std::future::ready(()) => {}
        }

        let (stdout_reader, _stdout_writer) = tokio::io::duplex(64);
        let (stderr_reader, _stderr_writer) = tokio::io::duplex(64);
        let stdout_task = tokio::spawn(async move {
            let mut stdout_reader = stdout_reader;
            let mut output = Vec::new();
            let _ = stdout_reader.read_to_end(&mut output).await;
            output
        });
        let stderr_task = tokio::spawn(async move {
            let mut stderr_reader = stderr_reader;
            let mut output = Vec::new();
            let _ = stderr_reader.read_to_end(&mut output).await;
            output
        });
        let abort = [stdout_task.abort_handle(), stderr_task.abort_handle()];
        let readers = super::join_readers(stdout_task, stderr_task);
        tokio::pin!(readers);
        // Let both spawned tasks poll their reads; held-open writers keep them pending.
        tokio::task::yield_now().await;
        let mut joined = None;
        let draining = super::drain_readers(&mut readers, &mut joined, abort);
        tokio::pin!(draining);
        // Poll the actual drain once to establish its deadline and prove the
        // open duplex writers keep both reader tasks pending.
        std::future::poll_fn(|cx| {
            assert!(draining.as_mut().poll(cx).is_pending());
            std::task::Poll::Ready(())
        })
        .await;

        tokio::time::advance(super::DRAIN_READ_BUDGET).await;
        assert_eq!(draining.await, (Vec::new(), Vec::new()));
        tokio::select! {
            biased;
            result = &mut waiting => panic!("slot was released before its permit: {result:?}"),
            _ = std::future::ready(()) => {}
        }
        drop(occupied);
        let next = waiting.await?.ok_or("sandbox unexpectedly cancelled")?;
        drop(next);
        assert!(slots.try_acquire()?.is_some());
        Ok(())
    }

    fn group_members(pgid: u32) -> Vec<(u32, char)> {
        fs::read_dir("/proc")
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let stat = super::parse_stat(&entry.path())?;
                (stat.group == pgid).then_some((stat.pid, char::from(stat.state)))
            })
            .collect()
    }

    /// Makes this process adopt orphans and never reap them, like a slow PID 1,
    /// so an orphaned zombie stays visible instead of depending on the host.
    /// The setting is process-wide, so tests that use it take turns.
    struct AdoptOrphans(#[allow(dead_code)] tokio::sync::MutexGuard<'static, ()>);

    impl AdoptOrphans {
        async fn start() -> Result<Self, Box<dyn Error>> {
            static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
            let turn = TURN.lock().await;
            rustix::process::set_child_subreaper(Some(rustix::process::getpid()))?;
            Ok(Self(turn))
        }
    }

    impl Drop for AdoptOrphans {
        fn drop(&mut self) {
            let _ = rustix::process::set_child_subreaper(None);
        }
    }

    #[tokio::test]
    async fn termination_lets_the_parent_reap_its_child() -> Result<(), Box<dyn Error>> {
        use tokio::io::{AsyncBufReadExt, BufReader};
        let _adopt = AdoptOrphans::start().await?;
        let mut child = tokio::process::Command::new("/usr/bin/sh")
            .args(["-c", "sleep 10 & echo ready; wait"])
            .process_group(0)
            .kill_on_drop(true)
            .stdout(Stdio::piped())
            .spawn()?;
        let root = child.id().ok_or("missing child")?;
        let mut lines = BufReader::new(child.stdout.take().ok_or("missing stdout")?).lines();
        tokio::time::timeout(Duration::from_secs(2), lines.next_line()).await??;
        terminate_process_tree(root).await;
        child.wait().await?;
        assert_eq!(group_members(root), []);
        Ok(())
    }

    /// Before the sandbox init calls setsid it shares its monitor's group.
    #[tokio::test]
    async fn termination_during_bwrap_startup_leaves_no_group_member() -> Result<(), Box<dyn Error>>
    {
        let _adopt = AdoptOrphans::start().await?;
        for attempt in 0..120_u64 {
            let mut child = tokio::process::Command::new("/usr/bin/bwrap")
                .args(["--unshare-all", "--die-with-parent", "--new-session"])
                .args(["--ro-bind", "/usr", "/usr", "--symlink", "usr/lib", "/lib"])
                .args([
                    "--symlink",
                    "usr/lib64",
                    "/lib64",
                    "--",
                    "/usr/bin/sleep",
                    "10",
                ])
                .process_group(0)
                .kill_on_drop(true)
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?;
            let root = child.id().ok_or("missing child")?;
            let delay = Duration::from_micros((attempt % 40) * 50);
            std::thread::sleep(delay);
            terminate_process_tree(root).await;
            child.wait().await?;
            assert_eq!(group_members(root), [], "killed after {delay:?}");
        }
        Ok(())
    }

    #[test]
    fn limit_note_is_added_only_to_resource_failures() {
        let limits = crate::sandbox::ResourceLimits::default();
        for output in [
            "memory allocation of 4096 bytes failed",
            "LLVM ERROR: out of memory",
            "fork: Cannot allocate memory",
            "Resource temporarily unavailable (os error 11)",
            "No space left on device (os error 28)",
        ] {
            assert!(
                super::limit_note(&limits, b"", output.as_bytes()).is_some(),
                "{output}"
            );
            assert!(
                super::limit_note(&limits, output.as_bytes(), b"").is_some(),
                "{output}"
            );
        }
        assert_eq!(
            super::limit_note(&limits, b"assertion failed", b"error[E0308]"),
            None
        );
    }

    #[test]
    fn a_sigkill_is_a_resource_failure_only_when_the_kernel_counted_an_oom_kill() {
        use crate::sandbox::JobStatus;
        let failed = || JobStatus::Failed { code: Some(101) };
        let cargo = b"process didn't exit successfully: `rustc` (signal: 9, SIGKILL: kill)";
        assert!(super::was_sigkilled(Some(101), b"", cargo));
        assert!(super::was_sigkilled(
            Some(101),
            b"exit status: signal: 9 (SIGKILL)",
            b""
        ));
        assert!(super::was_sigkilled(
            Some(101),
            b"",
            b"ld terminated with signal 9 [Killed]"
        ));
        assert!(super::was_sigkilled(Some(137), b"", b""));
        assert!(super::was_sigkilled(None, b"", b""));
        assert!(!super::was_sigkilled(
            Some(101),
            b"test result: FAILED",
            b"error[E0308]"
        ));

        let (status, note) = super::sigkill_verdict(failed(), Some(4), Some(5));
        assert_eq!(status, JobStatus::ResourceLimit);
        assert!(note.is_some_and(|note| note.contains("ran out of memory")));
        for (before, after) in [(Some(4), Some(4)), (None, Some(5)), (Some(4), None)] {
            let (status, note) = super::sigkill_verdict(failed(), before, after);
            assert_eq!(status, failed(), "{before:?} {after:?}");
            assert!(note.is_some_and(|note| note.contains("SIGKILL")));
        }
    }

    #[tokio::test]
    async fn job_tasks_count_every_descendant() -> Result<(), Box<dyn Error>> {
        use tokio::io::{AsyncBufReadExt, BufReader};
        let mut child = tokio::process::Command::new("/usr/bin/sh")
            .args([
                "-c",
                "sleep 10 & setsid sh -c 'sleep 10 & echo ready; wait' & wait",
            ])
            .process_group(0)
            .kill_on_drop(true)
            .stdout(Stdio::piped())
            .spawn()?;
        let root = child.id().ok_or("missing child")?;
        let mut lines = BufReader::new(child.stdout.take().ok_or("missing stdout")?).lines();
        tokio::time::timeout(Duration::from_secs(2), lines.next_line()).await??;
        // sleep, the setsid shell and its sleep; the root is the monitor, not the job.
        assert_eq!(super::job_tasks(root), 3);
        terminate_process_tree(root).await;
        child.wait().await?;
        Ok(())
    }

    #[tokio::test]
    async fn termination_includes_a_descendant_in_a_new_session() -> Result<(), Box<dyn Error>> {
        use tokio::io::{AsyncBufReadExt, BufReader};
        let mut child = tokio::process::Command::new("/usr/bin/sh")
            .args(["-c", "setsid sh -c 'echo $$; exec sleep 10' & wait"])
            .process_group(0)
            .kill_on_drop(true)
            .stdout(Stdio::piped())
            .spawn()?;
        let root = child.id().ok_or("missing child")?;
        let mut lines = BufReader::new(child.stdout.take().ok_or("missing stdout")?).lines();
        let session: u32 = tokio::time::timeout(Duration::from_secs(2), lines.next_line())
            .await??
            .ok_or("missing session")?
            .parse()?;
        let groups = terminate_process_tree(root).await;
        child.wait().await?;
        super::wait_for_process_groups_reap(&groups, super::REAP_ROUNDS).await;
        assert_ne!(session, root);
        for group in [root, session] {
            assert!(groups.contains(&group));
            assert!(!group_has_live_member(group));
        }
        Ok(())
    }
}
