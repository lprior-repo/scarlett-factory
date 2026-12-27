use std::error::Error;
use std::path::{Path, PathBuf};
use std::time::Duration;

use scarlett_runtime::sandbox::paths::{Root, Scope};
use scarlett_runtime::sandbox::supervisor;
use scarlett_runtime::sandbox::{
    AllowedRoots, JobOutcome, JobRequest, JobSpec, JobStatus, Probe, ResourceLimits, SandboxError,
    Toolchain,
};

type TestResult = Result<(), Box<dyn Error>>;

fn toolchain() -> Result<Toolchain, Box<dyn Error>> {
    Ok(Toolchain {
        cargo: PathBuf::from(std::env::var("SCARLETT_CARGO")?),
        rustc: PathBuf::from(std::env::var("SCARLETT_RUSTC")?),
    })
}

fn roots(worktree: &Path, temp: &Path) -> AllowedRoots {
    AllowedRoots {
        worktree: worktree.to_path_buf(),
        temp: temp.to_path_buf(),
    }
}

fn spec(worktree: &Path, temp: &Path, request: JobRequest) -> Result<JobSpec, Box<dyn Error>> {
    Ok(JobSpec {
        directory: None,
        roots: roots(worktree, temp),
        toolchain: toolchain()?,
        request,
        timeout: Duration::from_secs(120),
        output_limit_bytes: 1_048_576,
        staging_limit_bytes: scarlett_runtime::sandbox::DEFAULT_STAGING_LIMIT_BYTES,
        cpu_seconds: Some(60),
        resources: ResourceLimits::default(),
    })
}

fn fixture_crate(worktree: &Path) -> TestResult {
    std::fs::write(
        worktree.join("Cargo.toml"),
        "[package]\nname = \"tiny\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\nhelper = { path = \"helper\" }\n",
    )?;
    std::fs::write(
        worktree.join("Cargo.lock"),
        "version = 4\n\n[[package]]\nname = \"tiny\"\nversion = \"0.1.0\"\ndependencies = [\"helper\"]\n\n[[package]]\nname = \"helper\"\nversion = \"0.1.0\"\n",
    )?;
    std::fs::create_dir_all(worktree.join("helper/src"))?;
    std::fs::write(
        worktree.join("helper/Cargo.toml"),
        "[package]\nname = \"helper\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )?;
    std::fs::write(worktree.join("helper/src/lib.rs"), "pub struct Marker;")?;
    std::fs::create_dir_all(worktree.join("src"))?;
    std::fs::write(
        worktree.join("src/lib.rs"),
        r#"pub use helper::Marker;

#[test]
fn source_is_read_only() {
    let failure = std::fs::write("src/lib.rs", "modified").unwrap_err();
    assert_eq!(failure.kind(), std::io::ErrorKind::ReadOnlyFilesystem);
    assert!(std::env::var_os("SCARLETT_GIT_TOKEN").is_none());
}
"#,
    )?;
    Ok(())
}

async fn run(spec: JobSpec) -> Result<JobOutcome, Box<dyn Error>> {
    let (_tx, rx) = tokio::sync::watch::channel(false);
    Ok(supervisor::run(spec, rx).await?)
}

#[tokio::test]
async fn exact_mutation_fails_the_same_test_without_changing_the_checkout() -> TestResult {
    let worktree = tempfile::tempdir()?;
    let scratch = tempfile::tempdir()?;
    fixture_crate(worktree.path())?;
    let original = "fn max() -> u8 { 2 }\n#[cfg(test)] mod tests {\n    #[test] fn bound() { assert_eq!(super::max(), 2); }\n    #[test] fn bound_other() { panic!(\"not the exact test\"); }\n}";
    let path = worktree.path().join("src/lib.rs");
    std::fs::write(&path, original)?;
    let spec = spec(
        worktree.path(),
        scratch.path(),
        JobRequest::ExactCargoTest {
            package: "tiny".into(),
            test: "tests::bound".into(),
        },
    )?;
    let baseline = run(spec.clone()).await?;
    assert_eq!(baseline.status, JobStatus::Succeeded, "{baseline:?}");
    assert!(
        baseline.stdout.contains("test tests::bound ... ok"),
        "{baseline:?}"
    );
    let (_tx, rx) = tokio::sync::watch::channel(false);
    let outcome = supervisor::run_mutated_test(
        spec,
        rx,
        supervisor::SourceMutation {
            file: "src/lib.rs".into(),
            original: original.into(),
            replacement: original.replace("{ 2 }", "{ 3 }"),
        },
    )
    .await?;
    assert_eq!(
        outcome.status,
        JobStatus::Failed { code: Some(101) },
        "{outcome:?}"
    );
    assert!(
        outcome.stdout.contains("test tests::bound ... FAILED"),
        "{outcome:?}"
    );
    assert!(
        outcome
            .stdout
            .contains("test result: FAILED. 0 passed; 1 failed;"),
        "{outcome:?}"
    );
    assert_eq!(std::fs::read_to_string(path)?, original);
    Ok(())
}

#[test]
fn isolation_probe_confirms_a_fresh_root() -> TestResult {
    scarlett_runtime::sandbox::bwrap::ensure_isolated_root()?;
    Ok(())
}

#[tokio::test]
async fn relative_parent_and_escaping_paths_are_refused() -> TestResult {
    let worktree = tempfile::tempdir()?;
    let temp = tempfile::tempdir()?;
    let scope = Scope::new(roots(worktree.path(), temp.path()))?;

    assert!(matches!(
        scope.validate(Path::new("relative"), Root::Worktree),
        Err(SandboxError::NotAbsolute { .. })
    ));
    assert!(matches!(
        scope.validate(&worktree.path().join("..").join("escape"), Root::Worktree),
        Err(SandboxError::PathEscape { .. })
    ));
    assert!(matches!(
        scope.validate(Path::new("/etc/passwd"), Root::Worktree),
        Err(SandboxError::PathEscape { .. })
    ));
    let sibling = PathBuf::from(format!("{}-other", worktree.path().display()));
    std::fs::create_dir_all(&sibling)?;
    assert!(matches!(
        scope.validate(&sibling, Root::Worktree),
        Err(SandboxError::PathEscape { .. })
    ));
    std::os::unix::fs::symlink("/etc", worktree.path().join("etc-link"))?;
    assert!(matches!(
        scope.validate(
            &worktree.path().join("etc-link").join("passwd"),
            Root::Worktree
        ),
        Err(SandboxError::PathEscape { .. })
    ));
    std::fs::remove_dir_all(&sibling)?;
    Ok(())
}

#[tokio::test]
async fn assigned_files_are_visible_and_probes_work() -> TestResult {
    let worktree = tempfile::tempdir()?;
    let temp = tempfile::tempdir()?;
    std::fs::write(worktree.path().join("input.txt"), "hello")?;
    let outcome = run(spec(
        worktree.path(),
        temp.path(),
        JobRequest::Probe(Probe::Stat {
            path: worktree.path().join("input.txt"),
        }),
    )?)
    .await?;
    assert_eq!(outcome.status, JobStatus::Succeeded);
    Ok(())
}

#[tokio::test]
async fn sentinel_and_home_are_hidden() -> TestResult {
    let worktree = tempfile::tempdir()?;
    let temp = tempfile::tempdir()?;
    let hidden = tempfile::tempdir()?;
    let sentinel = hidden.path().join("sentinel");
    std::fs::write(&sentinel, "secret")?;
    for path in [sentinel, PathBuf::from("/home/lewis/.ssh")] {
        let outcome = run(spec(
            worktree.path(),
            temp.path(),
            JobRequest::Probe(Probe::Stat { path }),
        )?)
        .await?;
        assert!(
            matches!(outcome.status, JobStatus::Failed { .. }),
            "probe should fail: {:?}",
            outcome.status
        );
    }
    Ok(())
}

#[tokio::test]
async fn network_is_unavailable() -> TestResult {
    let worktree = tempfile::tempdir()?;
    let temp = tempfile::tempdir()?;
    let outcome = run(spec(
        worktree.path(),
        temp.path(),
        JobRequest::Probe(Probe::Tcp { port: 11001 }),
    )?)
    .await?;
    assert!(
        matches!(outcome.status, JobStatus::Failed { .. }),
        "network probe should fail: {:?}",
        outcome.status
    );
    Ok(())
}

#[tokio::test]
async fn cancellation_leaves_no_process_group_member() -> TestResult {
    let worktree = tempfile::tempdir()?;
    let temp = tempfile::tempdir()?;
    let (tx, rx) = tokio::sync::watch::channel(false);
    let handle = tokio::spawn(supervisor::run(
        spec(
            worktree.path(),
            temp.path(),
            JobRequest::Probe(Probe::Sleep { millis: 30_000 }),
        )?,
        rx,
    ));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let started = std::fs::read_dir(temp.path())?
            .filter_map(Result::ok)
            .any(|entry| entry.path().join("scratch").is_dir());
        if started || tokio::time::Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    if tx.send(true).is_err() {
        return Err("cancel send failed".into());
    }
    let outcome = handle.await??;
    assert_eq!(outcome.status, JobStatus::Cancelled);
    let pgid = outcome
        .process_group
        .ok_or("no child started before cancel")?;
    assert!(!has_process_group_member(pgid), "surviving pgid {pgid}");
    Ok(())
}

#[tokio::test]
async fn cancellation_while_queued_never_starts_the_child() -> TestResult {
    let worktree = tempfile::tempdir()?;
    let temp = tempfile::tempdir()?;
    let (tx, rx) = tokio::sync::watch::channel(false);
    if tx.send(true).is_err() {
        return Err("cancel send failed".into());
    }
    let outcome = supervisor::run(
        spec(
            worktree.path(),
            temp.path(),
            JobRequest::Probe(Probe::Sleep { millis: 30_000 }),
        )?,
        rx,
    )
    .await?;
    assert_eq!(outcome.status, JobStatus::Cancelled);
    assert_eq!(
        outcome.process_group, None,
        "a cancellation queued before start must not spawn a child"
    );
    assert!(outcome.stdout.is_empty() && outcome.stderr.is_empty());
    Ok(())
}

#[tokio::test]
#[ignore = "requires an isolated SCARLETT_COMPILER_IMAGE_DIR and a usable bubblewrap"]
async fn cancel_during_post_exit_drain_reaps_and_releases_admission_and_pin() -> TestResult {
    struct Cancel(tokio::sync::watch::Sender<bool>);
    impl Drop for Cancel {
        fn drop(&mut self) {
            let _ = self.0.send(true);
        }
    }

    async fn until<T>(
        mut observe: impl FnMut() -> Option<T>,
    ) -> Result<T, tokio::time::error::Elapsed> {
        tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                if let Some(value) = observe() {
                    return value;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
    }

    fn supervisor_child(root: &Path) -> Option<(u32, std::fs::File)> {
        for thread in std::fs::read_dir("/proc/self/task").ok()?.flatten() {
            let Ok(children) = std::fs::read_to_string(thread.path().join("children")) else {
                continue;
            };
            for pid in children
                .split_whitespace()
                .filter_map(|value| value.parse::<u32>().ok())
            {
                let proc = PathBuf::from(format!("/proc/{pid}"));
                let Ok(cwd) = std::fs::read_link(proc.join("cwd")) else {
                    continue;
                };
                if cwd.starts_with(root)
                    && cwd.ends_with("scratch")
                    && let Ok(writer) = std::fs::OpenOptions::new()
                        .write(true)
                        .open(proc.join("fd/1"))
                {
                    return Some((pid, writer));
                }
            }
        }
        None
    }

    fn pinned_images(cache: &Path) -> usize {
        std::fs::read_dir("/proc/self/fd")
            .expect("fixture requires procfs")
            .flatten()
            .filter_map(|entry| std::fs::read_link(entry.path()).ok())
            .filter(|path| path.starts_with(cache) && path.ends_with("toolchain"))
            .count()
    }

    let cache = PathBuf::from(
        std::env::var_os("SCARLETT_COMPILER_IMAGE_DIR")
            .ok_or("isolated compiler cache is required")?,
    );
    let workspace = tempfile::tempdir()?;
    let scratch = tempfile::tempdir()?;
    assert_eq!(pinned_images(&cache), 0);
    let (tx, rx) = tokio::sync::watch::channel(false);
    let cancel = Cancel(tx);
    let job = tokio::spawn(supervisor::run(
        spec(
            workspace.path(),
            scratch.path(),
            JobRequest::Probe(Probe::Sleep { millis: 1500 }),
        )?,
        rx,
    ));
    let (pgid, held_stdout) = until(|| supervisor_child(scratch.path()))
        .await
        .map_err(|_| "sandbox child did not start with observable stdout")?;
    until(|| (!Path::new(&format!("/proc/{pgid}")).exists()).then_some(()))
        .await
        .map_err(|_| "sandbox child did not exit before stdout drain")?;
    assert!(
        !job.is_finished(),
        "the child exited but the held-open stdout must keep the supervisor draining"
    );
    let draining_pins = pinned_images(&cache);
    assert!(
        draining_pins > 0,
        "draining must still own its compiler image pin"
    );

    let mut blockers = Vec::new();
    for _ in 0..3 {
        let root = tempfile::tempdir()?;
        let (tx, rx) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(supervisor::run(
            spec(
                workspace.path(),
                root.path(),
                JobRequest::Probe(Probe::Sleep { millis: 25_000 }),
            )?,
            rx,
        ));
        blockers.push((Cancel(tx), root, task));
    }
    for (_, root, _) in &blockers {
        let (_, writer) = until(|| supervisor_child(root.path()))
            .await
            .map_err(|_| "the three blocking jobs did not take their slots")?;
        drop(writer);
    }
    let saturated_pins = pinned_images(&cache);
    assert!(saturated_pins > draining_pins);
    let queued_root = tempfile::tempdir()?;
    let (queued_tx, queued_rx) = tokio::sync::watch::channel(false);
    let mut queued = tokio::spawn(supervisor::run(
        spec(
            workspace.path(),
            queued_root.path(),
            JobRequest::Probe(Probe::Sleep { millis: 25_000 }),
        )?,
        queued_rx,
    ));
    assert!(
        tokio::time::timeout(Duration::from_millis(25), &mut queued)
            .await
            .is_err()
    );
    queued_tx.send(true)?;
    let queued = tokio::time::timeout(Duration::from_secs(2), queued).await???;
    assert_eq!(queued.status, JobStatus::Cancelled);
    assert_eq!(queued.process_group, None);
    assert_eq!(std::fs::read_dir(queued_root.path())?.count(), 0);

    cancel.0.send(true)?;
    let outcome = tokio::time::timeout(Duration::from_secs(3), job)
        .await
        .map_err(|_| "cancellation did not interrupt the confirmed post-exit stdout drain")???;
    assert_eq!(outcome.status, JobStatus::Cancelled);
    assert_eq!(outcome.process_group, Some(pgid));
    assert!(!has_process_group_member(pgid));
    drop(held_stdout);
    assert_eq!(
        pinned_images(&cache),
        saturated_pins - draining_pins,
        "cancel must release the drained job's image pin"
    );

    let replacement_root = tempfile::tempdir()?;
    let (_replacement_tx, replacement_rx) = tokio::sync::watch::channel(false);
    let replacement = tokio::time::timeout(
        Duration::from_secs(5),
        supervisor::run(
            spec(
                workspace.path(),
                replacement_root.path(),
                JobRequest::Probe(Probe::Sleep { millis: 1 }),
            )?,
            replacement_rx,
        ),
    )
    .await??;
    assert_eq!(replacement.status, JobStatus::Succeeded);
    assert!(replacement.process_group.is_some());
    for (blocker_cancel, _root, task) in blockers {
        blocker_cancel.0.send(true)?;
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(3), task)
                .await???
                .status,
            JobStatus::Cancelled
        );
    }
    assert_eq!(pinned_images(&cache), 0);
    Ok(())
}

#[tokio::test]
async fn locked_cargo_test_runs_in_the_sandbox() -> TestResult {
    let worktree = tempfile::tempdir()?;
    let temp = tempfile::tempdir()?;
    let package_dir = worktree.path().join("crates/tiny");
    std::fs::create_dir_all(&package_dir)?;
    fixture_crate(&package_dir)?;
    let mut job = spec(
        worktree.path(),
        temp.path(),
        JobRequest::CargoTest {
            package: String::from("tiny"),
            filter: None,
        },
    )?;
    job.directory = Some(PathBuf::from("crates/tiny"));
    let outcome = run(job).await?;
    assert_eq!(outcome.status, JobStatus::Succeeded, "{:?}", outcome.stderr);
    assert!(
        outcome
            .stdout
            .lines()
            .any(|line| line.trim() == "test source_is_read_only ... ok"),
        "source_is_read_only did not run:\n{}",
        outcome.stdout
    );
    assert!(
        outcome.stdout.contains("test result: ok. 1 passed;"),
        "expected exactly one passing test:\n{}",
        outcome.stdout
    );

    // A successful cargo command can still select no tests. This real Cargo
    // counterexample satisfies the old broad "test result: ok" check.
    let mut empty_job = spec(
        worktree.path(),
        temp.path(),
        JobRequest::CargoTest {
            package: String::from("tiny"),
            filter: Some(String::from("__no_such_test_selected__")),
        },
    )?;
    empty_job.directory = Some(PathBuf::from("crates/tiny"));
    let empty_outcome = run(empty_job).await?;
    assert_eq!(
        empty_outcome.status,
        JobStatus::Succeeded,
        "{:?}",
        empty_outcome.stderr
    );
    assert!(
        empty_outcome.stdout.contains("test result: ok"),
        "counterexample should show the old broad check passes:\n{}",
        empty_outcome.stdout
    );
    assert!(
        empty_outcome.stdout.contains("test result: ok. 0 passed;")
            && empty_outcome.stdout.contains("1 filtered out"),
        "expected Cargo to run zero tests and filter out the fixture test:\n{}",
        empty_outcome.stdout
    );
    assert!(
        !empty_outcome
            .stdout
            .lines()
            .any(|line| line.trim() == "test source_is_read_only ... ok"),
        "filtered counterexample unexpectedly ran source_is_read_only:\n{}",
        empty_outcome.stdout
    );
    assert_eq!(std::fs::read_dir(temp.path())?.count(), 0);
    Ok(())
}

const MIB: u64 = 1_048_576;

/// Runs one libtest function in a dependency-free crate under `resources`.
async fn run_limited(
    temp: &Path,
    resources: ResourceLimits,
    test: &str,
) -> Result<JobOutcome, Box<dyn Error>> {
    let worktree = tempfile::tempdir()?;
    std::fs::write(
        worktree.path().join("Cargo.toml"),
        "[package]\nname = \"limited\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )?;
    std::fs::write(
        worktree.path().join("Cargo.lock"),
        "version = 4\n\n[[package]]\nname = \"limited\"\nversion = \"0.1.0\"\n",
    )?;
    std::fs::create_dir(worktree.path().join("src"))?;
    std::fs::write(worktree.path().join("src/lib.rs"), test)?;
    let mut job = spec(
        worktree.path(),
        temp,
        JobRequest::CargoTest {
            package: String::from("limited"),
            filter: None,
        },
    )?;
    job.resources = resources;
    run(job).await
}

fn assert_nothing_left(outcome: &JobOutcome, temp: &Path) -> TestResult {
    let pgid = outcome.process_group.ok_or("the job never started")?;
    assert!(!has_process_group_member(pgid), "surviving pgid {pgid}");
    assert_eq!(std::fs::read_dir(temp)?.count(), 0, "job scratch survived");
    Ok(())
}

#[tokio::test]
async fn limits_are_in_force_inside_the_job() -> TestResult {
    let temp = tempfile::tempdir()?;
    let outcome = run_limited(
        temp.path(),
        ResourceLimits::new(4096 * MIB, 96, 16 * MIB)?,
        r#"
#[test]
fn limits() {
    let limits = std::fs::read_to_string("/proc/self/limits").unwrap();
    for (name, expected) in [
        ("Max address space", "4294967296"),
        ("Max processes", "96"),
        ("Max core file size", "0"),
    ] {
        let line = limits.lines().find(|line| line.starts_with(name)).unwrap();
        let values: Vec<&str> = line[name.len()..].split_whitespace().collect();
        assert_eq!(&values[..2], [expected, expected], "{line}");
    }
    let score = std::fs::read_to_string("/proc/self/oom_score_adj").unwrap();
    assert_eq!(score.trim(), "1000", "the job must be the preferred OOM victim");
}

#[test]
fn memory_backed_mounts_are_bounded() {
    let chunk = vec![1_u8; 17 * 1024 * 1024];
    for path in ["/tmp/fill", "/dev/shm/fill"] {
        let error = std::fs::write(path, &chunk).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::StorageFull, "{path}");
        std::fs::remove_file(path).unwrap();
    }
    for path in ["/fill", "/dev/fill"] {
        let error = std::fs::write(path, b"x").unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::ReadOnlyFilesystem, "{path}");
    }
    std::fs::write("/dev/null", b"x").unwrap();
}
"#,
    )
    .await?;
    assert_eq!(
        outcome.status,
        JobStatus::Succeeded,
        "{}\n{}",
        outcome.stdout,
        outcome.stderr
    );
    assert!(outcome.stdout.contains("test result: ok. 2 passed;"));
    assert_nothing_left(&outcome, temp.path())
}

#[tokio::test]
async fn allocating_past_the_memory_limit_fails_the_job() -> TestResult {
    let temp = tempfile::tempdir()?;
    // The reservation is never touched, so it costs nothing if the limit is missing.
    let outcome = run_limited(
        temp.path(),
        ResourceLimits::new(4096 * MIB, 96, 16 * MIB)?,
        r#"
#[test]
fn allocate() {
    let block: Vec<u8> = Vec::with_capacity(5 << 30);
    std::hint::black_box(&block);
}
"#,
    )
    .await?;
    assert!(
        matches!(outcome.status, JobStatus::Failed { code: Some(code) } if code != 0),
        "{:?}",
        outcome.status
    );
    assert!(
        outcome
            .stderr
            .contains("memory allocation of 5368709120 bytes failed"),
        "{}",
        outcome.stderr
    );
    assert!(
        outcome
            .stderr
            .contains("sandbox limits: 4294967296 bytes of memory per process"),
        "{}",
        outcome.stderr
    );
    assert_nothing_left(&outcome, temp.path())
}

#[tokio::test]
async fn a_job_killed_by_sigkill_says_so() -> TestResult {
    let temp = tempfile::tempdir()?;
    let outcome = run_limited(
        temp.path(),
        ResourceLimits::new(4096 * MIB, 96, 16 * MIB)?,
        r#"
#[test]
fn die() {
    let pid = std::process::id().to_string();
    std::process::Command::new("/usr/bin/kill").args(["-KILL", &pid]).status().unwrap();
}
"#,
    )
    .await?;
    // Nobody ran out of memory, so this stays an ordinary failure with a reason.
    assert_eq!(
        outcome.status,
        JobStatus::Failed { code: Some(101) },
        "{}",
        outcome.stderr
    );
    assert!(
        outcome
            .stderr
            .contains("sandbox: a process of this job was killed by SIGKILL"),
        "{}",
        outcome.stderr
    );
    assert_nothing_left(&outcome, temp.path())
}

#[tokio::test]
async fn a_fork_heavy_job_is_stopped() -> TestResult {
    let temp = tempfile::tempdir()?;
    // At most 200 sleepers exist even if no limit applies.
    let outcome = run_limited(
        temp.path(),
        ResourceLimits::new(4096 * MIB, 96, 16 * MIB)?,
        r#"
#[test]
fn fork() {
    let children: Vec<_> = (0..200)
        .map(|_| std::process::Command::new("/usr/bin/sleep").arg("20").spawn())
        .collect();
    std::thread::sleep(std::time::Duration::from_secs(20));
    drop(children);
}
"#,
    )
    .await?;
    assert_eq!(
        outcome.status,
        JobStatus::ResourceLimit,
        "{}",
        outcome.stderr
    );
    assert!(
        outcome
            .stderr
            .contains("stopped at its limit of 96 processes and threads"),
        "{}",
        outcome.stderr
    );
    assert_nothing_left(&outcome, temp.path())
}

/// Runs itself again, because the limit has to come from the environment.
#[test]
fn an_invalid_limit_refuses_the_tool_runner() -> TestResult {
    use scarlett_runtime::sandbox::limits::TASK_LIMIT_ENV;
    use scarlett_runtime::turn::sandbox_tool_runner::SandboxToolRunner;

    if std::env::var_os(TASK_LIMIT_ENV).is_none() {
        for (value, refused) in [("unlimited", true), ("", true), ("0", true), ("128", false)] {
            let output = std::process::Command::new(std::env::current_exe()?)
                .args(["--exact", "--nocapture"])
                .arg("locked_build::an_invalid_limit_refuses_the_tool_runner")
                .env(TASK_LIMIT_ENV, value)
                .env("SCARLETT_CARGO", "/unused/bin/cargo")
                .env("SCARLETT_RUSTC", "/unused/bin/rustc")
                .output()?;
            assert!(output.status.success(), "{output:?}");
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                stdout.contains(&format!("refused={refused}")),
                "{value:?}: {stdout}"
            );
        }
        return Ok(());
    }
    let created = SandboxToolRunner::new_with_cancel(
        roots(Path::new("/unused/worktree"), Path::new("/unused/temp")),
        std::sync::Arc::default(),
    );
    if let Err(error) = &created {
        assert!(error.to_string().contains(TASK_LIMIT_ENV), "{error}");
    }
    println!("refused={}", created.is_err());
    Ok(())
}

fn has_process_group_member(pgid: u32) -> bool {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return false;
    };
    for entry in entries.flatten() {
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        let Some(close) = stat.rfind(')') else {
            continue;
        };
        let fields: Vec<&str> = stat[close + 1..].split_whitespace().collect();
        if fields.get(2).and_then(|value| value.parse::<u32>().ok()) == Some(pgid) {
            return true;
        }
    }
    false
}
