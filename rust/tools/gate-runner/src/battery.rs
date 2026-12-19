use std::env;
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const DEFAULT_REPO_ROOT: &str = "/home/lewis/src/Scarlett";
const DEFAULT_CARGO_HOME: &str = "/cache/cargo-shared";
const DEFAULT_NODE_BIN: &str = "/home/lewis/.local/share/mise/installs/node/26.15.0/bin";
const PARITY_PG_PORT: &str = "59693";
const PG_WORKFLOW_DISPOSABLE_DB: &str = "yes";
const PG_WORKFLOW_TEST_URL: &str =
    "postgres:\x2f\x2ffactory@127.0.0.1:59693/scarlett_pg_workflow_test";
const REPLAY_PORT: &str = "46317";
const FACTORY_CREDENTIAL_ENCRYPTION_KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
const FACTORY_STATE_SECRET: &str = "scarlett-replay-fixture-state-secret-only";

const OM_PACKAGES: &[&str] = &["scarlett-core", "scarlett-runtime"];
const ALL_PACKAGES: &[&str] = &["scarlett-server", "scarlett-core", "scarlett-runtime"];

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

fn cargo_tool(env_cfg: &BatteryEnv) -> Command {
    let mut cmd = Command::new(&env_cfg.cargo_bin);
    cmd.current_dir(&env_cfg.repo_root)
        .env("CARGO_HOME", &env_cfg.cargo_home)
        .env("CARGO_TARGET_DIR", &env_cfg.target_dir)
        .env("PATH", &env_cfg.path_env);
    cmd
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
    let target_dir = repo_root.join("target");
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

fn run_package_summary(
    env_cfg: &BatteryEnv,
    label: &str,
    subcommand: &str,
    packages: &[&str],
    set_om_rustc: bool,
) -> i32 {
    print!("{label:<24} ");
    let _ = io::stdout().flush();
    let mut cmd = cargo_tool(env_cfg);
    configure_base_command(&mut cmd, env_cfg, set_om_rustc);
    cmd.args([subcommand, "--manifest-path", "Cargo.toml"]);
    for package in packages {
        cmd.arg("--package").arg(package);
    }
    if subcommand == "test" {
        cmd.args(["--profile", "dev"]);
    }
    let (status, output) = run_combined(&mut cmd);
    let (passed, failed) = summarize_cargo_test_output(&output);
    println!("passed={passed} failed={failed}");
    status
}

fn parse_replay_database_url(url: &str) -> Result<(String, String), String> {
    let (scheme, rest) = url
        .split_once("://")
        .ok_or_else(|| "replay database URL must use postgres://".to_owned())?;
    if !matches!(scheme, "postgres" | "postgresql") {
        return Err("replay database URL must use postgres://".to_owned());
    }
    let (authority, path) = rest
        .split_once('/')
        .ok_or_else(|| "replay database URL must name scarlett_rust_parity".to_owned())?;
    if path != "scarlett_rust_parity"
        || authority.contains('/')
        || authority.contains('?')
        || authority.contains('#')
    {
        return Err("replay database URL must target scarlett_rust_parity".to_owned());
    }
    let (user, host_port) = authority
        .rsplit_once('@')
        .map_or(("factory", authority), |(user, host)| (user, host));
    if user != "factory" || host_port.contains('@') {
        return Err(
            "replay database URL must use the test-only factory role without a password".to_owned(),
        );
    }
    let (host, port) = if let Some(rest) = host_port.strip_prefix("[::1]:") {
        ("[::1]", rest)
    } else {
        host_port
            .rsplit_once(':')
            .ok_or_else(|| "replay database URL must specify a loopback port".to_owned())?
    };
    if !matches!(host, "127.0.0.1" | "[::1]") || !port.parse::<u16>().is_ok_and(|port| port != 0) {
        return Err("replay database URL must specify a loopback host and valid port".to_owned());
    }
    Ok((url.to_owned(), port.to_owned()))
}

#[cfg(test)]
mod replay_isolation_tests {
    use super::{parse_replay_database_url, validate_fixture_name};

    #[test]
    fn replay_url_must_name_the_passwordless_loopback_fixture_database() {
        assert_eq!(
            parse_replay_database_url("postgres://factory@127.0.0.1:55451/scarlett_rust_parity"),
            Ok((
                "postgres://factory@127.0.0.1:55451/scarlett_rust_parity".to_owned(),
                "55451".to_owned(),
            ))
        );
        for url in [
            "postgres://factory:password@127.0.0.1:55451/scarlett_rust_parity",
            "postgres://factory@db.example.com:55451/scarlett_rust_parity",
            "postgres://factory@127.0.0.1:0/scarlett_rust_parity",
            "postgres://factory@127.0.0.1:55451/production",
            "postgres://factory@127.0.0.1:55451/scarlett_rust_parity?sslmode=require",
        ] {
            assert!(parse_replay_database_url(url).is_err(), "{url}");
        }
    }

    #[test]
    fn replay_fixture_passthrough_is_allowlisted() {
        assert!(validate_fixture_name("GITHUB_APP_PRIVATE_KEY"));
        assert!(validate_fixture_name("MASTRACODE_PUBLIC_URL"));
        assert!(!validate_fixture_name("AWS_SECRET_ACCESS_KEY"));
        assert!(!validate_fixture_name("PGPASSWORD"));
        assert!(!validate_fixture_name("DATABASE_URL"));
    }
}
fn replay_database_url() -> Result<(String, String), String> {
    let url = env::var("SCARLETT_REPLAY_FIXTURE_DATABASE_URL").map_err(|_| {
        "set SCARLETT_REPLAY_FIXTURE_DATABASE_URL to a loopback disposable URL".to_owned()
    })?;
    parse_replay_database_url(&url)
}

fn validate_fixture_name(name: &str) -> bool {
    if name.is_empty()
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_')
    {
        return false;
    }
    matches!(
        name,
        "GITHUB_APP_ID"
            | "GITHUB_APP_PRIVATE_KEY"
            | "GITHUB_APP_CLIENT_ID"
            | "GITHUB_APP_CLIENT_SECRET"
            | "GITHUB_APP_SLUG"
            | "GITHUB_APP_WEBHOOK_SECRET"
            | "GITHUB_APP_INSTALLATION_ID"
            | "GITHUB_ACCESS_TOKEN"
            | "GITLAB_TOKEN"
            | "GITLAB_URL"
            | "GITLAB_ACCESS_TOKEN"
            | "GITLAB_ACCESS_TOKEN_TYPE"
            | "GITLAB_BASE_URL"
            | "GITLAB_WEBHOOK_SECRET"
            | "SCARLETT_PARITY_LOCAL_GITLAB_STATUS"
            | "MASTRACODE_PUBLIC_URL"
            | "MASTRACODE_UI_DIST"
            | "MASTRA_FACTORY_MCP_AUTHORIZATION_SERVER"
            | "SCARLETT_PARITY_GITLAB_STATUS_PORT"
    )
}

fn configure_replay_environment(cmd: &mut Command, env_cfg: &BatteryEnv) -> Result<(), String> {
    if env::var("SCARLETT_PARITY_DISPOSABLE_DB").as_deref() != Ok("yes") {
        return Err(
            "set SCARLETT_PARITY_DISPOSABLE_DB=yes to enable isolated app replay".to_owned(),
        );
    }
    let (database_url, port) = replay_database_url()?;
    let mut path = OsString::from(DEFAULT_NODE_BIN);
    if !env_cfg.path_env.is_empty() {
        path.push(":");
        path.push(&env_cfg.path_env);
    }
    cmd.current_dir(&env_cfg.repo_root)
        .env_clear()
        .env("PATH", path)
        .env(
            "HOME",
            env::var_os("HOME").unwrap_or_else(|| OsString::from("/tmp")),
        )
        .env("TMPDIR", "/tmp")
        .env("CARGO_HOME", &env_cfg.cargo_home)
        .env("CARGO_TARGET_DIR", &env_cfg.target_dir)
        .env("SCARLETT_CARGO", &env_cfg.cargo_bin)
        .env("SCARLETT_RUSTC", &env_cfg.rustc_bin)
        .env("DATABASE_URL", database_url)
        .env("PGHOST", "127.0.0.1")
        .env("PGPORT", &port)
        .env("PGUSER", "factory")
        .env("PGPASSWORD", "")
        .env("SCARLETT_PARITY_DISPOSABLE_DB", "yes")
        .env("SCARLETT_PARITY_NATIVE_ONLY", "yes")
        .env("MASTRA_TELEMETRY_DISABLED", "1")
        .env(
            "FACTORY_CREDENTIAL_ENCRYPTION_KEY",
            FACTORY_CREDENTIAL_ENCRYPTION_KEY,
        )
        .env("FACTORY_STATE_SECRET", FACTORY_STATE_SECRET)
        .env("SCARLETT_REPLAY_PG_PORT", &port)
        .env("MASTRA_AUTO_REFRESH_PROVIDERS", "false")
        .env("MASTRA_SKIP_DOTENV", "true")
        .env(
            "MASTRACODE_UI_DIST",
            env::var_os("SCARLETT_REPLAY_FIXTURE_MASTRACODE_UI_DIST")
                .map(PathBuf::from)
                .unwrap_or_else(|| env_cfg.repo_root.join("node_modules/mastra/dist/factory")),
        );
    for (name, value) in env::vars_os() {
        let Some(name) = name.to_str() else { continue };
        let Some(name) = name.strip_prefix("SCARLETT_REPLAY_FIXTURE_") else {
            continue;
        };
        if !validate_fixture_name(name) {
            return Err(format!(
                "unsupported replay fixture variable: SCARLETT_REPLAY_FIXTURE_{name}"
            ));
        }
        cmd.env(name, value);
    }
    Ok(())
}

fn run_replay(env_cfg: &BatteryEnv, set_om_rustc: bool) -> (i32, String) {
    let replay_manifest = env_cfg.repo_root.join("rust/app-cases/rust-anything.json");
    if !replay_manifest.is_file() {
        return (
            2,
            format!(
                "replay unavailable: saved Rust Anything app cases missing at {}\n",
                replay_manifest.display()
            ),
        );
    }
    let replay_exec = env::var_os("SCARLETT_REPLAY_RUNNER")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("rust-anything"));
    let mut cmd = Command::new(replay_exec);
    if let Err(error) = configure_replay_environment(&mut cmd, env_cfg) {
        return (2, format!("replay refused: {error}\n"));
    }

    let mut build_cmd = cargo_tool(env_cfg);
    configure_base_command(&mut build_cmd, env_cfg, set_om_rustc);
    build_cmd.args([
        "build",
        "--locked",
        "--package",
        "scarlett-server",
        "--bin",
        "dev",
    ]);
    let (build_status, build_output) = run_combined(&mut build_cmd);
    if build_status != 0 {
        return (build_status, build_output);
    }

    let build_path = env_cfg.target_dir.join("debug").join("dev");
    cmd.args(["app", "replay", ".", "--build"])
        .arg(build_path)
        .arg("--port")
        .arg(REPLAY_PORT)
        .arg("--timeout")
        .arg("120")
        .arg("--json");
    run_combined(&mut cmd)
}

fn run_standalone_test(
    env_cfg: &BatteryEnv,
    label: &str,
    manifest: &str,
    set_om_rustc: bool,
) -> i32 {
    print!("{label:<24} ");
    let _ = io::stdout().flush();
    let mut cmd = cargo_tool(env_cfg);
    configure_base_command(&mut cmd, env_cfg, set_om_rustc);
    cmd.args(["test", "--manifest-path", manifest]);
    let (status, output) = run_combined(&mut cmd);
    let (passed, failed) = summarize_cargo_test_output(&output);
    println!("passed={passed} failed={failed}");
    status
}

pub fn run_battery_crates(args: &[String]) -> i32 {
    if args.len() > 1 {
        eprintln!("usage: gate-runner battery-crates [REPO_ROOT]");
        return 2;
    }
    let env_cfg = build_env(args.first().map(String::as_str), false);
    let status = run_crate_battery(|label, packages| {
        let child_status = if label == "fake-provider" {
            run_standalone_test(
                &env_cfg,
                label,
                "rust/parity/fake-provider/Cargo.toml",
                false,
            )
        } else {
            run_package_summary(&env_cfg, label, "test", packages, false)
        };
        if child_status != 0 {
            eprintln!("battery-crates: {label} exited with status {child_status}");
        }
        child_status
    });
    println!("=== crates done (exit={status})");
    status
}

fn run_crate_battery(mut run: impl FnMut(&str, &[&str]) -> i32) -> i32 {
    let workspace_status = run("workspace", ALL_PACKAGES);
    let fake_provider_status = run("fake-provider", &[]);
    if workspace_status == 0 {
        fake_provider_status
    } else {
        workspace_status
    }
}

#[cfg(test)]
mod crate_battery_tests {
    use super::{ALL_PACKAGES, run_combined, run_crate_battery};
    use std::process::Command;

    #[test]
    fn consolidates_workspace_packages_and_runs_the_standalone_provider() {
        let mut calls = Vec::new();
        let code = run_crate_battery(|label, packages| {
            calls.push((
                label.to_owned(),
                packages
                    .iter()
                    .copied()
                    .map(str::to_owned)
                    .collect::<Vec<_>>(),
            ));
            0
        });
        assert_eq!(code, 0);
        assert_eq!(
            calls,
            vec![
                (
                    "workspace".to_owned(),
                    ALL_PACKAGES.iter().copied().map(str::to_owned).collect()
                ),
                ("fake-provider".to_owned(), Vec::new()),
            ]
        );
    }

    #[test]
    fn preserves_workspace_failure_across_later_provider_success() {
        let mut calls = 0;
        let code = run_crate_battery(|label, _| {
            calls += 1;
            if label == "workspace" {
                let (code, _) = run_combined(&mut Command::new("/dev/null/missing-cargo"));
                code
            } else {
                0
            }
        });
        assert_eq!(code, 127);
        assert_eq!(calls, 2);
    }

    #[test]
    fn reports_either_group_failure() {
        assert_eq!(
            run_crate_battery(|label, _| if label == "workspace" { 101 } else { 0 }),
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
    packages: &[&str],
    include_fake_provider: bool,
    mut run: impl FnMut(&str, &[&str]) -> i32,
) -> i32 {
    let mut status = phases.into_iter().find(|&code| code != 0).unwrap_or(0);
    let workspace_status = run("workspace", packages);
    if status == 0 {
        status = workspace_status;
    }
    if include_fake_provider {
        let fake_provider_status = run("fake-provider", &[]);
        if status == 0 {
            status = fake_provider_status;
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

    println!("=== server clippy");
    let mut clippy_cmd = cargo_tool(&env_cfg);
    configure_base_command(&mut clippy_cmd, &env_cfg, true);
    clippy_cmd.args([
        "clippy",
        "--manifest-path",
        "Cargo.toml",
        "--package",
        "scarlett-server",
        "--all-targets",
        "--",
        "-D",
        "warnings",
    ]);
    let (clippy_code, clippy_out) = run_combined(&mut clippy_cmd);
    print_tail(&clippy_out, 3);
    println!("server_clippy_exit={clippy_code}");

    println!("=== server tests");
    let server_test_code =
        run_package_summary(&env_cfg, "server", "test", &["scarlett-server"], true);

    println!("=== core/runtime tests");
    let core_runtime_code =
        run_package_summary(&env_cfg, "core/runtime", "test", OM_PACKAGES, true);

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

    let status = [
        clippy_code,
        server_test_code,
        unit_code,
        replay_code,
        core_runtime_code,
    ]
    .into_iter()
    .find(|&code| code != 0)
    .unwrap_or(0);
    println!("=== battery done (exit={status})");
    status
}

pub fn run_battery_workflows(args: &[String]) -> i32 {
    if args.len() > 1 {
        eprintln!("usage: gate-runner battery-workflows [REPO_ROOT]");
        return 2;
    }
    let env_cfg = build_env(args.first().map(String::as_str), true);

    println!("=== workspace clippy");
    let mut clippy_cmd = cargo_tool(&env_cfg);
    configure_base_command(&mut clippy_cmd, &env_cfg, false);
    clippy_cmd.args(["clippy", "--manifest-path", "Cargo.toml"]);
    for package in ALL_PACKAGES {
        clippy_cmd.arg("--package").arg(package);
    }
    clippy_cmd.args(["--profile", "dev", "--all-targets", "--", "-D", "warnings"]);
    let (clippy_code, clippy_out) = run_combined(&mut clippy_cmd);
    print_clippy_diagnostics(&clippy_out, 3, 30);
    println!("workspace_clippy_exit={clippy_code}");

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

    println!("=== workspace package tests");
    let status = finish_battery(
        [clippy_code, unit_code, replay_code, 0],
        ALL_PACKAGES,
        true,
        |label, packages| {
            if label == "fake-provider" {
                println!("=== fake-provider tests");
                run_standalone_test(
                    &env_cfg,
                    label,
                    "rust/parity/fake-provider/Cargo.toml",
                    false,
                )
            } else {
                run_package_summary(&env_cfg, label, "test", packages, false)
            }
        },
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
    use super::{ALL_PACKAGES, OM_PACKAGES, finish_battery};

    #[test]
    fn reports_earliest_phase_failure_and_still_runs_all_children() {
        for phases in [[7, 8, 9, 10], [0, 7, 9, 10], [0, 0, 7, 10], [0, 0, 0, 7]] {
            let mut seen = Vec::new();
            let status = finish_battery(phases, OM_PACKAGES, false, |label, packages| {
                seen.push((
                    label.to_owned(),
                    packages
                        .iter()
                        .copied()
                        .map(str::to_owned)
                        .collect::<Vec<_>>(),
                ));
                101
            });
            assert_eq!(status, 7);
            assert_eq!(
                seen,
                vec![(
                    "workspace".to_owned(),
                    OM_PACKAGES
                        .iter()
                        .copied()
                        .map(str::to_owned)
                        .collect::<Vec<_>>()
                )]
            );
        }
    }

    #[test]
    fn reports_a_crate_failure_even_when_the_final_child_passes() {
        let status = finish_battery([0; 4], ALL_PACKAGES, true, |label, _| match label {
            "workspace" => 101,
            "fake-provider" => 125,
            _ => 0,
        });
        assert_eq!(status, 101);
    }

    #[test]
    fn reports_a_fake_provider_failure_and_accepts_all_successes() {
        let status = finish_battery([0; 4], ALL_PACKAGES, true, |label, packages| {
            if label == "fake-provider" && packages.is_empty() {
                127
            } else {
                0
            }
        });
        assert_eq!(status, 127);
        assert_eq!(finish_battery([0; 4], ALL_PACKAGES, true, |_, _| 0), 0);
    }
}
