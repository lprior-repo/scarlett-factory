use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use serde_json::Value;
use tokio::runtime::Builder;

use replay_runner_rs::plan::ReplayPlan;
use replay_runner_rs::runner::run;

struct Setup {
    base_url: Option<String>,
    db_url: Option<String>,
    server_command: Option<Vec<String>>,
    workdir: Option<PathBuf>,
    result_sql: Option<String>,
    intake_path: Option<String>,
    readiness_path: Option<String>,
    tool_call_event: Option<String>,
    approval_event: Option<String>,
    ready_timeout_ms: Option<u64>,
    ready_poll_ms: Option<u64>,
    stream_timeout_ms: Option<u64>,
    row_wait_ms: Option<u64>,
    intake_body: Option<Value>,
    prepare_path: Option<String>,
    prepare_body: Option<Value>,
    stream_path: Option<String>,
    approval_path: Option<String>,
    approval_body: Option<Value>,
    read_path: Option<String>,
    stream_end_type: Option<String>,
    approval_request_type: Option<String>,
    row_contains: Vec<String>,
}

fn setup() -> Result<Setup, String> {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut setup = Setup {
        base_url: None,
        db_url: None,
        server_command: None,
        workdir: None,
        result_sql: None,
        intake_path: None,
        readiness_path: None,
        tool_call_event: None,
        approval_event: None,
        ready_timeout_ms: None,
        ready_poll_ms: None,
        stream_timeout_ms: None,
        row_wait_ms: None,
        intake_body: None,
        prepare_path: None,
        prepare_body: None,
        stream_path: None,
        approval_path: None,
        approval_body: None,
        read_path: None,
        stream_end_type: None,
        approval_request_type: None,
        row_contains: Vec::new(),
    };
    let mut index = 0;
    while index < args.len() {
        let Some(flag) = args.get(index) else {
            break;
        };
        let value = match args.get(index + 1) {
            Some(value) => value,
            None => return Err(format!("{flag} requires a value")),
        };
        match flag.as_str() {
            "--base-url" => setup.base_url = Some(value.clone()),
            "--db-url" => setup.db_url = Some(value.clone()),
            "--server-command" => {
                setup.server_command = Some(value.split_whitespace().map(str::to_owned).collect())
            }
            "--workdir" => setup.workdir = Some(PathBuf::from(value)),
            "--sql" => setup.result_sql = Some(value.clone()),
            "--intake-path" => setup.intake_path = Some(value.clone()),
            "--readiness-path" => setup.readiness_path = Some(value.clone()),
            "--tool-call-event" => setup.tool_call_event = Some(value.clone()),
            "--approval-event" => setup.approval_event = Some(value.clone()),
            "--ready-timeout-ms" => setup.ready_timeout_ms = Some(parse_u64(flag, value)?),
            "--ready-poll-ms" => setup.ready_poll_ms = Some(parse_u64(flag, value)?),
            "--stream-timeout-ms" => setup.stream_timeout_ms = Some(parse_u64(flag, value)?),
            "--row-wait-ms" => setup.row_wait_ms = Some(parse_u64(flag, value)?),
            "--intake-body" => setup.intake_body = Some(parse_json(flag, value)?),
            "--prepare-path" => setup.prepare_path = Some(value.clone()),
            "--prepare-body" => setup.prepare_body = Some(parse_json(flag, value)?),
            "--stream-path" => setup.stream_path = Some(value.clone()),
            "--approval-path" => setup.approval_path = Some(value.clone()),
            "--approval-body" => setup.approval_body = Some(parse_json(flag, value)?),
            "--read-path" => setup.read_path = Some(value.clone()),
            "--stream-end-type" => setup.stream_end_type = Some(value.clone()),
            "--approval-request-type" => setup.approval_request_type = Some(value.clone()),
            "--row-contains" => setup.row_contains.push(value.clone()),
            other => return Err(format!("unknown flag: {other}")),
        }
        index += 2;
    }
    Ok(setup)
}

fn parse_u64(flag: &str, value: &str) -> Result<u64, String> {
    value
        .parse::<u64>()
        .map_err(|error| format!("{flag} invalid: {error}"))
}

fn parse_json(flag: &str, value: &str) -> Result<Value, String> {
    serde_json::from_str(value).map_err(|error| format!("{flag} invalid: {error}"))
}

fn required<T>(name: &str, value: Option<T>) -> Result<T, String> {
    value.ok_or_else(|| format!("missing required flag: {name}"))
}

fn apply_overrides(plan: &mut ReplayPlan, setup: &Setup) {
    if let Some(value) = &setup.intake_path {
        plan.intake_path = value.clone();
    }
    if let Some(value) = &setup.readiness_path {
        plan.readiness_path = value.clone();
    }
    if let Some(value) = &setup.tool_call_event {
        plan.tool_call_event = value.clone();
    }
    if let Some(value) = &setup.approval_event {
        plan.approval_event = value.clone();
    }
    if let Some(value) = setup.ready_timeout_ms {
        plan.ready_timeout_ms = value;
    }
    if let Some(value) = setup.ready_poll_ms {
        plan.ready_poll_ms = value;
    }
    if let Some(value) = setup.stream_timeout_ms {
        plan.stream_timeout_ms = value;
    }
    if let Some(value) = setup.row_wait_ms {
        plan.row_wait_ms = value;
    }
    if let Some(value) = &setup.intake_body {
        plan.intake_body = value.clone();
    }
    if let Some(value) = &setup.prepare_path {
        plan.prepare_path = Some(value.clone());
    }
    if let Some(value) = &setup.prepare_body {
        plan.prepare_body = Some(value.clone());
    }
    if let Some(value) = &setup.stream_path {
        plan.stream_path = Some(value.clone());
    }
    if let Some(value) = &setup.approval_path {
        plan.approval_path = Some(value.clone());
    }
    if let Some(value) = &setup.approval_body {
        plan.approval_body = Some(value.clone());
    }
    if let Some(value) = &setup.read_path {
        plan.read_path = Some(value.clone());
    }
    if let Some(value) = &setup.stream_end_type {
        plan.stream_end_type = value.clone();
    }
    if let Some(value) = &setup.approval_request_type {
        plan.approval_request_type = value.clone();
    }
    if !setup.row_contains.is_empty() {
        plan.row_contains = setup.row_contains.clone();
    }
}

fn build_plan(setup: &Setup) -> Result<ReplayPlan, String> {
    let base_url = required("--base-url", setup.base_url.clone())?;
    let db_url = required("--db-url", setup.db_url.clone())?;
    let server_command = required("--server-command", setup.server_command.clone())?;
    let workdir = required("--workdir", setup.workdir.clone())?;
    let result_sql = required("--sql", setup.result_sql.clone())?;
    ReplayPlan::new(base_url, db_url, server_command, workdir, result_sql)
        .map_err(|error| error.to_string())
}

fn main() -> ExitCode {
    let setup = match setup() {
        Ok(setup) => setup,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };
    let plan_result = build_plan(&setup);
    let mut plan = match plan_result {
        Ok(plan) => plan,
        Err(error) => {
            eprintln!("invalid plan: {error}");
            return ExitCode::from(2);
        }
    };
    apply_overrides(&mut plan, &setup);
    let runtime = match Builder::new_multi_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("runtime build failed: {error}");
            return ExitCode::from(2);
        }
    };
    let report = runtime.block_on(run(&plan));
    let rendered = match serde_json::to_string_pretty(&report) {
        Ok(rendered) => rendered,
        Err(error) => {
            eprintln!("report render failed: {error}");
            return ExitCode::from(2);
        }
    };
    println!("{rendered}");
    if report.passed {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
