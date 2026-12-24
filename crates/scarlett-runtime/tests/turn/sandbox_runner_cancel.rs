use std::collections::{HashMap, HashSet};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use scarlett_runtime::sandbox::AllowedRoots;
use scarlett_runtime::turn::controller_turn::AsyncToolRunner;
use scarlett_runtime::turn::sandbox_tool_runner::SandboxToolRunner;
use serde_json::json;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn fixture(worktree: &Path, marker_name: Option<&str>) -> TestResult {
    std::fs::write(
        worktree.join("Cargo.toml"),
        "[package]\nname = \"slow\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )?;
    std::fs::write(
        worktree.join("Cargo.lock"),
        "version = 4\n\n[[package]]\nname = \"slow\"\nversion = \"0.1.0\"\n",
    )?;
    std::fs::create_dir_all(worktree.join("src"))?;
    let test_source = match marker_name {
        Some(name) => format!(
            "#[test]\nfn slow() {{\n    let marker = std::env::temp_dir().join({name:?});\n    let mut marker_file = std::fs::File::create(marker).unwrap();\n    std::io::Write::write_all(&mut marker_file, b\"running\").unwrap();\n    std::thread::sleep(std::time::Duration::from_secs(30));\n}}\n"
        ),
        None => String::from(
            "#[test]\nfn slow() {\n    std::thread::sleep(std::time::Duration::from_secs(30));\n}\n",
        ),
    };
    std::fs::write(worktree.join("src/lib.rs"), test_source)?;
    Ok(())
}

#[tokio::test]
async fn cargo_check_runs_without_executing_the_slow_test() -> TestResult {
    let base = std::env::temp_dir().join(format!("factory-turn-check-{}", std::process::id()));
    let worktree = base.join("worktree");
    let temp = base.join("temp");
    std::fs::create_dir_all(&worktree)?;
    std::fs::create_dir_all(&temp)?;
    let nested = worktree.join("rust/slow");
    std::fs::create_dir_all(&nested)?;
    fixture(&nested, None)?;
    let mut runner = SandboxToolRunner::new_with_cancel(
        AllowedRoots { worktree, temp },
        Arc::new(AtomicBool::new(false)),
    )?;
    for args in [
        json!({"package":"slow","filter":"x"}),
        json!({"package":"slow one","directory":"rust/slow"}),
    ] {
        let refused = runner.run("run_cargo_check", &args).await?;
        assert_eq!(refused["isError"], true, "{refused}");
    }
    let outcome = runner
        .run(
            "run_cargo_check",
            &json!({"package":"slow","directory":"rust/slow"}),
        )
        .await?;
    assert_eq!(outcome["status"], "succeeded", "{outcome}");
    assert_eq!(outcome["exit_code"], 0);
    assert!(
        !outcome["stdout"]
            .as_str()
            .unwrap_or_default()
            .contains("running 1 test")
    );
    std::fs::remove_dir_all(base)?;
    Ok(())
}

#[test]
fn cancel_stops_a_running_tool_call() -> TestResult {
    let base = std::env::temp_dir().join(format!("factory-turn-cancel-{}", std::process::id()));
    let worktree = base.join("worktree");
    let temp = base.join("temp");
    std::fs::create_dir_all(&worktree)?;
    std::fs::create_dir_all(&temp)?;
    let marker_name = format!("factory-turn-test-running-{}", std::process::id());
    fixture(&worktree, Some(&marker_name))?;
    let roots = AllowedRoots {
        worktree: worktree.clone(),
        temp: temp.clone(),
    };
    let cancel = Arc::new(AtomicBool::new(false));
    let mut runner = SandboxToolRunner::new_with_cancel(roots, Arc::clone(&cancel))?;
    let worker = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| scarlett_runtime::turn::FactoryError::new(error.to_string()))?;
        runtime.block_on(runner.run("run_cargo_test", &json!({"package": "slow"})))
    });
    let running = match wait_for_running_test(&temp, &worker, &marker_name) {
        Ok(running) => running,
        Err(error) => {
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            let _ = worker.join();
            return Err(error);
        }
    };
    let cancel_started = Instant::now();
    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    let outcome = worker
        .join()
        .map_err(|_| std::io::Error::other("worker panicked"))??;
    let cancellation_elapsed = cancel_started.elapsed();
    assert_eq!(outcome["status"], "cancelled", "{outcome}");
    let pgid = u32::try_from(
        outcome["process_group"]
            .as_u64()
            .ok_or("missing process group")?,
    )?;
    assert_eq!(
        pgid, running.outer_pgid,
        "cancelled a different sandbox job"
    );
    assert_eq!(
        running.outer_pid, pgid,
        "outer supervisor is not the reported job"
    );
    assert!(running.descendant_pids.contains(&running.marker_pid));
    assert_ne!(
        running.inner_pgid, pgid,
        "fixture should use an independent session"
    );
    assert!(
        cancellation_elapsed < Duration::from_secs(5),
        "cancellation took {cancellation_elapsed:?}, approaching the 30-second fixture duration"
    );
    assert!(
        wait_for_process_groups_exit(&[running.outer_pgid, running.inner_pgid]),
        "sandbox process group survived cancellation"
    );
    assert!(
        wait_for_processes_exit(&running.descendant_pids),
        "a sandbox descendant survived cancellation"
    );
    std::fs::remove_dir_all(&base)?;
    Ok(())
}

#[derive(Debug)]
struct RunningTest {
    marker_pid: u32,
    outer_pid: u32,
    outer_pgid: u32,
    inner_pgid: u32,
    descendant_pids: Vec<u32>,
}

#[derive(Clone, Copy)]
struct ProcessInfo {
    state: u8,
    parent: u32,
    pgid: u32,
}

fn wait_for_running_test<T>(
    temp: &Path,
    worker: &JoinHandle<T>,
    marker_name: &str,
) -> Result<RunningTest, Box<dyn std::error::Error>> {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(running) = live_test_process_group(temp, marker_name) {
            if worker.is_finished() {
                return Err("sandbox worker exited after its test marker appeared".into());
            }
            return Ok(running);
        }
        if worker.is_finished() {
            return Err("sandbox worker exited before its test invocation was running".into());
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "no running test marker appeared in an isolated job under {}",
                temp.display()
            )
            .into());
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn live_test_process_group(temp: &Path, marker_name: &str) -> Option<RunningTest> {
    let jobs = std::fs::read_dir(temp).ok()?;
    for job in jobs.flatten() {
        if !job.file_name().to_string_lossy().starts_with("job-") {
            continue;
        }
        let marker = job.path().join("scratch/tmp").join(marker_name);
        let Ok(expected) = std::fs::metadata(&marker) else {
            continue;
        };
        let processes = std::fs::read_dir("/proc").ok()?;
        for process in processes.flatten() {
            let path = process.path();
            let Some(marker_pid) = process
                .file_name()
                .to_str()
                .and_then(|name| name.parse().ok())
            else {
                continue;
            };
            let Some(info) = process_info(&path) else {
                continue;
            };
            if matches!(info.state, b'Z' | b'X') || !process_holds_file(&path, &expected) {
                continue;
            }
            let ancestry = process_ancestry(marker_pid)?;
            let inner_pgid = info.pgid;
            let outer = ancestry
                .iter()
                .skip(1)
                .find(|(pid, ancestor)| ancestor.pgid != inner_pgid && ancestor.pgid == *pid)?;
            let descendant_pids = process_descendants(outer.0)?;
            if !descendant_pids.contains(&marker_pid) {
                continue;
            }
            return Some(RunningTest {
                marker_pid,
                outer_pid: outer.0,
                outer_pgid: outer.1.pgid,
                inner_pgid,
                descendant_pids,
            });
        }
    }
    None
}

fn process_holds_file(process: &Path, expected: &std::fs::Metadata) -> bool {
    let Ok(entries) = std::fs::read_dir(process.join("fd")) else {
        return false;
    };
    entries.flatten().any(|fd| {
        std::fs::metadata(fd.path())
            .is_ok_and(|actual| actual.dev() == expected.dev() && actual.ino() == expected.ino())
    })
}

fn wait_for_process_groups_exit(pgids: &[u32]) -> bool {
    let deadline = Instant::now() + Duration::from_secs(2);
    while pgids
        .iter()
        .any(|&pgid| has_live_process_group_member(pgid))
    {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    true
}

fn wait_for_processes_exit(pids: &[u32]) -> bool {
    let deadline = Instant::now() + Duration::from_secs(2);
    while pids.iter().any(|&pid| process_is_live(pid)) {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    true
}

fn has_live_process_group_member(pgid: u32) -> bool {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return true;
    };
    entries.flatten().any(|entry| {
        process_info(&entry.path())
            .is_some_and(|info| info.pgid == pgid && !matches!(info.state, b'Z' | b'X'))
    })
}

fn process_is_live(pid: u32) -> bool {
    process_info(&Path::new("/proc").join(pid.to_string()))
        .is_some_and(|info| !matches!(info.state, b'Z' | b'X'))
}

fn process_ancestry(pid: u32) -> Option<Vec<(u32, ProcessInfo)>> {
    let mut ancestry = Vec::new();
    let mut current = pid;
    let mut visited = HashSet::new();
    while current > 1 && visited.insert(current) {
        let info = process_info(&Path::new("/proc").join(current.to_string()))?;
        ancestry.push((current, info));
        current = info.parent;
    }
    Some(ancestry)
}

fn process_descendants(root: u32) -> Option<Vec<u32>> {
    let entries = std::fs::read_dir("/proc").ok()?;
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        if let Some(info) = process_info(&entry.path()) {
            children.entry(info.parent).or_default().push(pid);
        }
    }
    let mut pending = vec![root];
    let mut visited = HashSet::from([root]);
    while let Some(parent) = pending.pop() {
        if let Some(descendants) = children.get(&parent) {
            for &pid in descendants {
                if visited.insert(pid) {
                    pending.push(pid);
                }
            }
        }
    }
    Some(visited.into_iter().collect())
}

fn process_info(process: &Path) -> Option<ProcessInfo> {
    let stat = std::fs::read_to_string(process.join("stat")).ok()?;
    let close = stat.rfind(')')?;
    let mut fields = stat[close + 1..].split_whitespace();
    let state = fields.next()?.as_bytes().first().copied()?;
    let parent = fields.next()?.parse::<u32>().ok()?;
    let pgid = fields.next()?.parse::<u32>().ok()?;
    Some(ProcessInfo {
        state,
        parent,
        pgid,
    })
}
