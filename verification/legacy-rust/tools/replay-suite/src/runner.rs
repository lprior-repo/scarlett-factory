use std::collections::BTreeMap;
use std::fmt;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddrV4, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::guard;
use crate::manifest::{ReplayCase, ReplayKind, SuiteManifest};

#[derive(Debug, Clone, Default)]
pub struct RunOptions {
    pub lab_dir: Option<PathBuf>,
    pub recorder_bin: Option<PathBuf>,
    pub candidate_bin: Option<PathBuf>,
    pub test_binary: Option<PathBuf>,
    pub out_dir: Option<PathBuf>,
    pub parity_dir: Option<PathBuf>,
    pub skip_guards: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedCommand {
    pub program: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub stdin_sql_path: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionPlan {
    pub case_id: String,
    pub kind: ReplayKind,
    pub guards: Vec<String>,
    pub sql_steps: Vec<PathBuf>,
    pub commands: Vec<PlannedCommand>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunError {
    pub message: String,
}

impl fmt::Display for RunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for RunError {}

fn run_err(msg: impl Into<String>) -> RunError {
    RunError {
        message: msg.into(),
    }
}

pub fn build_execution_plan(
    manifest: &SuiteManifest,
    case: &ReplayCase,
    opts: &RunOptions,
) -> Result<ExecutionPlan, RunError> {
    let mut guards = Vec::new();
    if case.requires_disposable_db {
        guards.push(format!(
            "disposable_db:{}",
            guard::expected_disposable_db_url(case.pg_port, &case.db_name)
        ));
    }
    if case.requires_loopback_only {
        guards.push("loopback_only:/proc/net/dev".to_owned());
    }
    if opts.lab_dir.is_some() {
        guards.push("lab_no_runtime_env_files".to_owned());
    }
    for port in &case.ports {
        guards.push(format!("port_free:127.0.0.1:{port}"));
    }

    let parity_dir = opts
        .parity_dir
        .clone()
        .unwrap_or_else(|| PathBuf::from("rust/parity"));

    let mut sql_steps = Vec::new();
    for sql_file in &case.sql_files {
        sql_steps.push(parity_dir.join(sql_file));
    }
    for bundle_id in &case.fixture_bundles {
        let bundle = manifest
            .find_fixture(bundle_id)
            .ok_or_else(|| run_err(format!("unknown fixture bundle '{bundle_id}'")))?;
        sql_steps.push(manifest.manifest_dir.join(&bundle.sql_file));
    }
    if let Some(inline_rel) = &case.inline_sql_file {
        sql_steps.push(manifest.manifest_dir.join(inline_rel));
    }

    let home_dir = opts
        .out_dir
        .clone()
        .unwrap_or_else(|| PathBuf::from("/tmp/replay-suite-home"));
    let primary_port = case.ports.first().copied();
    let clean_env = guard::build_clean_env(
        &home_dir,
        case.pg_port,
        &case.db_name,
        primary_port,
        &case.env_vars,
    );

    let mut commands = Vec::new();

    for sql_path in &sql_steps {
        commands.push(PlannedCommand {
            program: "psql".to_owned(),
            args: vec![
                "-Xq".to_owned(),
                "-h".to_owned(),
                "127.0.0.1".to_owned(),
                "-p".to_owned(),
                case.pg_port.to_string(),
                "-U".to_owned(),
                "factory".to_owned(),
                "-d".to_owned(),
                case.db_name.clone(),
                "-v".to_owned(),
                "ON_ERROR_STOP=1".to_owned(),
                "-f".to_owned(),
                sql_path.to_string_lossy().into_owned(),
            ],
            env: clean_env.clone(),
            stdin_sql_path: None,
        });
    }

    match case.kind {
        ReplayKind::CargoTest | ReplayKind::TestBinary => {
            let spec = case
                .cargo_test
                .as_ref()
                .ok_or_else(|| run_err(format!("case '{}' missing cargo_test spec", case.id)))?;
            if let Some(bin) = &opts.test_binary {
                let mut args = vec![spec.test_filter.clone()];
                if spec.ignored {
                    args.push("--ignored".to_owned());
                }
                args.push("--test-threads=1".to_owned());
                args.push("--nocapture".to_owned());
                commands.push(PlannedCommand {
                    program: bin.to_string_lossy().into_owned(),
                    args,
                    env: clean_env,
                    stdin_sql_path: None,
                });
            } else {
                let mut args = vec![
                    "test".to_owned(),
                    "--locked".to_owned(),
                    "--offline".to_owned(),
                    "--manifest-path".to_owned(),
                    spec.manifest_path.clone(),
                ];
                if let Some(pkg) = &spec.package {
                    args.push("-p".to_owned());
                    args.push(pkg.clone());
                }
                if let Some(bin) = &spec.bin {
                    args.push("--bin".to_owned());
                    args.push(bin.clone());
                }
                if !spec.test_filter.is_empty() {
                    args.push(spec.test_filter.clone());
                }
                if spec.ignored {
                    args.push("--".to_owned());
                    args.push("--ignored".to_owned());
                    args.push("--nocapture".to_owned());
                }
                commands.push(PlannedCommand {
                    program: "cargo".to_owned(),
                    args,
                    env: clean_env,
                    stdin_sql_path: None,
                });
            }
        }
        ReplayKind::HttpRecorder => {
            let recorder = opts
                .recorder_bin
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| "rust-anything".to_owned());
            let candidate = opts
                .candidate_bin
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| "candidate".to_owned());
            let lab = opts
                .lab_dir
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| "lab".to_owned());
            let out = opts
                .out_dir
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| "/tmp/replay-suite-out".to_owned());
            let profiles: Vec<String> = if case.profiles.is_empty() {
                vec!["dev".to_owned()]
            } else {
                case.profiles.clone()
            };
            let ready = case
                .ready_probe
                .clone()
                .unwrap_or_else(|| "GET /health".to_owned());
            let timeout = case.ready_timeout_secs.unwrap_or(60).to_string();
            let port_str = primary_port.unwrap_or(4171).to_string();
            let primary_input = case
                .input_files
                .first()
                .map(|f| parity_dir.join(f).to_string_lossy().into_owned())
                .unwrap_or_else(|| {
                    parity_dir
                        .join("inputs.jsonl")
                        .to_string_lossy()
                        .into_owned()
                });

            for profile in profiles {
                let record_dir = format!("{out}/{profile}");
                let mut record_args = vec![
                    "app".to_owned(),
                    "record".to_owned(),
                    record_dir.clone(),
                    "--name".to_owned(),
                    case.id.clone(),
                    "--http".to_owned(),
                    "--no-traps".to_owned(),
                    "--port".to_owned(),
                    port_str.clone(),
                    "--inputs".to_owned(),
                    primary_input.clone(),
                    "--ready".to_owned(),
                    ready.clone(),
                    "--ready-timeout".to_owned(),
                    timeout.clone(),
                    "--json".to_owned(),
                    "--".to_owned(),
                ];
                if profile == "built" {
                    record_args.push("node".to_owned());
                    record_args.push(format!("{lab}/dist/index.mjs"));
                } else {
                    record_args.push("npm".to_owned());
                    record_args.push("--prefix".to_owned());
                    record_args.push(lab.clone());
                    record_args.push("run".to_owned());
                    record_args.push("dev".to_owned());
                }
                let mut orig_env = clean_env.clone();
                orig_env.insert(
                    "SCARLETT_AUTO_REFRESH_PROVIDERS".to_owned(),
                    "false".to_owned(),
                );
                commands.push(PlannedCommand {
                    program: recorder.clone(),
                    args: record_args,
                    env: orig_env,
                    stdin_sql_path: None,
                });

                let mut native_env = clean_env.clone();
                native_env.insert("SCARLETT_PARITY_NATIVE_ONLY".to_owned(), "yes".to_owned());
                commands.push(PlannedCommand {
                    program: recorder.clone(),
                    args: vec![
                        "app".to_owned(),
                        "replay".to_owned(),
                        record_dir,
                        "--build".to_owned(),
                        candidate.clone(),
                        "--json".to_owned(),
                    ],
                    env: native_env,
                    stdin_sql_path: None,
                });
            }
        }
        ReplayKind::HttpDirect => {
            let candidate = opts
                .candidate_bin
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| "candidate".to_owned());
            let mut native_env = clean_env;
            native_env.insert("SCARLETT_PARITY_NATIVE_ONLY".to_owned(), "yes".to_owned());
            commands.push(PlannedCommand {
                program: candidate,
                args: Vec::new(),
                env: native_env,
                stdin_sql_path: None,
            });
        }
        ReplayKind::NodeEval => {
            let input = case
                .input_files
                .first()
                .map(|f| parity_dir.join(f).to_string_lossy().into_owned())
                .unwrap_or_default();
            commands.push(PlannedCommand {
                program: "node".to_owned(),
                args: vec!["--input-type=module".to_owned(), input],
                env: clean_env,
                stdin_sql_path: None,
            });
        }
        ReplayKind::Delegate => {
            let target = case
                .delegate_target
                .clone()
                .unwrap_or_else(|| case.id.clone());
            let candidate = opts
                .candidate_bin
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| "candidate".to_owned());
            let lab = opts
                .lab_dir
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| "lab".to_owned());
            commands.push(PlannedCommand {
                program: "replay-suite".to_owned(),
                args: vec![
                    "delegate".to_owned(),
                    target,
                    "--lab".to_owned(),
                    lab,
                    "--candidate".to_owned(),
                    candidate,
                ],
                env: clean_env,
                stdin_sql_path: None,
            });
        }
        ReplayKind::SessionNullRef => {
            let field = case
                .session_null_ref_field
                .clone()
                .unwrap_or_else(|| "branch".to_owned());
            let mut env = clean_env;
            env.insert("SCARLETT_SESSION_NULL_REF_FIELD".to_owned(), field);
            env.insert("SCARLETT_SESSION_SCENARIO".to_owned(), case.id.clone());
            let candidate = opts
                .candidate_bin
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| "candidate".to_owned());
            commands.push(PlannedCommand {
                program: candidate,
                args: Vec::new(),
                env,
                stdin_sql_path: None,
            });
        }
    }

    Ok(ExecutionPlan {
        case_id: case.id.clone(),
        kind: case.kind.clone(),
        guards,
        sql_steps,
        commands,
    })
}

pub fn enforce_guards(case: &ReplayCase, opts: &RunOptions) -> Result<(), RunError> {
    if opts.skip_guards {
        return Ok(());
    }
    if case.requires_disposable_db {
        guard::check_disposable_db_from_process_env(case.pg_port, &case.db_name)
            .map_err(|e| run_err(e.to_string()))?;
    }
    if case.requires_loopback_only {
        guard::check_loopback_only().map_err(|e| run_err(e.to_string()))?;
    }
    if let Some(lab) = &opts.lab_dir {
        guard::check_lab_no_runtime_env_files(lab).map_err(|e| run_err(e.to_string()))?;
    }
    for &port in &case.ports {
        guard::check_port_available(port).map_err(|e| run_err(e.to_string()))?;
    }
    Ok(())
}

pub fn execute_case(
    manifest: &SuiteManifest,
    case: &ReplayCase,
    opts: &RunOptions,
) -> Result<(), RunError> {
    enforce_guards(case, opts)?;
    let plan = build_execution_plan(manifest, case, opts)?;
    for step in &plan.commands {
        let mut cmd = Command::new(&step.program);
        cmd.args(&step.args)
            .env_clear()
            .envs(&step.env)
            .stdin(Stdio::null());
        let status = cmd.status().map_err(|e| {
            run_err(format!(
                "case '{}' failed to spawn '{}': {e}",
                case.id, step.program
            ))
        })?;
        if !status.success() {
            return Err(run_err(format!(
                "case '{}' command '{}' exited with status {}",
                case.id, step.program, status
            )));
        }
    }
    Ok(())
}

pub fn wait_http_ready(port: u16, path: &str, timeout: Duration) -> Result<u16, RunError> {
    let deadline = Instant::now() + timeout;
    let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, port);
    while Instant::now() < deadline {
        if let Ok(mut stream) = TcpStream::connect_timeout(&addr.into(), Duration::from_millis(250))
        {
            let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
            let req = format!(
                "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
            );
            if stream.write_all(req.as_bytes()).is_ok() {
                let mut buf = [0u8; 256];
                if let Ok(n) = stream.read(&mut buf)
                    && let Ok(head) = std::str::from_utf8(&buf[..n])
                    && let Some(status_line) = head.lines().next()
                    && let Some(code_str) = status_line.split_whitespace().nth(1)
                    && let Ok(code) = code_str.parse::<u16>()
                    && (200..400).contains(&code)
                {
                    return Ok(code);
                }
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(run_err(format!(
        "timed out waiting for HTTP readiness on 127.0.0.1:{port}{path}"
    )))
}

pub fn ensure_executable(path: &Path) -> Result<(), RunError> {
    let meta = std::fs::metadata(path)
        .map_err(|e| run_err(format!("cannot stat {}: {e}", path.display())))?;
    if !meta.is_file() {
        return Err(run_err(format!("not a regular file: {}", path.display())));
    }
    Ok(())
}
