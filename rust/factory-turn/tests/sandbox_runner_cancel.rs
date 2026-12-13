use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use factory_sandbox::AllowedRoots;
use factory_turn::controller_turn::ToolRunner;
use factory_turn::sandbox_tool_runner::SandboxToolRunner;
use serde_json::json;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn fixture(worktree: &Path) -> TestResult {
    std::fs::write(
        worktree.join("Cargo.toml"),
        "[package]\nname = \"slow\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )?;
    std::fs::write(
        worktree.join("Cargo.lock"),
        "version = 4\n\n[[package]]\nname = \"slow\"\nversion = \"0.1.0\"\n",
    )?;
    std::fs::create_dir_all(worktree.join("src"))?;
    std::fs::write(
        worktree.join("src/lib.rs"),
        "#[test]\nfn slow() {\n    std::thread::sleep(std::time::Duration::from_secs(30));\n}\n",
    )?;
    Ok(())
}

#[test]
fn cargo_check_runs_without_executing_the_slow_test() -> TestResult {
    let base = std::env::temp_dir().join(format!("factory-turn-check-{}", std::process::id()));
    let worktree = base.join("worktree");
    let temp = base.join("temp");
    std::fs::create_dir_all(&worktree)?;
    std::fs::create_dir_all(&temp)?;
    let nested = worktree.join("rust/slow");
    std::fs::create_dir_all(&nested)?;
    fixture(&nested)?;
    let mut runner = SandboxToolRunner::new(AllowedRoots { worktree, temp })?;
    assert!(
        runner
            .run("run_cargo_check", &json!({"package":"slow","filter":"x"}))
            .is_err()
    );
    let outcome = runner.run(
        "run_cargo_check",
        &json!({"package":"slow","directory":"rust/slow"}),
    )?;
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
    fixture(&worktree)?;
    let roots = AllowedRoots {
        worktree: worktree.clone(),
        temp: temp.clone(),
    };
    let runner = Arc::new(Mutex::new(SandboxToolRunner::new(roots)?));
    let cancel = match runner.lock() {
        Ok(guard) => guard.cancel_handle(),
        Err(_) => return Err("runner lock poisoned".into()),
    };
    let worker = {
        let runner = Arc::clone(&runner);
        std::thread::spawn(move || match runner.lock() {
            Ok(mut guard) => guard.run("run_cargo_test", &json!({"package": "slow"})),
            Err(_) => Err(factory_turn::FactoryError::new(
                "runner lock poisoned".to_owned(),
            )),
        })
    };
    wait_for_test_binary(&temp)?;
    cancel.cancel()?;
    let outcome = worker.join().map_err(|_| "worker panicked")??;
    assert_eq!(outcome["status"], "cancelled", "{outcome}");
    let pgid = outcome["process_group"]
        .as_u64()
        .ok_or("missing process group")?;
    assert!(!has_process_group_member(pgid as u32), "surviving {pgid}");
    std::fs::remove_dir_all(&base)?;
    Ok(())
}

fn wait_for_test_binary(temp: &Path) -> TestResult {
    for _ in 0..1800 {
        if std::fs::read_dir(temp)?.flatten().any(|job| {
            std::fs::read_dir(job.path().join("target/debug/deps")).is_ok_and(|entries| {
                entries
                    .flatten()
                    .any(|entry| entry.file_name().to_string_lossy().starts_with("slow-"))
            })
        }) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(format!("the test binary never appeared under {}", temp.display()).into())
}

fn has_process_group_member(pgid: u32) -> bool {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return true;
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
