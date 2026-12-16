use std::env;
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const DEFAULT_REPO_ROOT: &str = "/home/lewis/src/Scarlett";
const DEFAULT_CARGO_HOME: &str = "/cache/cargo-shared";
const DEFAULT_NODE_BIN: &str = "/home/lewis/.local/share/mise/installs/node/24.14.0/bin";
const PARITY_PG_PORT: &str = "59693";
const PG_WORKFLOW_DISPOSABLE_DB: &str = "yes";
const PG_WORKFLOW_TEST_URL: &str =
    "postgres:\x2f\x2ffactory@127.0.0.1:59693/scarlett_pg_workflow_test";
const REPLAY_PORT: &str = "46317";

const OM_CRATES: &[&str] = &[
    "mastra-contracts",
    "factory-turn",
    "factory-boards",
    "factory-processors",
    "factory-board-engine",
    "factory-gitlab",
    "factory-github",
    "mastra-pg",
    "factory-live-sessions",
    "mastra-sessions",
    "mastra-memory",
];

const ALL_CRATES: &[&str] = &[
    "app",
    "mastra-contracts",
    "factory-turn",
    "factory-boards",
    "factory-processors",
    "factory-board-engine",
    "factory-gitlab",
    "factory-github",
    "mastra-pg",
    "factory-live-sessions",
    "mastra-sessions",
    "mastra-memory",
];

struct BatteryEnv {
    repo_root: PathBuf,
    cargo_home: PathBuf,
    target_dir: PathBuf,
    cargo_bin: PathBuf,
    rustc_bin: PathBuf,
    path_env: OsString,
}

fn rustup_which(tool: &str) -> PathBuf {
    if let Ok(out) = Command::new("rustup").args(["which", tool]).output()
        && out.status.success()
    {
        let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if !text.is_empty() {
            return PathBuf::from(text);
        }
    }
    PathBuf::from(tool)
}

fn resolve_repo_root(arg: Option<&str>) -> PathBuf {
    if let Some(p) = arg {
        return PathBuf::from(p);
    }
    if let Some(env_root) = env::var_os("SCARLETT_REPO_ROOT")
        && !env_root.is_empty()
    {
        return PathBuf::from(env_root);
    }
    let default_path = Path::new(DEFAULT_REPO_ROOT);
    if default_path.is_dir() {
        return default_path.to_path_buf();
    }
    if let Ok(out) = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .output()
        && out.status.success()
    {
        let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if !text.is_empty() {
            return PathBuf::from(text);
        }
    }
    env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn build_env(repo_arg: Option<&str>, prepend_node: bool) -> BatteryEnv {
    let repo_root = resolve_repo_root(repo_arg);
    let cargo_home = PathBuf::from(DEFAULT_CARGO_HOME);
    let target_dir = repo_root.join(".main-gate").join("target");
    let cargo_bin = rustup_which("cargo");
    let rustc_bin = rustup_which("rustc");
    let current_path = env::var_os("PATH").unwrap_or_default();
    let path_env = if prepend_node {
        let mut combined = OsString::from(DEFAULT_NODE_BIN);
        if !current_path.is_empty() {
            combined.push(":");
            combined.push(&current_path);
        }
        combined
    } else {
        current_path
    };
    BatteryEnv {
        repo_root,
        cargo_home,
        target_dir,
        cargo_bin,
        rustc_bin,
        path_env,
    }
}

fn configure_base_command(cmd: &mut Command, env_cfg: &BatteryEnv, set_om_rustc: bool) {
    cmd.current_dir(&env_cfg.repo_root)
        .env("CARGO_HOME", &env_cfg.cargo_home)
        .env("CARGO_TARGET_DIR", &env_cfg.target_dir)
        .env("SCARLETT_CARGO", &env_cfg.cargo_bin)
        .env("SCARLETT_PARITY_PG_PORT", PARITY_PG_PORT)
        .env(
            "SCARLETT_PG_WORKFLOW_DISPOSABLE_DB",
            PG_WORKFLOW_DISPOSABLE_DB,
        )
        .env("SCARLETT_PG_WORKFLOW_TEST_URL", PG_WORKFLOW_TEST_URL)
        .env("PATH", &env_cfg.path_env);
    if set_om_rustc {
        cmd.env("RUSTC", &env_cfg.rustc_bin)
            .env("RUSTC_SCOPED_INNER", "");
    } else {
        cmd.env("SCARLETT_RUSTC", &env_cfg.rustc_bin);
    }
}

fn run_combined(cmd: &mut Command) -> (i32, String) {
    let Ok((mut reader, writer)) = io::pipe() else {
        return (1, String::new());
    };
    let Ok(writer_err) = writer.try_clone() else {
        return (1, String::new());
    };
    cmd.stdout(Stdio::from(writer))
        .stderr(Stdio::from(writer_err));
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(err) => {
            return (127, format!("{err}\n"));
        }
    };
    let _ = cmd.stdout(Stdio::null());
    let _ = cmd.stderr(Stdio::null());
    let mut buf = Vec::new();
    let _ = reader.read_to_end(&mut buf);
    let code = match child.wait() {
        Ok(status) => status
            .code()
            .unwrap_or_else(|| status.signal().map_or(1, |s| 128 + s)),
        Err(_) => 1,
    };
    (code, String::from_utf8_lossy(&buf).into_owned())
}

pub fn summarize_cargo_test_output(output: &str) -> (u64, u64) {
    let mut total_passed = 0u64;
    let mut total_failed = 0u64;
    for line in output.lines() {
        let Some(summary) = line.strip_prefix("test result: ") else {
            continue;
        };
        let mut tokens = summary.split_ascii_whitespace();
        if !matches!(tokens.next(), Some("ok." | "FAILED.")) {
            continue;
        }
        let (Some(passed), Some("passed;"), Some(failed), Some("failed;")) =
            (tokens.next(), tokens.next(), tokens.next(), tokens.next())
        else {
            continue;
        };
        let (Ok(passed), Ok(failed)) = (passed.parse::<u64>(), failed.parse::<u64>()) else {
            continue;
        };
        total_passed = total_passed.saturating_add(passed);
        total_failed = total_failed.saturating_add(failed);
    }
    (total_passed, total_failed)
}

fn print_tail(output: &str, count: usize) {
    let lines: Vec<&str> = output.lines().collect();
    let start = lines.len().saturating_sub(count);
    for line in &lines[start..] {
        println!("{line}");
    }
}

fn print_clippy_diagnostics(output: &str, after: usize, limit: usize) {
    let mut printed = 0usize;
    let mut remaining_after = 0usize;
    let mut last_printed: Option<usize> = None;
    for (idx, line) in output.lines().enumerate() {
        let is_match = line.starts_with("error") || line.starts_with("warning");
        if is_match {
            if let Some(prev) = last_printed
                && idx > prev + 1
            {
                if printed >= limit {
                    break;
                }
                println!("--");
                printed += 1;
            }
            if printed >= limit {
                break;
            }
            println!("{line}");
            printed += 1;
            last_printed = Some(idx);
            remaining_after = after;
        } else if remaining_after > 0 {
            if printed >= limit {
                break;
            }
            println!("{line}");
            printed += 1;
            last_printed = Some(idx);
            remaining_after -= 1;
        }
    }
}

fn run_crate_summary(env_cfg: &BatteryEnv, label: &str, manifest: &str, set_om_rustc: bool) -> i32 {
    print!("{label:<24} ");
    let _ = io::stdout().flush();
    let mut cmd = Command::new(&env_cfg.cargo_bin);
    configure_base_command(&mut cmd, env_cfg, set_om_rustc);
    cmd.args(["test", "--manifest-path", manifest]);
    let (status, output) = run_combined(&mut cmd);
    let (passed, failed) = summarize_cargo_test_output(&output);
    println!("passed={passed} failed={failed}");
    status
}

fn run_replay(env_cfg: &BatteryEnv, set_om_rustc: bool) -> (i32, String) {
    let replay_exec = env::var_os("SCARLETT_REPLAY_RUNNER")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            env_cfg
                .repo_root
                .join("rust")
                .join("parity")
                .join("run-rust-anything-app-replay.sh")
        });
    let build_path = env_cfg.target_dir.join("debug").join("dev");
    let ui_dist = env_cfg
        .repo_root
        .join("node_modules")
        .join("mastra")
        .join("dist")
        .join("factory");
    let mut cmd = Command::new(replay_exec);
    configure_base_command(&mut cmd, env_cfg, set_om_rustc);
    cmd.arg("--build")
        .arg(build_path)
        .arg("--port")
        .arg(REPLAY_PORT)
        .arg("--ui-dist")
        .arg(ui_dist)
        .arg("--timeout")
        .arg("120");
    run_combined(&mut cmd)
}

pub fn run_battery_crates(args: &[String]) -> i32 {
    if args.len() > 1 {
        eprintln!("usage: gate-runner battery-crates [REPO_ROOT]");
        return 2;
    }
    let env_cfg = build_env(args.first().map(String::as_str), false);
    let status = run_crate_battery(|label, manifest| {
        let status = run_crate_summary(&env_cfg, label, manifest, false);
        if status != 0 {
            eprintln!("battery-crates: {label} exited with status {status}");
        }
        status
    });
    println!("=== crates done (exit={status})");
    status
}

fn run_crate_battery(mut run: impl FnMut(&str, &str) -> i32) -> i32 {
    let mut first_failure = 0;
    for c in ALL_CRATES {
        let manifest = format!("rust/{c}/Cargo.toml");
        let status = run(c, &manifest);
        if first_failure == 0 {
            first_failure = status;
        }
    }
    let final_status = run("fake-provider", "rust/parity/fake-provider/Cargo.toml");
    if first_failure == 0 {
        final_status
    } else {
        first_failure
    }
}

#[cfg(test)]
mod crate_battery_tests {
    use super::{ALL_CRATES, run_combined, run_crate_battery};
    use std::process::Command;

    #[test]
    fn reports_success_when_every_child_passes() {
        let mut labels = Vec::new();
        let code = run_crate_battery(|label, _| {
            labels.push(label.to_owned());
            0
        });
        assert_eq!(code, 0);
        assert_eq!(labels.len(), ALL_CRATES.len() + 1);
        assert_eq!(labels.last().map(String::as_str), Some("fake-provider"));
    }

    #[test]
    fn retains_missing_command_exit_across_later_successes() {
        let mut invoked = 0;
        let code = run_crate_battery(|_, _| {
            invoked += 1;
            if invoked == 1 {
                let (code, _) = run_combined(&mut Command::new("/dev/null/missing-cargo"));
                code
            } else {
                0
            }
        });
        assert_eq!(code, 127);
        assert_eq!(invoked, ALL_CRATES.len() + 1);
    }

    #[test]
    fn early_failure_needs_no_summary_and_the_last_child_also_counts() {
        assert_eq!(
            run_crate_battery(|label, _| if label == ALL_CRATES[0] { 101 } else { 0 }),
            101
        );
        assert_eq!(
            run_crate_battery(|label, _| if label == "fake-provider" { 101 } else { 0 }),
            101
        );
    }
}

fn finish_battery(
    phases: [i32; 4],
    crates: &[&str],
    include_fake_provider: bool,
    mut run: impl FnMut(&str, &str) -> i32,
) -> i32 {
    let mut status = phases.into_iter().find(|&code| code != 0).unwrap_or(0);
    for label in crates {
        let manifest = format!("rust/{label}/Cargo.toml");
        let code = run(label, &manifest);
        if status == 0 {
            status = code;
        }
    }
    if include_fake_provider {
        let code = run("fake-provider", "rust/parity/fake-provider/Cargo.toml");
        if status == 0 {
            status = code;
        }
    }
    status
}

pub fn run_battery_om(args: &[String]) -> i32 {
    if args.len() > 1 {
        eprintln!("usage: gate-runner battery-om [REPO_ROOT]");
        return 2;
    }
    let env_cfg = build_env(args.first().map(String::as_str), true);

    println!("=== app clippy");
    let mut clippy_cmd = Command::new(&env_cfg.cargo_bin);
    configure_base_command(&mut clippy_cmd, &env_cfg, true);
    clippy_cmd.args([
        "clippy",
        "--manifest-path",
        "rust/app/Cargo.toml",
        "--all-targets",
        "--",
        "-D",
        "warnings",
    ]);
    let (clippy_code, clippy_out) = run_combined(&mut clippy_cmd);
    print_tail(&clippy_out, 3);
    println!("app_clippy_exit={clippy_code}");

    println!("=== app tests");
    let mut app_test_cmd = Command::new(&env_cfg.cargo_bin);
    configure_base_command(&mut app_test_cmd, &env_cfg, true);
    app_test_cmd.args([
        "test",
        "--manifest-path",
        "rust/app/Cargo.toml",
        "--profile",
        "dev",
    ]);
    let (app_test_code, app_test_out) = run_combined(&mut app_test_cmd);
    print_tail(&app_test_out, 4);
    println!("app_tests_exit={app_test_code}");

    println!("=== unit gate");
    let mut unit_cmd = Command::new("rust-anything");
    configure_base_command(&mut unit_cmd, &env_cfg, true);
    unit_cmd.args([
        "gate",
        "rust/review-approval-rs",
        "--json",
        "--held-out-cases",
        "50",
        "--held-out-seed",
        "20261205",
    ]);
    let (unit_code, unit_out) = run_combined(&mut unit_cmd);
    print_tail(&unit_out, 6);
    println!("unit_exit={unit_code}");

    println!("=== replay port={REPLAY_PORT}");
    let (replay_code, replay_out) = run_replay(&env_cfg, true);
    print_tail(&replay_out, 4);
    println!("replay_exit={replay_code}");

    println!("=== crate tests");
    let status = finish_battery(
        [clippy_code, app_test_code, unit_code, replay_code],
        OM_CRATES,
        false,
        |label, manifest| run_crate_summary(&env_cfg, label, manifest, true),
    );
    println!("=== battery done (exit={status})");
    status
}

pub fn run_battery_workflows(args: &[String]) -> i32 {
    if args.len() > 1 {
        eprintln!("usage: gate-runner battery-workflows [REPO_ROOT]");
        return 2;
    }
    let env_cfg = build_env(args.first().map(String::as_str), true);

    println!("=== app clippy");
    let mut clippy_cmd = Command::new(&env_cfg.cargo_bin);
    configure_base_command(&mut clippy_cmd, &env_cfg, false);
    clippy_cmd.args([
        "clippy",
        "--manifest-path",
        "rust/app/Cargo.toml",
        "--profile",
        "dev",
        "--all-targets",
        "--",
        "-D",
        "warnings",
    ]);
    let (clippy_code, clippy_out) = run_combined(&mut clippy_cmd);
    print_clippy_diagnostics(&clippy_out, 3, 30);
    println!("app_clippy_exit={clippy_code}");

    println!("=== app tests");
    let mut app_test_cmd = Command::new(&env_cfg.cargo_bin);
    configure_base_command(&mut app_test_cmd, &env_cfg, false);
    app_test_cmd.args([
        "test",
        "--manifest-path",
        "rust/app/Cargo.toml",
        "--profile",
        "dev",
    ]);
    let (app_test_code, app_test_out) = run_combined(&mut app_test_cmd);
    print_tail(&app_test_out, 4);
    println!("app_tests_exit={app_test_code}");

    println!("=== unit gate");
    let mut unit_cmd = Command::new("rust-anything");
    configure_base_command(&mut unit_cmd, &env_cfg, false);
    unit_cmd.args([
        "gate",
        "rust/review-approval-rs",
        "--json",
        "--held-out-cases",
        "50",
        "--held-out-seed",
        "20261205",
    ]);
    let (unit_code, unit_out) = run_combined(&mut unit_cmd);
    print_tail(&unit_out, 6);
    println!("unit_exit={unit_code}");

    println!("=== replay port={REPLAY_PORT}");
    let (replay_code, replay_out) = run_replay(&env_cfg, false);
    print_tail(&replay_out, 4);
    println!("replay_exit={replay_code}");

    println!("=== crate tests");
    let status = finish_battery(
        [clippy_code, app_test_code, unit_code, replay_code],
        ALL_CRATES,
        true,
        |label, manifest| run_crate_summary(&env_cfg, label, manifest, false),
    );
    println!("=== battery done (exit={status})");
    status
}
#[cfg(test)]
mod parser_tests {
    use super::summarize_cargo_test_output;
    #[test]
    fn ignores_non_summary_output() {
        assert_eq!(
            summarize_cargo_test_output(
                "compiler warning: test result: ok. 99 passed; 0 failed;\ntest result: ok. 3 passed; 0 failed; 0 ignored\ntest result: nonsense. 7 passed; 4 failed;"
            ),
            (3, 0)
        );
    }
    #[test]
    fn requires_both_counts_in_order() {
        assert_eq!(
            summarize_cargo_test_output(
                "test result: ok. 5 passed; missing failed;\ntest result: FAILED. 11 passed; 2 failed; 0 ignored\ntest result: ok. 9 failed; 2 passed;"
            ),
            (11, 2)
        );
    }
    #[test]
    fn cannot_overflow_summary() {
        assert_eq!(
            summarize_cargo_test_output(
                "test result: FAILED. 18446744073709551615 passed; 18446744073709551615 failed;\ntest result: FAILED. 1 passed; 1 failed;"
            ),
            (u64::MAX, u64::MAX)
        );
    }
}

#[cfg(test)]
mod full_battery_status_tests {
    use super::{ALL_CRATES, OM_CRATES, finish_battery};

    #[test]
    fn reports_earliest_phase_failure_and_still_runs_all_children() {
        for phases in [[7, 8, 9, 10], [0, 7, 9, 10], [0, 0, 7, 10], [0, 0, 0, 7]] {
            let mut seen = Vec::new();
            let status = finish_battery(phases, OM_CRATES, false, |label, _| {
                seen.push(label.to_owned());
                101
            });
            assert_eq!(status, 7);
            assert_eq!(seen, OM_CRATES);
        }
    }

    #[test]
    fn reports_a_crate_failure_even_when_the_final_child_passes() {
        let status = finish_battery([0; 4], ALL_CRATES, true, |label, _| match label {
            "app" => 101,
            "factory-turn" => 125,
            _ => 0,
        });
        assert_eq!(status, 101);
    }

    #[test]
    fn reports_a_fake_provider_failure_and_accepts_all_successes() {
        let status = finish_battery([0; 4], ALL_CRATES, true, |label, manifest| {
            if label == "fake-provider" && manifest == "rust/parity/fake-provider/Cargo.toml" {
                127
            } else {
                0
            }
        });
        assert_eq!(status, 127);
        assert_eq!(finish_battery([0; 4], ALL_CRATES, true, |_, _| 0), 0);
    }
}
