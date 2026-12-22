use std::error::Error;
use std::path::{Path, PathBuf};
use std::time::Duration;

use scarlett_runtime::sandbox::paths::{Root, Scope};
use scarlett_runtime::sandbox::supervisor;
use scarlett_runtime::sandbox::{
    AllowedRoots, JobOutcome, JobRequest, JobSpec, JobStatus, Probe, SandboxError, Toolchain,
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
    tokio::time::sleep(Duration::from_millis(300)).await;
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
