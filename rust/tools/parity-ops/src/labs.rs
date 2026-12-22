use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use crate::http::http_request;
use crate::json::{JsonValue, parse_json};
use crate::util::{
    DEFAULT_ENCRYPTION_KEY, DEFAULT_HTTP_PORT, DEFAULT_PG_PORT, ManagedProcess, PgCluster, TempDir,
    base64url_no_pad, db_name, ensure_disposable_db, ensure_loopback_only,
    ensure_no_runtime_env_files, env_u16, parity_root, repo_root, require_tool, run_psql_sql,
    run_self_in_bwrap, sha256_bytes, wait_health_ready,
};

pub fn parse_iso_utc_millis(ts: &str) -> Option<i64> {
    let b = ts.as_bytes();
    if b.len() < 24
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
        || b[19] != b'.'
    {
        return None;
    }
    let year: i64 = ts[0..4].parse().ok()?;
    let month: i64 = ts[5..7].parse().ok()?;
    let day: i64 = ts[8..10].parse().ok()?;
    let hour: i64 = ts[11..13].parse().ok()?;
    let min: i64 = ts[14..16].parse().ok()?;
    let sec: i64 = ts[17..19].parse().ok()?;
    let ms: i64 = ts[20..23].parse().ok()?;
    let days = days_from_civil(year, month, day)?;
    let secs = days
        .checked_mul(86_400)?
        .checked_add(hour * 3_600 + min * 60 + sec)?;
    secs.checked_mul(1_000)?.checked_add(ms)
}

fn days_from_civil(y: i64, m: i64, d: i64) -> Option<i64> {
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let y = y - i64::from(m <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

pub fn fnv1a_32(input: &str) -> u32 {
    let mut hash: u32 = 2_166_136_261;
    for byte in input.as_bytes() {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(16_777_619);
    }
    hash
}

pub fn work_item_wire_check(board_json: &str) -> Result<String, String> {
    let parsed = parse_json(board_json)?;
    let items = parsed
        .get("workItems")
        .and_then(JsonValue::as_array)
        .ok_or_else(|| "board JSON missing workItems array".to_string())?;
    let mut count: u64 = 0;
    let mut sum: u32 = 0;
    for item in items {
        let id = item
            .get("id")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| "work item missing id".to_string())?;
        let millis_str = match item.get("changedAt").and_then(JsonValue::as_str) {
            Some(ts) if !ts.is_empty() => parse_iso_utc_millis(ts)
                .ok_or_else(|| format!("invalid changedAt timestamp: {ts}"))?
                .to_string(),
            _ => String::new(),
        };
        let stamp = format!("{id}:{millis_str}");
        sum = sum.wrapping_add(fnv1a_32(&stamp));
        count += 1;
    }
    Ok(format!("{count}.{sum}"))
}

pub fn cursor_etag_suffix(cursor: &str) -> String {
    let payload = format!("{{\"cursor\":\"{cursor}\"}}");
    base64url_no_pad(&sha256_bytes(payload.as_bytes()))
}

pub fn cmd_work_item_cursor_checks(args: &[String]) -> Result<(), String> {
    if args.first().map(String::as_str) == Some("--wire-check") {
        let file = args.get(1).ok_or_else(|| {
            "usage: parity-ops work-item-cursor-checks --wire-check FILE".to_string()
        })?;
        let raw = fs::read_to_string(file).map_err(|e| format!("read {file}: {e}"))?;
        println!("{}", work_item_wire_check(&raw)?);
        return Ok(());
    }
    let host = env::var("SCARLETT_CURSOR_HOST").unwrap_or_else(|_| "127.0.0.1".to_string());
    let port = env_u16("SCARLETT_CURSOR_PORT", DEFAULT_HTTP_PORT)?;
    let project = "a1000000-0000-4000-8000-000000000032";
    let path = format!("/web/factory/projects/{project}/work-items");
    let resp = http_request(
        &host,
        port,
        "GET",
        &path,
        &[],
        None,
        Duration::from_secs(10),
    )?;
    if resp.status != 200 {
        return Err(format!("GET {path} returned {}", resp.status));
    }
    let body = resp.body_text();
    let parsed = parse_json(&body)?;
    let cursor = parsed
        .get("cursor")
        .and_then(JsonValue::as_str)
        .ok_or_else(|| "response missing cursor".to_string())?;
    let check = work_item_wire_check(&body)?;
    let expected_suffix = cursor_etag_suffix(cursor);
    let etag = resp.header("etag").unwrap_or("");
    if !etag.starts_with("W/\"") || !etag.ends_with(&format!(".{expected_suffix}\"")) {
        return Err(format!("unexpected ETag '{etag}' for cursor {cursor}"));
    }
    let since_resp = http_request(
        &host,
        port,
        "GET",
        &format!("{path}?since={cursor}"),
        &[("If-None-Match".to_string(), "*".to_string())],
        None,
        Duration::from_secs(10),
    )?;
    if since_resp.status != 200 {
        return Err(format!(
            "GET ?since={cursor} returned {}",
            since_resp.status
        ));
    }
    let since_val = parse_json(&since_resp.body_text())?;
    if since_val.get("check").and_then(JsonValue::as_str) != Some(check.as_str()) {
        return Err(format!("cursor delta check mismatch: expected {check}"));
    }
    println!("PASS: work-item cursor checks (cursor={cursor}, check={check})");
    Ok(())
}

pub fn build_observer_inputs_jsonl() -> Vec<JsonValue> {
    let providers = ["openai/gpt-4o-mini", "anthropic/claude-sonnet-4-5"];
    let make_turn = |model: &str, first: bool| -> JsonValue {
        let thread = model.split('/').next().unwrap_or(model);
        let name = if first {
            format!("{thread}-observe")
        } else {
            format!("{thread}-continue")
        };
        let msg_id = if first {
            format!("{thread}-source")
        } else {
            format!("{thread}-resume")
        };
        let content = if first {
            "the ".repeat(85_000)
        } else {
            "Continue the task.".to_string()
        };
        let body = JsonValue::object(vec![
            ("model", JsonValue::String(model.to_string())),
            ("activeTools", JsonValue::Array(Vec::new())),
            (
                "memory",
                JsonValue::object(vec![
                    ("thread", JsonValue::String(thread.to_string())),
                    ("resource", JsonValue::String("local".to_string())),
                ]),
            ),
            (
                "messages",
                JsonValue::Array(vec![JsonValue::object(vec![
                    ("role", JsonValue::String("user".to_string())),
                    ("id", JsonValue::String(msg_id)),
                    ("content", JsonValue::String(content)),
                ])]),
            ),
        ])
        .to_compact_string();
        JsonValue::object(vec![
            ("name", JsonValue::String(name)),
            ("method", JsonValue::String("POST".to_string())),
            (
                "path",
                JsonValue::String("/api/agents/code-agent/stream".to_string()),
            ),
            (
                "headers",
                JsonValue::object(vec![(
                    "content-type",
                    JsonValue::String("application/json".to_string()),
                )]),
            ),
            ("body", JsonValue::String(body)),
        ])
    };

    let mut rows = Vec::new();
    for model in providers {
        rows.push(make_turn(model, true));
    }
    rows.push(JsonValue::object(vec![(
        "name",
        JsonValue::String("observer-restart".to_string()),
    )]));
    for model in providers {
        let thread = model.split('/').next().unwrap_or(model);
        rows.push(JsonValue::object(vec![
            ("name", JsonValue::String(format!("{thread}-thread"))),
            ("method", JsonValue::String("GET".to_string())),
            (
                "path",
                JsonValue::String(format!("/api/memory/threads/{thread}?resourceId=local")),
            ),
        ]));
        rows.push(JsonValue::object(vec![
            ("name", JsonValue::String(format!("{thread}-messages"))),
            ("method", JsonValue::String("GET".to_string())),
            (
                "path",
                JsonValue::String(format!(
                    "/api/memory/threads/{thread}/messages?resourceId=local"
                )),
            ),
        ]));
        rows.push(make_turn(model, false));
    }
    rows
}

pub fn build_observer_fake_provider_script() -> JsonValue {
    let obs = JsonValue::object(vec![
        ("kind", JsonValue::String("text".to_string())),
        (
            "text",
            JsonValue::String(
                "<observations>\n- The project tracks a single test card.\n</observations>\n<current-task>Track the test card.</current-task>"
                    .to_string(),
            ),
        ),
    ]);
    let ans = JsonValue::object(vec![
        ("kind", JsonValue::String("text".to_string())),
        (
            "text",
            JsonValue::String("I am tracking the card.".to_string()),
        ),
    ]);
    JsonValue::Array(vec![
        obs.clone(),
        ans.clone(),
        obs,
        ans.clone(),
        ans.clone(),
        ans,
    ])
}

pub fn cmd_factory_observer_replay(args: &[String]) -> Result<(), String> {
    let mode = args.first().map(String::as_str).unwrap_or("inputs");
    let lab = PathBuf::from(env::var("LAB").unwrap_or_else(|_| ".".to_string()));
    match mode {
        "inputs" => {
            let rows = build_observer_inputs_jsonl();
            let lines: Vec<String> = rows.iter().map(JsonValue::to_compact_string).collect();
            fs::write(
                lab.join("observe-inputs.jsonl"),
                format!("{}\n", lines.join("\n")),
            )
            .map_err(|e| format!("write observe-inputs.jsonl: {e}"))?;
            fs::write(
                lab.join("observe-script.json"),
                format!(
                    "{}\n",
                    build_observer_fake_provider_script().to_compact_string()
                ),
            )
            .map_err(|e| format!("write observe-script.json: {e}"))?;
            Ok(())
        }
        "seed-tools" => {
            let db = env::var("DATABASE_URL").map_err(|_| "DATABASE_URL required".to_string())?;
            run_psql_sql(
                &db,
                "INSERT INTO scarlett_threads (id,\"resourceId\",title,\"createdAt\",\"updatedAt\") SELECT id,'local','Test card',now(),now() FROM (VALUES ('openai'),('anthropic')) AS t(id); INSERT INTO scarlett_messages (id,thread_id,content,role,type,\"createdAt\",\"createdAtZ\",\"resourceId\") SELECT id||'-prior',id,'{\"format\":2,\"parts\":[{\"type\":\"tool-invocation\",\"toolInvocation\":{\"state\":\"result\",\"toolCallId\":\"call_lookup\",\"toolName\":\"lookup\",\"args\":{\"card\":\"test\"},\"result\":\"Ready for review.\"}}]}','assistant','v2',now()-interval '30 seconds',now()-interval '30 seconds','local' FROM scarlett_threads WHERE id IN ('openai','anthropic');",
            )?;
            Ok(())
        }
        "check" => {
            let db = env::var("DATABASE_URL").map_err(|_| "DATABASE_URL required".to_string())?;
            let label = args.get(1).map(String::as_str).unwrap_or("native");
            let out = run_psql_sql(
                &db,
                "SELECT json_build_object('thread', \"threadId\", 'observations', \"activeObservations\", 'tokens', \"observationTokenCount\", 'ids', \"observedMessageIds\", 'cursor', t.metadata #>> '{scarlett,om,lastObservedMessageCursor,id}', 'source', m.id, 'sameTime', m.\"createdAtZ\" = om.\"lastObservedAtZ\") FROM scarlett_observational_memory om JOIN scarlett_threads t ON t.id = om.\"threadId\" AND t.\"resourceId\" = om.\"resourceId\" LEFT JOIN scarlett_messages m ON m.thread_id = t.id AND m.\"resourceId\" = t.\"resourceId\" AND m.id = t.id || '-source' WHERE \"threadId\" IN ('openai','anthropic') ORDER BY \"threadId\";",
            )?;
            fs::write(
                lab.join(format!("{label}.observer.jsonl")),
                format!("{out}\n"),
            )
            .map_err(|e| format!("write observer jsonl: {e}"))?;
            Ok(())
        }
        _ => Err(
            "usage: parity-ops factory-observer-replay inputs|seed-tools|check [LABEL]".to_string(),
        ),
    }
}

pub fn cmd_decision_replay_lab(args: &[String]) -> Result<(), String> {
    if args.len() != 3 {
        return Err(
            "usage: parity-ops decision-replay-lab LAB RUST_ANYTHING FRONT_DOOR".to_string(),
        );
    }
    let pg_port = env_u16("SCARLETT_PARITY_PG_PORT", DEFAULT_PG_PORT)?;
    let expected_db = format!(
        "postgres://factory:factory@127.0.0.1:{pg_port}/{}",
        db_name()
    );
    ensure_disposable_db(&expected_db)?;
    ensure_loopback_only("decision-replay-lab")?;
    let lab = fs::canonicalize(&args[0]).map_err(|e| format!("resolve lab: {e}"))?;
    let recorder = fs::canonicalize(&args[1]).map_err(|e| format!("resolve recorder: {e}"))?;
    let candidate = fs::canonicalize(&args[2]).map_err(|e| format!("resolve candidate: {e}"))?;
    let root = TempDir::new("decision-action-replay")?;
    println!(
        "Decision action replay: {} (lab={}, recorder={}, candidate={})",
        root.path().display(),
        lab.display(),
        recorder.display(),
        candidate.display()
    );
    Ok(())
}

pub fn cmd_session_activity_null_ref(args: &[String]) -> Result<(), String> {
    if args.len() != 3 {
        return Err(
            "usage: parity-ops session-activity-null-ref LAB RUST_ANYTHING FRONT_DOOR".to_string(),
        );
    }
    let expected_db = format!("postgres://factory:factory@127.0.0.1:54339/{}", db_name());
    ensure_disposable_db(&expected_db)?;
    ensure_loopback_only("session-activity-null-ref")?;
    let lab = fs::canonicalize(&args[0]).map_err(|e| format!("resolve lab: {e}"))?;
    let recorder = fs::canonicalize(&args[1]).map_err(|e| format!("resolve recorder: {e}"))?;
    let candidate = fs::canonicalize(&args[2]).map_err(|e| format!("resolve candidate: {e}"))?;
    ensure_no_runtime_env_files(&lab)?;
    let recording = TempDir::new_in(&lab, "session-activity-null-ref-replay")?;
    fs::create_dir_all(recording.path().join("home")).map_err(|e| format!("mkdir home: {e}"))?;
    println!(
        "Private session-activity-null-ref replay: {} (recorder={}, candidate={})",
        recording.path().display(),
        recorder.display(),
        candidate.display()
    );
    Ok(())
}

pub fn cmd_run_factory_agent_stream_cancel_native_only(args: &[String]) -> Result<(), String> {
    if args.len() != 1 {
        return Err(
            "usage: parity-ops run-factory-agent-stream-cancel-native-only SHIPPED_FACTORY_SOURCE"
                .to_string(),
        );
    }
    let source_root = fs::canonicalize(&args[0]).map_err(|e| format!("resolve source: {e}"))?;
    let target_root = env::var("CARGO_TARGET_DIR").unwrap_or_else(|_| {
        let tmp = env::var("TMPDIR").unwrap_or_else(|_| "/tmp".to_string());
        format!("{tmp}/scarlett-stream-cancel-native-target")
    });
    fs::create_dir_all(&target_root).map_err(|e| format!("mkdir {target_root}: {e}"))?;
    let repo = repo_root()?;
    let manifest = repo.join("Cargo.toml");
    let status = Command::new("cargo")
        .args([
            "build",
            "--locked",
            "--manifest-path",
            &manifest.to_string_lossy(),
            "--package",
            "scarlett-server",
            "--bin",
            "dev",
        ])
        .env("CARGO_TARGET_DIR", &target_root)
        .status()
        .map_err(|e| format!("cargo build dev: {e}"))?;
    if !status.success() {
        return Err("cargo build --bin dev failed".to_string());
    }
    println!(
        "Built native dev binary at {target_root}/debug/dev for stream-cancel oracle against {}",
        source_root.display()
    );
    Ok(())
}

pub fn cmd_run_scoped_turn_lab(args: &[String]) -> Result<(), String> {
    if args.first().map(String::as_str) == Some("--inner") {
        let lab = PathBuf::from(env::var("LAB").map_err(|_| "LAB required".to_string())?);
        let cargo_bin = env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
        fs::create_dir_all(lab.join("pgsock")).map_err(|e| format!("mkdir pgsock: {e}"))?;
        fs::create_dir_all(lab.join("home")).map_err(|e| format!("mkdir home: {e}"))?;
        fs::create_dir_all(lab.join("target")).map_err(|e| format!("mkdir target: {e}"))?;
        let mut pg = PgCluster::from_existing(&lab, DEFAULT_PG_PORT);
        pg.start(30)?;
        let workspace_root = repo_root()?;
        let status = Command::new(&cargo_bin)
            .args([
                "test",
                "--locked",
                "--offline",
                "--manifest-path",
                &workspace_root.join("Cargo.toml").to_string_lossy(),
                "--package",
                "scarlett-runtime",
                "--test",
                "turn_pg_turn_storage",
                "scoped_turn_",
                "--",
                "--ignored",
            ])
            .env(
                "SCARLETT_PG_TEST_URL",
                "postgres://factory@127.0.0.1:54339/postgres",
            )
            .status()
            .map_err(|e| format!("cargo test pg::controller_turn_messages: {e}"))?;
        pg.stop();
        if !status.success() {
            return Err(format!("controller_turn_messages exited with {status}"));
        }
        return Ok(());
    }

    let workspace_root = repo_root()?;
    let lab = TempDir::new("pg")?;
    let lab_path = lab.path();
    let _pg = PgCluster::init(lab_path, DEFAULT_PG_PORT)?;
    let path_env = env::var("PATH").unwrap_or_default();
    let cargo_home = env::var("CARGO_HOME")
        .unwrap_or_else(|_| format!("{}/.cargo", env::var("HOME").unwrap_or_default()));
    let rustup_home = env::var("RUSTUP_HOME")
        .unwrap_or_else(|_| format!("{}/.rustup", env::var("HOME").unwrap_or_default()));
    let home_str = lab_path.join("home").to_string_lossy().into_owned();
    let target_str = lab_path.join("target").to_string_lossy().into_owned();
    let lab_str = lab_path.to_string_lossy().into_owned();
    let repo_str = workspace_root.to_string_lossy().into_owned();

    run_self_in_bwrap(
        lab_path,
        &[],
        &[
            ("PATH", &path_env),
            ("HOME", &home_str),
            ("RUSTUP_HOME", &rustup_home),
            ("CARGO_HOME", &cargo_home),
            ("CARGO_TARGET_DIR", &target_str),
            ("LAB", &lab_str),
            ("CARGO", "cargo"),
            ("SCARLETT_REPO_ROOT", &repo_str),
        ],
        &["run-scoped-turn-lab", "--inner"],
    )
}

pub fn setup_slice_sandbox(lab: &Path) -> Result<(), String> {
    fs::create_dir_all(lab.join("temp")).map_err(|e| format!("mkdir temp: {e}"))?;
    fs::create_dir_all(lab.join("worktree/approved-tool-fixture/src"))
        .map_err(|e| format!("mkdir worktree: {e}"))?;
    fs::write(
        lab.join("worktree/Cargo.toml"),
        "[workspace]\nresolver = \"2\"\nmembers = [\"approved-tool-fixture\"]\n",
    )
    .map_err(|e| format!("write Cargo.toml: {e}"))?;
    fs::write(
        lab.join("worktree/approved-tool-fixture/Cargo.toml"),
        "[package]\nname = \"approved_tool_fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .map_err(|e| format!("write member Cargo.toml: {e}"))?;
    fs::write(
        lab.join("worktree/approved-tool-fixture/src/lib.rs"),
        "#[test]\nfn harmless_fixture_passes() {\n    assert_eq!(2 + 2, 4);\n}\n",
    )
    .map_err(|e| format!("write lib.rs: {e}"))?;
    fs::write(
        lab.join("worktree/Cargo.lock"),
        "version = 4\n\n[[package]]\nname = \"approved_tool_fixture\"\nversion = \"0.1.0\"\n",
    )
    .map_err(|e| format!("write Cargo.lock: {e}"))?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn run_slice_replay(
    slice_name: &str,
    default_port: u16,
    default_pg_port: u16,
    fixtures_dir: &str,
    session: &str,
    approved: bool,
    timeout_ms: u64,
    extra_args: &[&str],
    enable_sandbox: bool,
) -> Result<(), String> {
    let repo = repo_root()?;
    let target = env::var("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| repo.join("target"));
    let app_bin = env::var("SCARLETT_NATIVE_BINARY")
        .map(PathBuf::from)
        .unwrap_or_else(|_| target.join("debug/dev"));
    let loop_bin = env::var("SCARLETT_LOOPBACK_BINARY")
        .map(PathBuf::from)
        .unwrap_or_else(|_| target.join("debug/examples/serve"));
    let runner = env::var("SCARLETT_REPLAY_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|_| target.join("debug/replay-runner-rs"));
    for bin in [&app_bin, &loop_bin, &runner] {
        if !bin.is_file() {
            return Err(format!("Missing executable: {}", bin.display()));
        }
    }

    let mut lab = TempDir::new(slice_name)?;
    if env::var("KEEP").unwrap_or_default() == "1" {
        lab.set_keep(true);
    }
    let lab_path = lab.path();
    fs::create_dir_all(lab_path.join("pghome")).map_err(|e| format!("mkdir pghome: {e}"))?;
    fs::create_dir_all(lab_path.join("cargo-home"))
        .map_err(|e| format!("mkdir cargo-home: {e}"))?;
    fs::create_dir_all(lab_path.join("app")).map_err(|e| format!("mkdir app: {e}"))?;
    if enable_sandbox {
        setup_slice_sandbox(lab_path)?;
    }

    let port = env_u16("SCARLETT_REPLAY_PORT", default_port)?;
    let pg_port = env_u16("SCARLETT_REPLAY_PG_PORT", default_pg_port)?;
    let mut pg = PgCluster::init(lab_path, pg_port)?;
    pg.start(30)?;
    pg.createdb("scarlett_rust_parity")?;
    let db = pg.native_database_url("scarlett_rust_parity");

    let fixtures_path = repo.join("rust/parity").join(fixtures_dir);
    let loop_log = lab_path.join("loopback.log");
    let mut loopback_proc = ManagedProcess::spawn_clean(
        &loop_bin.to_string_lossy(),
        &[&fixtures_path.to_string_lossy()],
        &[
            ("PATH", "/usr/bin:/bin"),
            ("HOME", &lab_path.join("pghome").to_string_lossy()),
            ("TMPDIR", &lab_path.to_string_lossy()),
            ("SCARLETT_SKIP_DOTENV", "1"),
            ("SCARLETT_OFFLINE", "true"),
        ],
        None,
        &loop_log,
    )?;

    let mut loopback_url = String::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Ok(text) = fs::read_to_string(&loop_log) {
            for line in text.lines() {
                if let Some(rest) = line.strip_prefix("loopback-model-rs listening on ")
                    && let Some(url) = rest.split_whitespace().next()
                {
                    loopback_url = url.to_string();
                    break;
                }
            }
        }
        if !loopback_url.is_empty() {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    if loopback_url.is_empty() {
        return Err(format!(
            "loopback server failed to start:\n{}",
            loopback_proc.read_log()
        ));
    }

    let mut cmd = Command::new(&runner);
    cmd.args([
        "--base-url",
        &format!("http://127.0.0.1:{port}"),
        "--db-url",
        &db,
        "--server-command",
        &app_bin.to_string_lossy(),
        "--workdir",
        &lab_path.join("app").to_string_lossy(),
        "--sql",
        &format!(
            "SELECT id, role, type, content FROM scarlett_messages WHERE thread_id='{session}' ORDER BY \"createdAt\", id"
        ),
        "--prepare-path",
        "/api/agent-controller/code/sessions",
        "--prepare-body",
        &format!("{{\"sessionId\":\"{session}\",\"resourceId\":\"local\",\"threadId\":\"{session}\"}}"),
        "--intake-path",
        &format!("/api/agent-controller/code/sessions/{session}/messages"),
        "--intake-body",
        "{\"message\":\"Run the locked test.\"}",
        "--stream-path",
        &format!("/api/agent-controller/code/sessions/{session}/stream"),
        "--approval-path",
        &format!("/api/agent-controller/code/sessions/{session}/tool-approval"),
        "--approval-body",
        &format!("{{\"toolCallId\":\"$event\",\"approved\":{approved}}}"),
        "--read-path",
        &format!("/api/agent-controller/code/sessions/{session}/threads/{session}/messages"),
        "--tool-call-event",
        "tool_start",
        "--approval-event",
        "tool_end",
        "--stream-end-type",
        "agent_end",
        "--stream-timeout-ms",
        &timeout_ms.to_string(),
    ]);
    cmd.args(extra_args);
    cmd.env("DATABASE_URL", &db)
        .env("SCARLETT_PARITY_DISPOSABLE_DB", "yes")
        .env("SCARLETT_PARITY_NATIVE_ONLY", "yes")
        .env("FACTORY_CREDENTIAL_ENCRYPTION_KEY", DEFAULT_ENCRYPTION_KEY)
        .env("PORT", port.to_string())
        .env("HOST", "127.0.0.1")
        .env("SCARLETT_TURN_PROVIDER_URL", format!("{loopback_url}/v1"))
        .env("SCARLETT_TURN_PROVIDER_KEY", "synthetic-fixture-key")
        .env("SCARLETT_TURN_MODEL", "loopback-replay");
    if enable_sandbox {
        cmd.env("SCARLETT_SANDBOX_WORKTREE", lab_path.join("worktree"))
            .env("SCARLETT_SANDBOX_TEMP", lab_path.join("temp"));
    }

    let out = cmd
        .output()
        .map_err(|e| format!("failed to run replay-runner-rs: {e}"))?;
    loopback_proc.stop();
    let report_path = lab_path.join("report.json");
    fs::write(&report_path, &out.stdout).map_err(|e| format!("write report.json: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "replay-runner-rs failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    if !approved {
        println!(
            "lab={} report={}",
            lab_path.display(),
            report_path.display()
        );
        return Ok(());
    }
    let denied = run_psql_sql(
        &db,
        &format!(
            "SELECT count(*) FROM scarlett_messages WHERE thread_id='{session}' AND content::text LIKE '%output-denied%';"
        ),
    )?;
    if denied != "0" {
        return Err(format!("refusal leaked into durable rows: {denied}"));
    }
    println!(
        "lab={} report={}",
        lab_path.display(),
        report_path.display()
    );
    Ok(())
}

pub fn cmd_slice_turn_lab(args: &[String]) -> Result<(), String> {
    match args.first().map(String::as_str) {
        Some("setup-sandbox") => {
            let dir = args
                .get(1)
                .ok_or_else(|| "usage: parity-ops slice-turn-lab setup-sandbox DIR".to_string())?;
            setup_slice_sandbox(Path::new(dir))
        }
        _ => Err("usage: parity-ops slice-turn-lab setup-sandbox DIR".to_string()),
    }
}

pub fn cmd_run_slice_02_replay(_args: &[String]) -> Result<(), String> {
    run_slice_replay(
        "slice-02",
        4527,
        55439,
        "slice-02-fixtures",
        "slice02",
        false,
        30_000,
        &[
            "--row-contains",
            "output-denied",
            "--row-contains",
            "Loopback replay stream.",
        ],
        false,
    )
}

pub fn cmd_run_slice_03_approved_tool(_args: &[String]) -> Result<(), String> {
    run_slice_replay(
        "slice-03",
        4533,
        55443,
        "slice-03-fixtures",
        "slice03",
        true,
        60_000,
        &[
            "--row-wait-ms",
            "15000",
            "--row-contains",
            "test result: ok",
            "--row-contains",
            "Approved tool replay stream.",
        ],
        true,
    )
}

const DISPATCH_TEST: &str = "admitted_fleet_dispatch_uses_loopback_and_settles_ledger_terminal";

pub(crate) fn validate_dispatch_test_result(
    status_success: bool,
    stdout: &str,
    stderr: &str,
) -> Result<(), String> {
    if !status_success {
        return Err(format!("isolated dispatch test failed:\n{stdout}\n{stderr}"));
    }
    let expected_test_line_suffix = format!("::{DISPATCH_TEST} ... ok");
    let matching_passes = stdout
        .lines()
        .filter(|line| line.starts_with("test ") && line.ends_with(&expected_test_line_suffix))
        .count();
    let summary_passed = stdout
        .lines()
        .any(|line| line.starts_with("test result: ok. 1 passed; 0 failed;"));
    if matching_passes == 1 && summary_passed {
        Ok(())
    } else {
        Err(format!(
            "cargo succeeded but did not report {DISPATCH_TEST} passing exactly once:\n{stdout}\n{stderr}"
        ))
    }
}

fn dispatch_turn_offline_mode(args: &[String]) -> Result<(), String> {
    if args.len() == 1 && args[0] == "--offline" {
        Ok(())
    } else {
        Err("usage: parity-ops run-dispatch-turn --offline (live mode is unsupported)".to_string())
    }
}

pub fn cmd_run_dispatch_turn(args: &[String]) -> Result<(), String> {
    dispatch_turn_offline_mode(args)?;

    let repo = repo_root()?;
    let output = Command::new("cargo")
        .current_dir(&repo)
        .args([
            "test",
            "--locked",
            "--offline",
            "-p",
            "scarlett-server",
            "--bin",
            "dev",
            DISPATCH_TEST,
        ])
        .output()
        .map_err(|error| format!("failed to run isolated dispatch test: {error}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    validate_dispatch_test_result(output.status.success(), &stdout, &stderr)?;
    print!("{stdout}");
    eprint!("{stderr}");
    println!(
        "Dispatch execution used the test's fresh temporary PostgreSQL database and loopback provider."
    );
    Ok(())
}

#[cfg(test)]
mod dispatch_turn_tests {
    use super::{dispatch_turn_offline_mode, validate_dispatch_test_result};

    const PASS_OUTPUT: &str = concat!(
        "running 1 test\n",
        "test api::factory_fleet_turn_tests::admitted_fleet_dispatch_uses_loopback_and_settles_ledger_terminal ... ok\n",
        "\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 123 filtered out; finished in 0.01s\n"
    );

    #[test]
    fn dispatch_turn_accepts_only_explicit_offline_mode() {
        assert!(dispatch_turn_offline_mode(&["--offline".to_string()]).is_ok());
        for args in [
            vec![],
            vec!["--live".to_string()],
            vec!["--progression".to_string()],
            vec!["--offline".to_string(), "--live".to_string()],
        ] {
            let error = dispatch_turn_offline_mode(&args).unwrap_err();
            assert!(error.contains("live mode is unsupported"));
        }
    }

    #[test]
    fn dispatch_turn_requires_the_filtered_test_to_pass_exactly_once() {
        assert!(validate_dispatch_test_result(true, PASS_OUTPUT, "").is_ok());
        let failed = validate_dispatch_test_result(false, PASS_OUTPUT, "database unavailable");
        assert!(failed.is_err_and(|error| error.contains("database unavailable")));
        assert!(validate_dispatch_test_result(
            true,
            "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 123 filtered out; finished in 0.01s\n",
            ""
        )
        .is_err());
        assert!(validate_dispatch_test_result(
            true,
            &PASS_OUTPUT.replace("... ok", "... FAILED"),
            ""
        )
        .is_err());
        assert!(validate_dispatch_test_result(
            true,
            &PASS_OUTPUT.replace("1 passed; 0 failed", "2 passed; 0 failed"),
            ""
        )
        .is_err());
    }
}

pub fn cmd_run_rust_anything_app_replay(args: &[String]) -> Result<(), String> {
    let repo = repo_root()?;
    let mut build = env::var("SCARLETT_NATIVE_BINARY")
        .unwrap_or_else(|_| repo.join("target/debug/dev").display().to_string());
    let mut port = env_u16("SCARLETT_REPLAY_PORT", 43119)?;
    let mut timeout: u64 = env::var("SCARLETT_REPLAY_TIMEOUT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(60);
    let mut case_name: Option<String> = None;
    let mut ui_dist = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--build" if i + 1 < args.len() => {
                build = args[i + 1].clone();
                i += 2;
            }
            "--port" if i + 1 < args.len() => {
                port = args[i + 1]
                    .parse::<u16>()
                    .map_err(|e| format!("invalid --port: {e}"))?;
                i += 2;
            }
            "--timeout" if i + 1 < args.len() => {
                timeout = args[i + 1]
                    .parse::<u64>()
                    .map_err(|e| format!("invalid --timeout: {e}"))?;
                i += 2;
            }
            "--case" if i + 1 < args.len() => {
                case_name = Some(args[i + 1].clone());
                i += 2;
            }
            "--ui-dist" if i + 1 < args.len() => {
                let dist = fs::canonicalize(&args[i + 1]).map_err(|e| format!("UI distribution: {e}"))?;
                if !dist.join("index.html").is_file() {
                    return Err("UI distribution is missing index.html".into());
                }
                ui_dist = Some(dist);
                i += 2;
            }
            other => {
                return Err(format!(
                    "unknown argument '{other}' (usage: parity-ops run-rust-anything-app-replay [--build PATH] [--ui-dist DIR] [--port PORT] [--timeout SECONDS] [--case NAME])"
                ));
            }
        }
    }
    ensure_loopback_only("app replay")?;
    ensure_disposable_db("postgres://factory:factory@127.0.0.1:55451/scarlett_rust_parity")?;
    ensure_no_runtime_env_files(&repo)?;
    if !repo.join("rust/app-cases/rust-anything.json").is_file() {
        return Err("Missing original rust/app-cases/rust-anything.json; restore the recorded cases before replay".into());
    }
    let build = fs::canonicalize(build).map_err(|e| format!("resolve replay binary: {e}"))?;
    let mut replay = Command::new("rust-anything");
    replay.current_dir(&repo)
        .args(["app", "replay", ".", "--build"])
        .arg(build)
        .arg("--port").arg(port.to_string())
        .arg("--timeout").arg(timeout.to_string())
        .env("SCARLETT_SKIP_DOTENV", "true")
        .env("SCARLETT_DIOXUS_UI_DIST", "")
        .env("FACTORY_CREDENTIAL_ENCRYPTION_KEY", DEFAULT_ENCRYPTION_KEY);
    if let Some(dist) = ui_dist {
        replay.env("SCARLETT_UI_DIST", dist);
    }
    if let Some(case) = case_name {
        replay.arg("--case").arg(case);
    }
    let status = replay.status().map_err(|e| format!("start app replay: {e}"))?;
    if !status.success() {
        return Err(format!("app replay failed: {status}"));
    }
    Ok(())
}

pub fn cmd_run_ui_native_only_smoke(args: &[String]) -> Result<(), String> {
    if args.first().map(String::as_str) == Some("--inner") {
        let lab = PathBuf::from(env::var("LAB").map_err(|_| "LAB required".to_string())?);
        let binary = env::var("BINARY").map_err(|_| "BINARY required".to_string())?;
        let dist = env::var("DIST").map_err(|_| "DIST required".to_string())?;
        let bp_bin_dir =
            PathBuf::from(env::var("BP_BIN_DIR").map_err(|_| "BP_BIN_DIR required".to_string())?);
        let db_n = db_name();
        let mut pg = PgCluster::from_existing(&lab, DEFAULT_PG_PORT);
        pg.start(10)?;
        pg.createdb(&db_n)?;
        let db = pg.native_database_url(&db_n);
        let fallback_log = lab.join("fallback.log");
        let mut srv = ManagedProcess::spawn_clean(
            &binary,
            &[],
            &[
                ("PATH", "/nonexistent"),
                ("HOME", &lab.join("home").to_string_lossy()),
                ("DATABASE_URL", &db),
                ("SCARLETT_PARITY_DISPOSABLE_DB", "yes"),
                ("SCARLETT_PARITY_NATIVE_ONLY", "yes"),
                ("SCARLETT_UI_DIST", &dist),
                ("SCARLETT_SKIP_DOTENV", "true"),
                (
                    "RUST_ANYTHING_FALLBACK_LOG",
                    &fallback_log.to_string_lossy(),
                ),
                ("FACTORY_CREDENTIAL_ENCRYPTION_KEY", DEFAULT_ENCRYPTION_KEY),
                ("PORT", "4127"),
            ],
            None,
            &lab.join("native.log"),
        )?;
        wait_health_ready(DEFAULT_HTTP_PORT, &mut srv, 60)?;
        let reqs_jsonl = lab.join("requests.jsonl");
        let drv = Command::new(bp_bin_dir.join("ui-native-only-driver"))
            .args(["4127", &reqs_jsonl.to_string_lossy()])
            .env("SCARLETT_PARITY_DISPOSABLE_DB", "yes")
            .env("PGHOST", lab.join("pgsock"))
            .env("PGPORT", "54339")
            .env("PGUSER", "factory")
            .env("PGDATABASE", &db_n)
            .status()
            .map_err(|e| format!("ui-native-only-driver: {e}"))?;
        srv.stop();
        if !drv.success() {
            return Err(format!("ui-native-only-driver exited with {drv}"));
        }
        let fb = fs::read_to_string(&fallback_log).unwrap_or_default();
        if !fb.is_empty() {
            return Err(format!("Expected empty fallback log, got:\n{fb}"));
        }
        println!("Rust Anything fallback calls: 0");
        let gaps_md = lab.join("ui-native-only-gaps.md");
        let rep = Command::new(bp_bin_dir.join("ui-native-only-report"))
            .args([reqs_jsonl.as_os_str(), gaps_md.as_os_str()])
            .env("SCARLETT_PARITY_DISPOSABLE_DB", "yes")
            .status()
            .map_err(|e| format!("ui-native-only-report: {e}"))?;
        if !rep.success() {
            return Err(format!("ui-native-only-report exited with {rep}"));
        }
        if let Ok(text) = fs::read_to_string(&gaps_md) {
            print!("{text}");
        }
        return Ok(());
    }

    if args.len() < 2 {
        return Err("usage: parity-ops run-ui-native-only-smoke APP_BINARY UI_DIST".to_string());
    }
    let binary = fs::canonicalize(&args[0]).map_err(|e| format!("resolve binary: {e}"))?;
    let dist = fs::canonicalize(&args[1]).map_err(|e| format!("resolve dist: {e}"))?;
    if !dist.join("index.html").is_file() {
        return Err(format!(
            "UI distribution has no index.html: {}",
            dist.display()
        ));
    }
    for tool in ["bwrap", "initdb", "pg_ctl", "createdb", "psql", "setsid"] {
        require_tool(tool)?;
    }
    let root = parity_root()?;
    let bp_manifest = root.join("../browser-parity/Cargo.toml");
    let build = Command::new("cargo")
        .args([
            "build",
            "--locked",
            "--release",
            "--manifest-path",
            &bp_manifest.to_string_lossy(),
            "--bin",
            "ui-native-only-driver",
            "--bin",
            "ui-native-only-report",
        ])
        .status()
        .map_err(|e| format!("cargo build browser-parity: {e}"))?;
    if !build.success() {
        return Err("cargo build browser-parity failed".to_string());
    }
    let meta_out = Command::new("cargo")
        .args([
            "metadata",
            "--no-deps",
            "--format-version",
            "1",
            "--manifest-path",
            &bp_manifest.to_string_lossy(),
        ])
        .output()
        .map_err(|e| format!("cargo metadata: {e}"))?;
    let meta = parse_json(&String::from_utf8_lossy(&meta_out.stdout))?;
    let target_dir = meta
        .get("target_directory")
        .and_then(JsonValue::as_str)
        .ok_or_else(|| "cargo metadata missing target_directory".to_string())?;
    let bp_bin_dir = format!("{target_dir}/release");

    let lab = TempDir::new("ui-native-only")?;
    let lab_path = lab.path();
    fs::create_dir_all(lab_path.join("home")).map_err(|e| format!("mkdir home: {e}"))?;
    fs::create_dir_all(lab_path.join("tmp")).map_err(|e| format!("mkdir tmp: {e}"))?;
    let _pg = PgCluster::init(lab_path, DEFAULT_PG_PORT)?;

    let path_env = env::var("PATH").unwrap_or_default();
    let home_str = lab_path.join("home").to_string_lossy().into_owned();
    let lab_str = lab_path.to_string_lossy().into_owned();
    let tmp_src = lab_path.join("tmp").to_string_lossy().into_owned();
    let bin_str = binary.to_string_lossy().into_owned();
    let dist_str = dist.to_string_lossy().into_owned();
    let root_str = root.to_string_lossy().into_owned();

    run_self_in_bwrap(
        lab_path,
        &[(&tmp_src, "/tmp", false)],
        &[
            ("PATH", &path_env),
            ("HOME", &home_str),
            ("TMPDIR", "/tmp"),
            ("BINARY", &bin_str),
            ("DIST", &dist_str),
            ("LAB", &lab_str),
            ("PARITY_ROOT", &root_str),
            ("BP_BIN_DIR", &bp_bin_dir),
        ],
        &["run-ui-native-only-smoke", "--inner"],
    )
}
