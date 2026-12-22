use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::http::run_capture_controller_http_jsonl;
use crate::json::{JsonValue, parse_json, parse_jsonl};
use crate::util::{
    DEFAULT_ENCRYPTION_KEY, DEFAULT_HTTP_PORT, DEFAULT_PG_PORT, DEFAULT_STATE_SECRET,
    ManagedProcess, PgCluster, TempDir, assert_equal_text, copy_app_tree,
    ensure_no_runtime_env_files, env_u16, env_u64, is_uuid_v4, parity_root, repo_root,
    require_tool, run_psql_file, run_psql_sql, run_self_in_bwrap, wait_health_ready,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LabSuite {
    Abort,
    ActiveRun,
    ModelSelect,
    GoalView,
    ResourceView,
    OmRead,
    OmOverview,
    ThreadOwner,
    ThreadSwitch,
    WebConfigProviders,
    WebProviderKey,
    WebCustomProviders,
}

impl LabSuite {
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "abort" => Some(Self::Abort),
            "active-run" => Some(Self::ActiveRun),
            "model-select" => Some(Self::ModelSelect),
            "goal-view" => Some(Self::GoalView),
            "resource-view" => Some(Self::ResourceView),
            "om-read" => Some(Self::OmRead),
            "om-overview" => Some(Self::OmOverview),
            "thread-owner" => Some(Self::ThreadOwner),
            "thread-switch" => Some(Self::ThreadSwitch),
            "web-config-providers" => Some(Self::WebConfigProviders),
            "web-provider-key" => Some(Self::WebProviderKey),
            "web-custom-providers" => Some(Self::WebCustomProviders),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Abort => "abort",
            Self::ActiveRun => "active-run",
            Self::ModelSelect => "model-select",
            Self::GoalView => "goal-view",
            Self::ResourceView => "resource-view",
            Self::OmRead => "om-read",
            Self::OmOverview => "om-overview",
            Self::ThreadOwner => "thread-owner",
            Self::ThreadSwitch => "thread-switch",
            Self::WebConfigProviders => "web-config-providers",
            Self::WebProviderKey => "web-provider-key",
            Self::WebCustomProviders => "web-custom-providers",
        }
    }

    pub fn driver_name(self) -> String {
        match self {
            Self::WebConfigProviders | Self::WebProviderKey | Self::WebCustomProviders => {
                self.as_str().to_string()
            }
            other => format!("controller-{}-glm", other.as_str()),
        }
    }

    pub fn output_filename(self) -> String {
        match self {
            Self::WebConfigProviders | Self::WebProviderKey | Self::WebCustomProviders => {
                format!("{}-original.json", self.as_str())
            }
            other => format!("rust-controller-{}-glm-original.json", other.as_str()),
        }
    }

    pub fn is_web(self) -> bool {
        matches!(
            self,
            Self::WebConfigProviders | Self::WebProviderKey | Self::WebCustomProviders
        )
    }
}

pub fn suite_rows_sql(suite: LabSuite) -> &'static str {
    match suite {
        LabSuite::Abort => {
            "SELECT COALESCE(json_agg(json_build_object('id',id,'resourceId',\"resourceId\") ORDER BY id),'[]'::json) FROM scarlett_threads WHERE id LIKE 'abort-glm-%';"
        }
        LabSuite::ActiveRun => {
            "SELECT COALESCE(json_agg(json_build_object('id',id,'resourceId',\"resourceId\") ORDER BY id),'[]'::json) FROM scarlett_threads WHERE id LIKE 'active-run-glm-%';"
        }
        LabSuite::GoalView => {
            "SELECT json_build_object('threads', COALESCE((SELECT json_agg(json_build_object('id',id,'resourceId',\"resourceId\") ORDER BY id) FROM scarlett_threads WHERE id LIKE 'goal-glm-%'),'[]'::json), 'states', COALESCE((SELECT json_agg(json_build_object('threadId',\"threadId\",'type',\"type\") ORDER BY \"threadId\") FROM scarlett_thread_state WHERE \"threadId\" LIKE 'goal-glm-%'),'[]'::json));"
        }
        LabSuite::ModelSelect => {
            "SELECT COALESCE(json_agg(json_build_object('id',id,'resourceId',\"resourceId\",'title',title,'metadata',metadata) ORDER BY id),'[]'::json) FROM scarlett_threads WHERE id LIKE 'ms-%';"
        }
        LabSuite::OmOverview => {
            "SELECT json_build_object('threads', COALESCE((SELECT json_agg(json_build_object('id',id,'resourceId',\"resourceId\") ORDER BY id) FROM scarlett_threads WHERE id LIKE 'glm-state-%'),'[]'::json), 'messages', COALESCE((SELECT json_agg(json_build_object('id',id,'threadId',thread_id) ORDER BY id) FROM scarlett_messages WHERE thread_id LIKE 'glm-state-%'),'[]'::json), 'states', COALESCE((SELECT json_agg(json_build_object('threadId',\"threadId\",'type',type) ORDER BY \"threadId\",type) FROM scarlett_thread_state WHERE \"threadId\" LIKE 'glm-state-%'),'[]'::json));"
        }
        LabSuite::OmRead => {
            "SELECT json_build_object('threads', COALESCE(json_agg(json_build_object('id',id,'resourceId',\"resourceId\") ORDER BY id),'[]'::json), 'records', COALESCE(json_agg(json_build_object('id',id,'lookupKey',\"lookupKey\",'generationCount',\"generationCount\",'supersededBy',\"supersededBy\",'pendingMessageTokens',\"pendingMessageTokens\") ORDER BY id),'[]'::json)) FROM scarlett_observational_memory;"
        }
        LabSuite::ResourceView => {
            "SELECT COALESCE(json_agg(json_build_object('id',id,'resourceId',\"resourceId\",'forkedSubagent',metadata->'forkedSubagent') ORDER BY id),'[]'::json) FROM scarlett_threads;"
        }
        LabSuite::ThreadOwner => {
            "SELECT COALESCE(json_agg(json_build_object('id',id,'resourceId',\"resourceId\",'title',title,'metadata',metadata) ORDER BY id),'[]'::json) FROM scarlett_threads WHERE id LIKE 'owner-glm-t-%';"
        }
        LabSuite::ThreadSwitch => {
            "SELECT COALESCE(json_agg(json_build_object('id',id,'resourceId',\"resourceId\") ORDER BY id),'[]'::json) FROM scarlett_threads WHERE id LIKE 'switch-glm-%';"
        }
        LabSuite::WebProviderKey => crate::capture_web::WEB_PROVIDER_KEY_ROWS_SQL,
        LabSuite::WebConfigProviders => crate::capture_web::WEB_CONFIG_PROVIDERS_SELECTION_SQL,
        LabSuite::WebCustomProviders => crate::capture_web::WEB_CUSTOM_PROVIDERS_ROWS_SQL,
    }
}

pub const MODEL_SELECT_SEED_SQL: &str = "INSERT INTO scarlett_threads (id,\"resourceId\",title,metadata,\"createdAt\",\"updatedAt\") VALUES ('ms-cold-thread','local','Cold model selection','{}',now() - interval '1 day',now() - interval '1 day'), ('ms-foreign-thread','foreign-synthetic','Foreign synthetic','{\"currentModelId\":\"synthetic/before\"}',now() - interval '1 day',now() - interval '1 day');";

pub fn cmd_capture_controller_http(args: &[String]) -> Result<(), String> {
    let req_path = args
        .first()
        .ok_or_else(|| "usage: parity-ops capture-controller-http REQUESTS_JSONL".to_string())?;
    let port = env_u16("CAPTURE_HTTP_PORT", DEFAULT_HTTP_PORT)?;
    let timeout_secs = env_u64("CAPTURE_HTTP_TIMEOUT", 5)?;
    let content = fs::read_to_string(req_path)
        .map_err(|e| format!("failed to read requests file {req_path}: {e}"))?;
    let result = run_capture_controller_http_jsonl(
        &content,
        "127.0.0.1",
        port,
        Duration::from_secs(timeout_secs),
    )?;
    println!("{}", result.to_compact_string());
    Ok(())
}

pub fn cmd_thin_glm_suite(suite: LabSuite, args: &[String]) -> Result<(), String> {
    if args.first().map(String::as_str) == Some("--rows") {
        let db = args
            .get(1)
            .ok_or_else(|| "missing database URL after --rows".to_string())?;
        let out = run_psql_sql(db, suite_rows_sql(suite))?;
        println!("{out}");
        return Ok(());
    }
    if suite == LabSuite::ModelSelect && args.first().map(String::as_str) == Some("--seed") {
        let db = args
            .get(1)
            .ok_or_else(|| "missing database URL after --seed".to_string())?;
        run_psql_sql(db, MODEL_SELECT_SEED_SQL)?;
        return Ok(());
    }
    let mut lab_args = Vec::with_capacity(args.len() + 1);
    lab_args.push(suite.as_str().to_string());
    lab_args.extend_from_slice(args);
    cmd_capture_controller_lab(&lab_args)
}

pub fn cmd_capture_controller_lab(args: &[String]) -> Result<(), String> {
    let suite_name = args
        .first()
        .ok_or_else(|| "usage: parity-ops capture-controller-lab SUITE APP [BINARY]".to_string())?;
    let suite = LabSuite::from_name(suite_name)
        .ok_or_else(|| format!("unknown controller lab suite: {suite_name}"))?;
    let rest = &args[1..];
    if rest.first().map(String::as_str) == Some("--inner") {
        return run_capture_controller_lab_inner(suite);
    }

    let app_arg = rest.first().ok_or_else(|| {
        format!(
            "usage: parity-ops capture-{} SHIPPED_FACTORY_APP [NATIVE_BINARY]",
            suite.driver_name()
        )
    })?;
    let app = fs::canonicalize(app_arg)
        .map_err(|e| format!("failed to resolve app path {app_arg}: {e}"))?;
    ensure_no_runtime_env_files(&app)?;
    let binary = match rest.get(1) {
        Some(b) if !b.is_empty() => Some(
            fs::canonicalize(b).map_err(|e| format!("failed to resolve binary path {b}: {e}"))?,
        ),
        _ => None,
    };

    let root = parity_root()?;
    let mut lab = TempDir::new("pg")?;
    if suite == LabSuite::WebCustomProviders && env::var("CAPTURE_KEEP_LAB").is_ok() {
        lab.set_keep(true);
    }
    let lab_path = lab.path().to_path_buf();
    fs::create_dir_all(lab_path.join("home"))
        .map_err(|e| format!("failed to create home dir: {e}"))?;
    fs::create_dir_all(lab_path.join("pgsock"))
        .map_err(|e| format!("failed to create pgsock dir: {e}"))?;

    if suite == LabSuite::WebCustomProviders {
        let fixture_src = root.join("provider-check-fixture.rs");
        let fixture_bin = lab_path.join("provider-check-fixture");
        let status = Command::new("rustc")
            .args([
                "--edition=2024",
                &fixture_src.to_string_lossy(),
                "-o",
                &fixture_bin.to_string_lossy(),
            ])
            .status()
            .map_err(|e| format!("failed to compile provider-check-fixture.rs: {e}"))?;
        if !status.success() {
            return Err("rustc failed compiling provider-check-fixture.rs".to_string());
        }
    }

    copy_app_tree(&app, &lab_path.join("app"))?;
    let pg_port = env_u16("CAPTURE_PG_PORT", DEFAULT_PG_PORT)?;
    let http_port = env_u16("CAPTURE_HTTP_PORT", DEFAULT_HTTP_PORT)?;
    let _pg = PgCluster::init(&lab_path, pg_port)?;

    let path_env = env::var("PATH").unwrap_or_default();
    let binary_str = binary
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let lab_str = lab_path.to_string_lossy().into_owned();
    let home_str = lab_path.join("home").to_string_lossy().into_owned();
    let app_str = lab_path.join("app").to_string_lossy().into_owned();
    let root_str = root.to_string_lossy().into_owned();
    let pg_port_str = pg_port.to_string();
    let http_port_str = http_port.to_string();

    run_self_in_bwrap(
        &lab_path,
        &[],
        &[
            ("PATH", &path_env),
            ("HOME", &home_str),
            ("APP", &app_str),
            ("LAB", &lab_str),
            ("BINARY", &binary_str),
            ("PARITY_ROOT", &root_str),
            ("CAPTURE_PG_PORT", &pg_port_str),
            ("CAPTURE_HTTP_PORT", &http_port_str),
        ],
        &["capture-controller-lab", suite.as_str(), "--inner"],
    )?;

    let output_path = root.join(suite.output_filename());
    if suite == LabSuite::WebCustomProviders {
        if binary.is_none() {
            fs::copy(lab_path.join("original-http.json"), &output_path)
                .map_err(|e| format!("failed to copy original-http.json: {e}"))?;
            fs::copy(
                lab_path.join("original-rows.json"),
                root.join("web-custom-providers-original-rows.json"),
            )
            .map_err(|e| format!("failed to copy original-rows.json: {e}"))?;
            fs::copy(
                lab_path.join("original-wire.json"),
                root.join("web-custom-providers-original-wire.json"),
            )
            .map_err(|e| format!("failed to copy original-wire.json: {e}"))?;
        }
    } else if suite == LabSuite::WebConfigProviders {
        let orig_raw = fs::read_to_string(lab_path.join("original.json"))
            .map_err(|e| format!("failed to read original.json: {e}"))?;
        let receipt = crate::capture_web::build_web_config_providers_receipt(&orig_raw)?;
        if binary.is_none() {
            fs::write(&output_path, format!("{}\n", receipt.to_canonical_string()))
                .map_err(|e| format!("failed to write {}: {e}", output_path.display()))?;
        } else {
            let expected_raw = fs::read_to_string(&output_path)
                .map_err(|e| format!("failed to read {}: {e}", output_path.display()))?;
            let expected = parse_json(&expected_raw)?.to_canonical_string();
            assert_equal_text(
                "web-config-providers receipt",
                &expected,
                &receipt.to_canonical_string(),
            )?;
        }
    } else if !suite.is_web() || binary.is_none() {
        fs::copy(lab_path.join("original.json"), &output_path)
            .map_err(|e| format!("failed to copy original.json: {e}"))?;
    }
    Ok(())
}

fn spawn_lab_server(
    kind: &str,
    lab: &Path,
    app: &Path,
    binary: &str,
    pg_port: u16,
    http_port: u16,
) -> Result<ManagedProcess, String> {
    let log = lab.join(format!("{kind}.log"));
    let home = lab.join("home").to_string_lossy().into_owned();
    let http_port_str = http_port.to_string();
    let mut proc_handle = if kind == "original" {
        let path_env = env::var("PATH").unwrap_or_default();
        let db = format!("postgres://factory@127.0.0.1:{pg_port}/scarlett_rust_parity");
        let app_str = app.to_string_lossy().into_owned();
        ManagedProcess::spawn_clean(
            "npm",
            &["--prefix", &app_str, "run", "dev"],
            &[
                ("PATH", &path_env),
                ("HOME", &home),
                ("DATABASE_URL", &db),
                ("SCARLETT_PARITY_DISPOSABLE_DB", "yes"),
                ("SCARLETT_TELEMETRY_DISABLED", "1"),
                ("FACTORY_CREDENTIAL_ENCRYPTION_KEY", DEFAULT_ENCRYPTION_KEY),
                ("FACTORY_STATE_SECRET", DEFAULT_STATE_SECRET),
                ("PORT", &http_port_str),
                ("HOST", "127.0.0.1"),
                ("SCARLETT_AUTO_REFRESH_PROVIDERS", "false"),
            ],
            None,
            &log,
        )?
    } else {
        let db = format!("postgres://factory:factory@127.0.0.1:{pg_port}/scarlett_rust_parity");
        ManagedProcess::spawn_clean(
            binary,
            &[],
            &[
                ("PATH", "/nonexistent"),
                ("HOME", &home),
                ("DATABASE_URL", &db),
                ("SCARLETT_PARITY_DISPOSABLE_DB", "yes"),
                ("SCARLETT_PARITY_NATIVE_ONLY", "yes"),
                ("FACTORY_CREDENTIAL_ENCRYPTION_KEY", DEFAULT_ENCRYPTION_KEY),
                ("PORT", &http_port_str),
            ],
            None,
            &log,
        )?
    };
    let timeout = if kind == "original" { 120 } else { 55 };
    wait_health_ready(http_port, &mut proc_handle, timeout)?;
    Ok(proc_handle)
}

fn run_capture_controller_lab_inner(suite: LabSuite) -> Result<(), String> {
    let pg_port = env_u16("CAPTURE_PG_PORT", DEFAULT_PG_PORT)?;
    let http_port = env_u16("CAPTURE_HTTP_PORT", DEFAULT_HTTP_PORT)?;
    let lab = PathBuf::from(env::var("LAB").map_err(|_| "LAB env var required".to_string())?);
    let app = PathBuf::from(env::var("APP").unwrap_or_default());
    let binary = env::var("BINARY").unwrap_or_default();
    let root = parity_root()?;

    let mut pg = PgCluster::from_existing(&lab, pg_port);
    pg.start(10)?;

    run_suite_capture(
        suite, "original", &pg, &lab, &app, &binary, &root, pg_port, http_port,
    )?;
    if !binary.is_empty() {
        pg.dropdb("scarlett_rust_parity", false)?;
        run_suite_capture(
            suite, "native", &pg, &lab, &app, &binary, &root, pg_port, http_port,
        )?;
        if suite == LabSuite::WebCustomProviders {
            return Ok(());
        }
        let mut orig = parse_json(
            &fs::read_to_string(lab.join("original.json"))
                .map_err(|e| format!("read original.json: {e}"))?,
        )?;
        let mut native = parse_json(
            &fs::read_to_string(lab.join("native.json"))
                .map_err(|e| format!("read native.json: {e}"))?,
        )?;
        if suite == LabSuite::ActiveRun {
            orig.remove_key("run_setup");
            native.remove_key("run_setup");
        }
        assert_equal_text(
            suite.as_str(),
            &orig.to_canonical_string(),
            &native.to_canonical_string(),
        )?;
        let count = native
            .get("requests")
            .and_then(JsonValue::as_array)
            .map_or(0, |a| a.len());
        println!(
            "Matched {count} {} cases against the original.",
            suite.as_str()
        );
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn run_suite_capture(
    suite: LabSuite,
    kind: &str,
    pg: &PgCluster,
    lab: &Path,
    app: &Path,
    binary: &str,
    root: &Path,
    pg_port: u16,
    http_port: u16,
) -> Result<(), String> {
    pg.createdb("scarlett_rust_parity")?;
    let db = pg.database_url("scarlett_rust_parity");
    let driver = root.join(format!("capture-{}", suite.driver_name()));

    if suite == LabSuite::WebCustomProviders {
        let mut srv = spawn_lab_server(kind, lab, app, binary, pg_port, http_port)?;
        crate::capture_web::web_custom_providers_capture(lab, root, kind, http_port)?;
        srv.stop();
        crate::capture_web::web_custom_providers_snapshot(
            lab,
            root,
            kind,
            &db,
            !binary.is_empty(),
        )?;
        return Ok(());
    }

    let mut srv = spawn_lab_server(kind, lab, app, binary, pg_port, http_port)?;
    srv.stop();

    if suite == LabSuite::ModelSelect {
        run_psql_sql(&db, MODEL_SELECT_SEED_SQL)?;
    } else if suite != LabSuite::WebConfigProviders {
        let sql_fixture = root.join(format!("sql/factory-{}-fixtures.sql", suite.driver_name()));
        if sql_fixture.is_file() {
            run_psql_file(&db, &sql_fixture)?;
        }
    }

    let mut initial = JsonValue::Object(Vec::new());
    if matches!(
        suite,
        LabSuite::OmOverview
            | LabSuite::ModelSelect
            | LabSuite::WebConfigProviders
            | LabSuite::WebProviderKey
    ) {
        let rows_val = query_suite_rows(suite, &db)?;
        initial.set_key("before", rows_val);
    }

    let mut srv = spawn_lab_server(kind, lab, app, binary, pg_port, http_port)?;
    let setup_jsonl = PathBuf::from(format!("{}-setup.jsonl", driver.display()));
    if setup_jsonl.is_file() {
        let setup_content = fs::read_to_string(&setup_jsonl)
            .map_err(|e| format!("read {}: {e}", setup_jsonl.display()))?;
        let setup_res = run_capture_controller_http_jsonl(
            &setup_content,
            "127.0.0.1",
            http_port,
            Duration::from_secs(5),
        )?;
        let before_val = query_suite_rows(suite, &db)?;
        initial = JsonValue::object(vec![("setup", setup_res), ("before", before_val)]);
    }

    let timeout = if suite == LabSuite::WebConfigProviders {
        8
    } else {
        5
    };
    let req_jsonl = PathBuf::from(format!("{}.jsonl", driver.display()));
    let req_content =
        fs::read_to_string(&req_jsonl).map_err(|e| format!("read {}: {e}", req_jsonl.display()))?;
    let http_val = run_capture_controller_http_jsonl(
        &req_content,
        "127.0.0.1",
        http_port,
        Duration::from_secs(timeout),
    )?;
    srv.stop();

    let after_val = query_suite_rows(suite, &db)?;
    let out_val = if suite == LabSuite::ActiveRun {
        let items = http_val.as_array().unwrap_or(&[]);
        let mut reqs = Vec::new();
        let mut msg = JsonValue::Null;
        let mut state = JsonValue::Null;
        for item in items {
            match item.get("name").and_then(JsonValue::as_str) {
                Some("run_setup_message") => msg = item.clone(),
                Some("run_setup_state") => state = item.clone(),
                _ => reqs.push(item.clone()),
            }
        }
        JsonValue::object(vec![
            ("requests", JsonValue::Array(reqs)),
            (
                "run_setup",
                JsonValue::object(vec![("message", msg), ("state", state)]),
            ),
            ("after", after_val),
        ])
    } else if suite == LabSuite::ModelSelect {
        let before = initial.get("before").cloned().unwrap_or(JsonValue::Null);
        JsonValue::object(vec![
            ("requests", http_val),
            ("threads_before", before),
            ("threads_after", after_val),
        ])
    } else {
        let mut combined = JsonValue::Object(Vec::new());
        if let Some(setup) = initial.get("setup") {
            combined.set_key("setup", setup.clone());
        }
        if let Some(before) = initial.get("before") {
            combined.set_key("before", before.clone());
        }
        combined.set_key("requests", http_val);
        combined.set_key("after", after_val);
        combined
    };

    fs::write(
        lab.join(format!("{kind}.json")),
        format!("{}\n", out_val.to_compact_string()),
    )
    .map_err(|e| format!("write {kind}.json: {e}"))?;
    Ok(())
}

fn query_suite_rows(suite: LabSuite, db: &str) -> Result<JsonValue, String> {
    if suite == LabSuite::WebConfigProviders {
        return crate::capture_web::query_web_config_providers_rows(db);
    }
    let raw = run_psql_sql(db, suite_rows_sql(suite))?;
    parse_json(&raw)
}

pub fn cmd_capture_controller_perm_view_glm(args: &[String]) -> Result<(), String> {
    run_generic_bwrap_capture(
        "capture-controller-perm-view-glm",
        args,
        "perm-view-glm",
        None,
        |lab, app, binary, root| {
            let mut pg = PgCluster::from_existing(lab, DEFAULT_PG_PORT);
            pg.start(10)?;
            pg.createdb("scarlett_rust_parity")?;
            let db = pg.database_url("scarlett_rust_parity");
            let dump_sql = "SELECT COALESCE(json_agg(json_build_object('id',id,'metadata',metadata) ORDER BY id),'[]'::json) FROM scarlett_threads WHERE id LIKE 'perm-view-glm-%';";

            let mut srv =
                spawn_lab_server("original", lab, app, "", DEFAULT_PG_PORT, DEFAULT_HTTP_PORT)?;
            let fixture = root.join("sql/factory-controller-perm-view-glm-fixtures.sql");
            if fixture.is_file() {
                run_psql_file(&db, &fixture)?;
            }
            let seeded = parse_json(&run_psql_sql(&db, dump_sql)?)?;
            let first = run_capture_controller_http_jsonl(
                &fs::read_to_string(root.join("capture-controller-perm-view-glm.jsonl"))
                    .map_err(|e| format!("read perm-view jsonl: {e}"))?,
                "127.0.0.1",
                DEFAULT_HTTP_PORT,
                Duration::from_secs(10),
            )?;
            srv.stop();

            let mut srv2 =
                spawn_lab_server("original", lab, app, "", DEFAULT_PG_PORT, DEFAULT_HTTP_PORT)?;
            let restarted = run_capture_controller_http_jsonl(
                &fs::read_to_string(root.join("capture-controller-perm-view-glm-restarted.jsonl"))
                    .map_err(|e| format!("read perm-view restarted jsonl: {e}"))?,
                "127.0.0.1",
                DEFAULT_HTTP_PORT,
                Duration::from_secs(10),
            )?;
            srv2.stop();
            let persisted = parse_json(&run_psql_sql(&db, dump_sql)?)?;

            let native = if !binary.is_empty() {
                run_psql_sql(&db, "TRUNCATE scarlett_threads, source_control_sessions;")?;
                if fixture.is_file() {
                    run_psql_file(&db, &fixture)?;
                }
                let mut nsrv = spawn_lab_server(
                    "native",
                    lab,
                    app,
                    binary,
                    DEFAULT_PG_PORT,
                    DEFAULT_HTTP_PORT,
                )?;
                let res = run_capture_controller_http_jsonl(
                    &fs::read_to_string(root.join("capture-controller-perm-view-glm.jsonl"))
                        .map_err(|e| format!("read perm-view jsonl: {e}"))?,
                    "127.0.0.1",
                    DEFAULT_HTTP_PORT,
                    Duration::from_secs(10),
                )?;
                nsrv.stop();
                res
            } else {
                JsonValue::Array(Vec::new())
            };

            let report = JsonValue::object(vec![
                ("first", first),
                ("restarted", restarted),
                ("seeded", seeded),
                ("persisted", persisted),
                ("native", native),
            ]);
            println!("{}", report.to_compact_string());
            Ok(())
        },
    )
}

pub fn cmd_capture_controller_permissions_write_5090(args: &[String]) -> Result<(), String> {
    run_generic_bwrap_capture(
        "capture-controller-permissions-write-5090",
        args,
        "perm-write-5090",
        None,
        |lab, app, binary, root| {
            let mut pg = PgCluster::from_existing(lab, DEFAULT_PG_PORT);
            pg.start(10)?;
            pg.createdb("scarlett_rust_parity")?;
            let db = pg.database_url("scarlett_rust_parity");
            let dump_sql = "SELECT COALESCE(json_agg(json_build_object('id',id,'metadata',metadata) ORDER BY id),'[]'::json) FROM scarlett_threads WHERE id LIKE 'perm-write-%';";

            let mut srv =
                spawn_lab_server("original", lab, app, "", DEFAULT_PG_PORT, DEFAULT_HTTP_PORT)?;
            let fixture = root.join("sql/factory-controller-permissions-write-5090-fixtures.sql");
            if fixture.is_file() {
                run_psql_file(&db, &fixture)?;
            }
            let seeded = parse_json(&run_psql_sql(&db, dump_sql)?)?;
            let inputs_raw = fs::read_to_string(
                root.join("capture-controller-permissions-write-5090-inputs.jsonl"),
            )
            .map_err(|e| format!("read perm-write inputs: {e}"))?;
            let first = run_capture_controller_http_jsonl(
                &inputs_raw,
                "127.0.0.1",
                DEFAULT_HTTP_PORT,
                Duration::from_secs(10),
            )?;
            let first_rules = parse_json(&run_psql_sql(&db, dump_sql)?)?;
            srv.stop();

            let mut srv2 =
                spawn_lab_server("original", lab, app, "", DEFAULT_PG_PORT, DEFAULT_HTTP_PORT)?;
            let restarted = run_capture_controller_http_jsonl(
                &fs::read_to_string(
                    root.join("capture-controller-permissions-write-5090-restarted.jsonl"),
                )
                .map_err(|e| format!("read perm-write restarted: {e}"))?,
                "127.0.0.1",
                DEFAULT_HTTP_PORT,
                Duration::from_secs(10),
            )?;
            srv2.stop();
            let persisted = parse_json(&run_psql_sql(&db, dump_sql)?)?;

            let mut native_rows = JsonValue::Array(Vec::new());
            let mut native_rules = JsonValue::Array(Vec::new());
            if !binary.is_empty() {
                run_psql_sql(&db, "TRUNCATE scarlett_threads, source_control_sessions;")?;
                if fixture.is_file() {
                    run_psql_file(&db, &fixture)?;
                }
                let mut nsrv = spawn_lab_server(
                    "native",
                    lab,
                    app,
                    binary,
                    DEFAULT_PG_PORT,
                    DEFAULT_HTTP_PORT,
                )?;
                let filtered: String = parse_jsonl(&inputs_raw)?
                    .into_iter()
                    .filter(|v| {
                        !v.get("originalOnly")
                            .and_then(JsonValue::as_bool)
                            .unwrap_or(false)
                    })
                    .map(|v| v.to_compact_string())
                    .collect::<Vec<_>>()
                    .join("\n");
                native_rows = run_capture_controller_http_jsonl(
                    &filtered,
                    "127.0.0.1",
                    DEFAULT_HTTP_PORT,
                    Duration::from_secs(10),
                )?;
                nsrv.stop();
                native_rules = parse_json(&run_psql_sql(&db, dump_sql)?)?;
                assert_equal_text(
                    "permissions write rules",
                    &first_rules.to_canonical_string(),
                    &native_rules.to_canonical_string(),
                )?;
            }

            let report = JsonValue::object(vec![
                ("first", first),
                ("restarted", restarted),
                ("seeded", seeded),
                ("persisted", persisted),
                ("native", native_rows),
                ("firstRules", first_rules),
                ("nativeRules", native_rules),
            ]);
            println!("{}", report.to_compact_string());
            Ok(())
        },
    )
}

pub fn cmd_capture_controller_state_write_glm(args: &[String]) -> Result<(), String> {
    let native_only = env::var("STATE_WRITE_NATIVE_ONLY").unwrap_or_default() == "yes";
    if args.first().map(String::as_str) != Some("--inner") {
        let app_manifest = repo_root()?.join("Cargo.toml");
        let status = Command::new("cargo")
            .args([
                "build",
                "--locked",
                "--manifest-path",
                &app_manifest.to_string_lossy(),
                "--package",
                "scarlett-server",
                "--bin",
                "capture-controller-state-write",
            ])
            .status()
            .map_err(|e| format!("failed to build capture-controller-state-write: {e}"))?;
        if !status.success() {
            return Err("cargo build capture-controller-state-write failed".to_string());
        }
    }
    let out_file = if native_only {
        None
    } else {
        Some("factory-controller-state-write-glm-original.json")
    };
    run_generic_bwrap_capture(
        "capture-controller-state-write-glm",
        args,
        "state-write",
        out_file,
        |lab, app, binary, root| {
            let helper = env::var("HELPER").unwrap_or_else(|_| {
                env::var("CARGO_TARGET_DIR")
                    .map(|d| format!("{d}/debug/capture-controller-state-write"))
                    .unwrap_or_else(|_| {
                        repo_root()
                            .map(|repo| repo.join("target/debug/capture-controller-state-write").display().to_string())
                            .unwrap_or_else(|_| "target/debug/capture-controller-state-write".to_string())
                    })
            });
            let mut pg = PgCluster::from_existing(lab, DEFAULT_PG_PORT);
            pg.start(10)?;
            let db = pg.database_url("scarlett_rust_parity");
            let kinds: Vec<&str> = if native_only {
                if binary.is_empty() {
                    return Err("Native-only replay requires a candidate binary.".to_string());
                }
                fs::copy(
                    root.join("factory-controller-state-write-glm-original.json"),
                    lab.join("original.json"),
                )
                .map_err(|e| format!("copy original.json: {e}"))?;
                vec!["native"]
            } else if binary.is_empty() {
                vec!["original"]
            } else {
                vec!["original", "native"]
            };

            for kind in kinds {
                pg.dropdb("scarlett_rust_parity", true)?;
                pg.createdb("scarlett_rust_parity")?;
                let mut srv =
                    spawn_lab_server(kind, lab, app, binary, DEFAULT_PG_PORT, DEFAULT_HTTP_PORT)?;
                let out = Command::new(&helper)
                    .env("DATABASE_URL", &db)
                    .env("SCARLETT_PARITY_DISPOSABLE_DB", "yes")
                    .output()
                    .map_err(|e| format!("failed to run {helper}: {e}"))?;
                srv.stop();
                if !out.status.success() {
                    return Err(format!(
                        "{helper} failed: {}",
                        String::from_utf8_lossy(&out.stderr)
                    ));
                }
                fs::write(lab.join(format!("{kind}.json")), &out.stdout)
                    .map_err(|e| format!("write {kind}.json: {e}"))?;
            }
            if !binary.is_empty() {
                let orig = strip_state_row_timestamps(parse_json(
                    &fs::read_to_string(lab.join("original.json"))
                        .map_err(|e| format!("read original.json: {e}"))?,
                )?);
                let nat = strip_state_row_timestamps(parse_json(
                    &fs::read_to_string(lab.join("native.json"))
                        .map_err(|e| format!("read native.json: {e}"))?,
                )?);
                assert_equal_text(
                    "controller state write",
                    &orig.to_canonical_string(),
                    &nat.to_canonical_string(),
                )?;
            }
            Ok(())
        },
    )
}

fn strip_state_row_timestamps(mut val: JsonValue) -> JsonValue {
    if let JsonValue::Object(ref mut entries) = val {
        for (k, v) in entries.iter_mut() {
            if k == "stateRows"
                && let JsonValue::Object(row_groups) = v
            {
                for (_, group) in row_groups.iter_mut() {
                    if let JsonValue::Array(items) = group {
                        for item in items.iter_mut() {
                            item.remove_key("createdAt");
                            item.remove_key("updatedAt");
                            item.remove_key("createdAtZ");
                            item.remove_key("updatedAtZ");
                        }
                    }
                }
            }
        }
    }
    val
}

pub fn cmd_capture_controller_steer(args: &[String]) -> Result<(), String> {
    run_generic_bwrap_capture(
        "capture-controller-steer",
        args,
        "steer",
        None,
        |lab, app, _binary, root| {
            let mut pg = PgCluster::from_existing(lab, DEFAULT_PG_PORT);
            pg.start(10)?;
            pg.createdb("scarlett_rust_parity")?;
            let db = pg.database_url("scarlett_rust_parity");
            let mut srv =
                spawn_lab_server("original", lab, app, "", DEFAULT_PG_PORT, DEFAULT_HTTP_PORT)?;
            run_psql_sql(
                &db,
                "INSERT INTO scarlett_threads (id,\"resourceId\",title,metadata,\"createdAt\",\"updatedAt\") VALUES ('steer-cold-thread','local','Cold steer synthetic','{}',now(),now()), ('steer-foreign-thread','steer-foreign-res','Foreign steer synthetic','{}',now(),now()) ON CONFLICT (id) DO NOTHING;",
            )?;

            let raw_cases = fs::read_to_string(root.join("capture-controller-steer.jsonl"))
                .map_err(|e| format!("read capture-controller-steer.jsonl: {e}"))?;
            let mut cases = vec![JsonValue::object(vec![
                ("name", JsonValue::String("create".to_string())),
                (
                    "path",
                    JsonValue::String("/api/agent-controller/code/sessions".to_string()),
                ),
                (
                    "body",
                    JsonValue::object(vec![
                        ("sessionId", JsonValue::String("steer-live".to_string())),
                        ("resourceId", JsonValue::String("local".to_string())),
                    ]),
                ),
                ("origin", JsonValue::Bool(true)),
                ("contentType", JsonValue::Bool(true)),
            ])];
            for mut case in parse_jsonl(&raw_cases)? {
                if case.get("name").and_then(JsonValue::as_str) == Some("steer_oversize_413") {
                    case.set_key("body", JsonValue::String("x".repeat(5_242_880)));
                }
                cases.push(case);
            }

            let mut req_lines = Vec::new();
            for case in &cases {
                let name = case.get("name").and_then(JsonValue::as_str).unwrap_or("");
                let base_path = case.get("path").and_then(JsonValue::as_str).unwrap_or("");
                let path = match case.get("query").and_then(JsonValue::as_str) {
                    Some(q) if !q.is_empty() => format!("{base_path}?{q}"),
                    _ => base_path.to_string(),
                };
                let mut headers = Vec::new();
                if case
                    .get("origin")
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(false)
                {
                    headers.push((
                        "origin".to_string(),
                        JsonValue::String("http://127.0.0.1:4127".to_string()),
                    ));
                }
                if case
                    .get("contentType")
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(false)
                {
                    headers.push((
                        "content-type".to_string(),
                        JsonValue::String("application/json".to_string()),
                    ));
                }
                let mut req = JsonValue::object(vec![
                    ("name", JsonValue::String(name.to_string())),
                    ("method", JsonValue::String("POST".to_string())),
                    ("path", JsonValue::String(path)),
                    ("response", JsonValue::String("body".to_string())),
                    ("headers", JsonValue::Object(headers)),
                ]);
                if let Some(body) = case.get("body") {
                    req.set_key("body", body.clone());
                }
                req_lines.push(req.to_compact_string());
            }

            let http_res = run_capture_controller_http_jsonl(
                &req_lines.join("\n"),
                "127.0.0.1",
                DEFAULT_HTTP_PORT,
                Duration::from_secs(10),
            )?;
            srv.stop();
            let rows = http_res
                .as_array()
                .ok_or_else(|| "expected array".to_string())?;
            let live_res = rows
                .first()
                .filter(|r| r.get("status").and_then(JsonValue::as_u64) == Some(200))
                .and_then(|r| r.get("body"))
                .and_then(|b| b.get("resourceId"))
                .and_then(JsonValue::as_str)
                .ok_or_else(|| "controller session creation failed".to_string())?;
            let mut merged = Vec::new();
            for (case, row) in cases.iter().skip(1).zip(rows.iter().skip(1)) {
                let mut entry = case.clone();
                entry.set_key(
                    "status",
                    row.get("status").cloned().unwrap_or(JsonValue::Null),
                );
                entry.set_key(
                    "response",
                    row.get("body").cloned().unwrap_or(JsonValue::Null),
                );
                if entry.has_key("live") {
                    entry.set_key("live", JsonValue::String(live_res.to_string()));
                }
                merged.push(entry);
            }
            let out = JsonValue::object(vec![("requests", JsonValue::Array(merged))]);
            println!("{}", out.to_compact_string());
            Ok(())
        },
    )
}

pub fn normalize_uuid_v4_id_field(mut val: JsonValue) -> JsonValue {
    if let JsonValue::Array(ref mut items) = val {
        for item in items.iter_mut() {
            if let Some(body) = item.get("body").cloned()
                && let Some(id) = body.get("id").and_then(JsonValue::as_str)
                && is_uuid_v4(id)
            {
                let mut updated = body.clone();
                updated.set_key("id", JsonValue::String("<uuid>".to_string()));
                item.set_key("body", updated);
            }
        }
    }
    val
}

pub fn cmd_capture_controller_thread_clone_glm(args: &[String]) -> Result<(), String> {
    run_generic_bwrap_capture(
        "capture-controller-thread-clone-glm",
        args,
        "thread-clone-glm",
        Some("rust-controller-thread-clone-glm-original.json"),
        |lab, app, binary, root| {
            let mut pg = PgCluster::from_existing(lab, DEFAULT_PG_PORT);
            pg.start(30)?;
            pg.createdb("scarlett_rust_parity")?;
            let db = pg.database_url("scarlett_rust_parity");

            let rows_sql = "SELECT COALESCE(json_agg(json_build_object('id', CASE WHEN id ~ '^[0-9a-f]{8}-' THEN '<uuid>' ELSE id END, 'resourceId',\"resourceId\",'title',title,'metadata',metadata, 'createdAtIsZ', \"createdAt\" = \"createdAtZ\" AT TIME ZONE 'UTC', 'updatedAtIsZ', \"updatedAt\" = \"updatedAtZ\" AT TIME ZONE 'UTC') ORDER BY \"createdAtZ\", id),'[]'::json) FROM scarlett_threads WHERE id LIKE 'thread-clone-glm-%' OR metadata ? 'clone';";
            let msgs_sql = "SELECT COALESCE(json_agg(json_build_object('content', content, 'role', role, 'type', type, 'resourceId',\"resourceId\") ORDER BY content, role, type),'[]'::json) FROM scarlett_messages WHERE thread_id IN (SELECT id FROM scarlett_threads WHERE metadata ? 'clone');";
            let ids_sql = "SELECT COALESCE(json_agg(json_build_object('session_id', session_id, 'user_id', user_id, 'org_id', org_id) ORDER BY session_id),'[]'::json) FROM source_control_sessions WHERE session_id LIKE 'thread-clone-glm-%';";

            let mut srv =
                spawn_lab_server("original", lab, app, "", DEFAULT_PG_PORT, DEFAULT_HTTP_PORT)?;
            srv.stop();
            let fixture = root.join("sql/factory-controller-thread-clone-glm-fixtures.sql");
            if fixture.is_file() {
                run_psql_file(&db, &fixture)?;
            }
            let mut srv =
                spawn_lab_server("original", lab, app, "", DEFAULT_PG_PORT, DEFAULT_HTTP_PORT)?;
            let reqs = fs::read_to_string(root.join("capture-controller-thread-clone-glm.jsonl"))
                .map_err(|e| format!("read thread-clone jsonl: {e}"))?;
            let http = normalize_uuid_v4_id_field(run_capture_controller_http_jsonl(
                &reqs,
                "127.0.0.1",
                DEFAULT_HTTP_PORT,
                Duration::from_secs(10),
            )?);
            srv.stop();
            let orig = JsonValue::object(vec![
                ("requests", http),
                ("threads", parse_json(&run_psql_sql(&db, rows_sql)?)?),
                ("messages", parse_json(&run_psql_sql(&db, msgs_sql)?)?),
                ("sessions", parse_json(&run_psql_sql(&db, ids_sql)?)?),
            ]);
            fs::write(
                lab.join("original.json"),
                format!("{}\n", orig.to_compact_string()),
            )
            .map_err(|e| format!("write original.json: {e}"))?;

            if !binary.is_empty() {
                run_psql_sql(&db, "DELETE FROM scarlett_threads WHERE metadata ? 'clone';")?;
                let mut nsrv = spawn_lab_server(
                    "native",
                    lab,
                    app,
                    binary,
                    DEFAULT_PG_PORT,
                    DEFAULT_HTTP_PORT,
                )?;
                let nhttp = normalize_uuid_v4_id_field(run_capture_controller_http_jsonl(
                    &reqs,
                    "127.0.0.1",
                    DEFAULT_HTTP_PORT,
                    Duration::from_secs(10),
                )?);
                nsrv.stop();
                let nat = JsonValue::object(vec![
                    ("requests", nhttp),
                    ("threads", parse_json(&run_psql_sql(&db, rows_sql)?)?),
                    ("messages", parse_json(&run_psql_sql(&db, msgs_sql)?)?),
                    ("sessions", parse_json(&run_psql_sql(&db, ids_sql)?)?),
                ]);
                assert_equal_text(
                    "thread-clone",
                    &orig.to_canonical_string(),
                    &nat.to_canonical_string(),
                )?;
            }
            Ok(())
        },
    )
}

pub fn cmd_capture_controller_thread_create_glm(args: &[String]) -> Result<(), String> {
    run_generic_bwrap_capture(
        "capture-controller-thread-create-glm",
        args,
        "thread-create-glm",
        Some("rust-controller-thread-create-glm-original.json"),
        |lab, app, binary, root| {
            let mut pg = PgCluster::from_existing(lab, DEFAULT_PG_PORT);
            pg.start(30)?;
            pg.createdb("scarlett_rust_parity")?;
            let db = pg.database_url("scarlett_rust_parity");

            let rows_sql = "SELECT COALESCE(json_agg(json_build_object('id', CASE WHEN id ~ '^[0-9a-f]{8}-' THEN '<uuid>' ELSE id END, 'resourceId',\"resourceId\",'title',title,'metadata',metadata, 'createdAtIsZ', \"createdAt\" = \"createdAtZ\" AT TIME ZONE 'UTC', 'updatedAtIsZ', \"updatedAt\" = \"updatedAtZ\" AT TIME ZONE 'UTC') ORDER BY \"createdAtZ\", id),'[]'::json) FROM scarlett_threads WHERE id LIKE 'thread-create-glm-%' OR \"resourceId\" IN ('local','foreign-synthetic','peer-user','thread-create-glm-self');";
            let ids_sql = "SELECT COALESCE(json_agg(json_build_object('session_id', session_id, 'user_id', user_id, 'org_id', org_id) ORDER BY session_id),'[]'::json) FROM source_control_sessions WHERE session_id LIKE 'thread-create-glm-%';";

            let mut srv =
                spawn_lab_server("original", lab, app, "", DEFAULT_PG_PORT, DEFAULT_HTTP_PORT)?;
            srv.stop();
            let fixture = root.join("sql/factory-controller-thread-create-glm-fixtures.sql");
            if fixture.is_file() {
                run_psql_file(&db, &fixture)?;
            }
            let mut srv =
                spawn_lab_server("original", lab, app, "", DEFAULT_PG_PORT, DEFAULT_HTTP_PORT)?;
            let reqs = fs::read_to_string(root.join("capture-controller-thread-create-glm.jsonl"))
                .map_err(|e| format!("read thread-create jsonl: {e}"))?;
            let http = normalize_uuid_v4_id_field(run_capture_controller_http_jsonl(
                &reqs,
                "127.0.0.1",
                DEFAULT_HTTP_PORT,
                Duration::from_secs(10),
            )?);
            srv.stop();
            let orig = JsonValue::object(vec![
                ("requests", http),
                ("threads", parse_json(&run_psql_sql(&db, rows_sql)?)?),
                ("sessions", parse_json(&run_psql_sql(&db, ids_sql)?)?),
            ]);
            fs::write(
                lab.join("original.json"),
                format!("{}\n", orig.to_compact_string()),
            )
            .map_err(|e| format!("write original.json: {e}"))?;

            if !binary.is_empty() {
                run_psql_sql(
                    &db,
                    "DELETE FROM scarlett_threads WHERE id NOT IN ('thread-create-glm-foreign','thread-create-glm-self','thread-create-glm-peer');",
                )?;
                let mut nsrv = spawn_lab_server(
                    "native",
                    lab,
                    app,
                    binary,
                    DEFAULT_PG_PORT,
                    DEFAULT_HTTP_PORT,
                )?;
                let nhttp = normalize_uuid_v4_id_field(run_capture_controller_http_jsonl(
                    &reqs,
                    "127.0.0.1",
                    DEFAULT_HTTP_PORT,
                    Duration::from_secs(10),
                )?);
                nsrv.stop();
                let nat = JsonValue::object(vec![
                    ("requests", nhttp),
                    ("threads", parse_json(&run_psql_sql(&db, rows_sql)?)?),
                    ("sessions", parse_json(&run_psql_sql(&db, ids_sql)?)?),
                ]);
                assert_equal_text(
                    "thread-create",
                    &orig.to_canonical_string(),
                    &nat.to_canonical_string(),
                )?;
            }
            Ok(())
        },
    )
}

pub fn cmd_capture_controller_tool_suspension_glm(args: &[String]) -> Result<(), String> {
    let native_only = env::var("NATIVE_ONLY").unwrap_or_default() == "yes";
    if args.first().map(String::as_str) != Some("--inner") {
        let app_manifest = repo_root()?.join("Cargo.toml");
        let status = Command::new("cargo")
            .args([
                "build",
                "--locked",
                "--manifest-path",
                &app_manifest.to_string_lossy(),
                "--package",
                "scarlett-server",
                "--bin",
                "capture-controller-tool-suspension",
            ])
            .status()
            .map_err(|e| format!("failed to build capture-controller-tool-suspension: {e}"))?;
        if !status.success() {
            return Err("cargo build capture-controller-tool-suspension failed".to_string());
        }
    }
    let out_file = if native_only {
        None
    } else {
        Some("rust-controller-tool-suspension-glm-original.json")
    };
    run_generic_bwrap_capture(
        "capture-controller-tool-suspension-glm",
        args,
        "tool-suspension-glm",
        out_file,
        |lab, app, binary, root| {
            let pg_port = env_u16("CAPTURE_PG_PORT", DEFAULT_PG_PORT)?;
            let http_port = env_u16("CAPTURE_HTTP_PORT", DEFAULT_HTTP_PORT)?;
            let helper = env::var("HELPER").unwrap_or_else(|_| {
                env::var("CARGO_TARGET_DIR")
                    .map(|d| format!("{d}/debug/capture-controller-tool-suspension"))
                    .unwrap_or_else(|_| {
                        repo_root()
                            .map(|repo| repo.join("target/debug/capture-controller-tool-suspension").display().to_string())
                            .unwrap_or_else(|_| "target/debug/capture-controller-tool-suspension".to_string())
                    })
            });
            let mut pg = PgCluster::from_existing(lab, pg_port);
            pg.start(10)?;
            pg.createdb("scarlett_rust_parity")?;
            let db = pg.database_url("scarlett_rust_parity");
            let fixture = root.join("sql/factory-controller-tool-suspension-glm-fixtures.sql");

            let run_one = |kind: &str| -> Result<JsonValue, String> {
                let mut srv = spawn_lab_server(kind, lab, app, binary, pg_port, http_port)?;
                srv.stop();
                if fixture.is_file() {
                    run_psql_file(&db, &fixture)?;
                }
                let before = dump_tool_suspension_rows(&db, false)?;
                let mut srv = spawn_lab_server(kind, lab, app, binary, pg_port, http_port)?;
                let out = Command::new(&helper)
                    .env("CAPTURE_HTTP_PORT", http_port.to_string())
                    .env("BASE", format!("http://127.0.0.1:{http_port}"))
                    .output()
                    .map_err(|e| format!("run {helper}: {e}"))?;
                srv.stop();
                if !out.status.success() {
                    return Err(format!(
                        "{helper} failed: {}",
                        String::from_utf8_lossy(&out.stderr)
                    ));
                }
                let reqs = parse_json(&String::from_utf8_lossy(&out.stdout))?;
                let after = dump_tool_suspension_rows(&db, true)?;
                Ok(JsonValue::object(vec![
                    ("requests", reqs),
                    ("before", before),
                    ("after", after),
                ]))
            };

            if native_only {
                let expected = parse_json(
                    &fs::read_to_string(
                        root.join("rust-controller-tool-suspension-glm-original.json"),
                    )
                    .map_err(|e| format!("read original fixture: {e}"))?,
                )?;
                let actual = run_one("native")?;
                assert_equal_text(
                    "tool-suspension native-only",
                    &expected.to_canonical_string(),
                    &actual.to_canonical_string(),
                )?;
                return Ok(());
            }

            let orig = run_one("original")?;
            fs::write(
                lab.join("original.json"),
                format!("{}\n", orig.to_compact_string()),
            )
            .map_err(|e| format!("write original.json: {e}"))?;
            if !binary.is_empty() {
                pg.dropdb("scarlett_rust_parity", false)?;
                pg.createdb("scarlett_rust_parity")?;
                let nat = run_one("native")?;
                assert_equal_text(
                    "tool-suspension",
                    &orig.to_canonical_string(),
                    &nat.to_canonical_string(),
                )?;
            }
            Ok(())
        },
    )
}

fn dump_tool_suspension_rows(db: &str, exclude_active: bool) -> Result<JsonValue, String> {
    let (t_e, m_e, s_e, v_e) = if exclude_active {
        (
            "id NOT LIKE 'ts-glm-r%'",
            "thread_id NOT LIKE 'ts-glm-r%'",
            "\"threadId\" NOT LIKE 'ts-glm-r%'",
            "metadata->>'thread_id' NOT LIKE 'ts-glm-r%'",
        )
    } else {
        ("TRUE", "TRUE", "TRUE", "TRUE")
    };
    let threads = parse_json(&run_psql_sql(
        db,
        &format!(
            "SELECT COALESCE(json_agg(json_build_object('id',id,'resourceId',\"resourceId\") ORDER BY id),'[]'::json) FROM scarlett_threads WHERE id LIKE 'ts-glm-%' AND {t_e};"
        ),
    )?)?;
    let messages = parse_json(&run_psql_sql(
        db,
        &format!(
            "SELECT COALESCE(json_agg(json_build_object('id',id,'threadId',thread_id) ORDER BY id),'[]'::json) FROM scarlett_messages WHERE thread_id LIKE 'ts-glm-%' AND {m_e};"
        ),
    )?)?;
    let states = parse_json(&run_psql_sql(
        db,
        &format!(
            "SELECT COALESCE(json_agg(json_build_object('threadId',\"threadId\",'type',type) ORDER BY \"threadId\",type),'[]'::json) FROM scarlett_thread_state WHERE \"threadId\" LIKE 'ts-glm-%' AND {s_e};"
        ),
    )?)?;
    let has_mem = run_psql_sql(db, "SELECT to_regclass('memory_messages') IS NOT NULL;")? == "t";
    let vectors = if has_mem {
        parse_json(&run_psql_sql(
            db,
            &format!(
                "SELECT COALESCE(json_agg(json_build_object('id',id,'threadId',metadata->>'thread_id') ORDER BY id),'[]'::json) FROM memory_messages WHERE metadata->>'thread_id' LIKE 'ts-glm-%' AND {v_e};"
            ),
        )?)?
    } else {
        JsonValue::Array(Vec::new())
    };
    Ok(JsonValue::object(vec![
        ("threads", threads),
        ("messages", messages),
        ("states", states),
        ("vectors", vectors),
    ]))
}

pub fn cmd_capture_live_controller_http(args: &[String]) -> Result<(), String> {
    if args.first().map(String::as_str) != Some("--inner") {
        let app_manifest = repo_root()?.join("Cargo.toml");
        let status = Command::new("cargo")
            .args([
                "build",
                "--locked",
                "--manifest-path",
                &app_manifest.to_string_lossy(),
                "--package",
                "scarlett-server",
                "--bin",
                "capture-live-controller-http",
            ])
            .status()
            .map_err(|e| format!("failed to build capture-live-controller-http: {e}"))?;
        if !status.success() {
            return Err("cargo build capture-live-controller-http failed".to_string());
        }
    }
    run_generic_bwrap_capture(
        "capture-live-controller-http",
        args,
        "live-controller-http",
        None,
        |lab, app, _binary, _root| {
            let mut pg = PgCluster::from_existing(lab, DEFAULT_PG_PORT);
            pg.start(10)?;
            pg.createdb("scarlett_rust_parity")?;
            let db = pg.database_url("scarlett_rust_parity");
            let fake_bin = env::var("FAKE_PROVIDER_SERVER")
                .map_err(|_| "FAKE_PROVIDER_SERVER env var required".to_string())?;
            let http_helper =
                env::var("HTTP_HELPER").map_err(|_| "HTTP_HELPER env var required".to_string())?;
            let path_env = env::var("PATH").unwrap_or_default();
            let home = lab.join("home").to_string_lossy().into_owned();
            let provider_log = lab.join("provider.jsonl").to_string_lossy().into_owned();

            let mut fake = ManagedProcess::spawn_clean(
                &fake_bin,
                &[],
                &[
                    ("PATH", &path_env),
                    ("HOME", &home),
                    ("FAKE_PROVIDER_PORT", "4131"),
                    ("FAKE_PROVIDER_LOG", &provider_log),
                ],
                None,
                &lab.join("provider.log"),
            )?;
            wait_health_ready(4131, &mut fake, 55)?;
            let mut srv =
                spawn_lab_server("original", lab, app, "", DEFAULT_PG_PORT, DEFAULT_HTTP_PORT)?;
            let out = Command::new(&http_helper)
                .output()
                .map_err(|e| format!("run {http_helper}: {e}"))?;
            srv.stop();
            fake.stop();
            if !out.status.success() {
                return Err(format!(
                    "{http_helper} failed: {}",
                    String::from_utf8_lossy(&out.stderr)
                ));
            }
            let mut http_val = parse_json(&String::from_utf8_lossy(&out.stdout))?;
            let rows = parse_json(&run_psql_sql(
                &db,
                "SELECT COALESCE(json_agg(json_build_object('id', id, 'role', role, 'type', type, 'content', content::json, 'resourceId', \"resourceId\", 'threadId', thread_id) ORDER BY COALESCE(\"createdAtZ\", \"createdAt\" AT TIME ZONE 'UTC'), id), '[]'::json) FROM scarlett_messages WHERE thread_id = 'live-http-thread';",
            )?)?;
            let provider_raw = fs::read_to_string(lab.join("provider.jsonl")).unwrap_or_default();
            let provider_reqs: Vec<JsonValue> = parse_jsonl(&provider_raw)?
                .into_iter()
                .map(|entry| {
                    JsonValue::object(vec![
                        (
                            "method",
                            entry.get("method").cloned().unwrap_or(JsonValue::Null),
                        ),
                        (
                            "path",
                            entry.get("path").cloned().unwrap_or(JsonValue::Null),
                        ),
                        (
                            "model",
                            entry
                                .get("body")
                                .and_then(|b| b.get("model"))
                                .cloned()
                                .unwrap_or(JsonValue::Null),
                        ),
                        (
                            "stream",
                            entry
                                .get("body")
                                .and_then(|b| b.get("stream"))
                                .cloned()
                                .unwrap_or(JsonValue::Bool(false)),
                        ),
                    ])
                })
                .collect();
            http_val.set_key("storedRows", rows);
            http_val.set_key("providerRequests", JsonValue::Array(provider_reqs));
            println!("{}", http_val.to_compact_string());
            Ok(())
        },
    )
}

pub fn cmd_capture_thread_messages(args: &[String]) -> Result<(), String> {
    if args.first().map(String::as_str) == Some("--inner") {
        let lab = PathBuf::from(env::var("LAB").map_err(|_| "LAB required".to_string())?);
        let app = PathBuf::from(env::var("APP").map_err(|_| "APP required".to_string())?);
        let root = parity_root()?;
        let mut pg = PgCluster::from_existing(&lab, DEFAULT_PG_PORT);
        pg.start(10)?;
        pg.createdb("scarlett_rust_parity")?;
        let db = pg.database_url("scarlett_rust_parity");
        let mut srv = spawn_lab_server(
            "original",
            &lab,
            &app,
            "",
            DEFAULT_PG_PORT,
            DEFAULT_HTTP_PORT,
        )?;
        for sql_rel in [
            "sql/transcript-fixtures.sql",
            "project-storage-fixtures.sql",
            "sql/session-storage-fixtures.sql",
            "sql/factory-controller-thread-messages-fixtures.sql",
        ] {
            let path = root.join(sql_rel);
            if path.is_file() {
                run_psql_file(&db, &path)?;
            }
        }
        let inputs =
            fs::read_to_string(root.join("factory-controller-thread-messages-inputs.jsonl"))
                .map_err(|e| format!("read thread-messages inputs: {e}"))?;
        let rows = run_capture_controller_http_jsonl(
            &inputs,
            "127.0.0.1",
            DEFAULT_HTTP_PORT,
            Duration::from_secs(10),
        )?;
        srv.stop();
        let mut lines = Vec::new();
        if let Some(arr) = rows.as_array() {
            for item in arr {
                lines.push(item.to_canonical_string());
            }
        }
        fs::write(lab.join("out.json"), format!("{}\n", lines.join("\n")))
            .map_err(|e| format!("write out.json: {e}"))?;
        return Ok(());
    }

    let app_arg = args.first().ok_or_else(|| {
        "usage: parity-ops capture-thread-messages SHIPPED_FACTORY_APP [OUT]".to_string()
    })?;
    let root = parity_root()?;
    let out = args
        .get(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("factory-controller-thread-messages-original.json"));
    let app = fs::canonicalize(app_arg).map_err(|e| format!("resolve {app_arg}: {e}"))?;
    for tool in [
        "bwrap", "initdb", "pg_ctl", "createdb", "psql", "npm", "node",
    ] {
        require_tool(tool)?;
    }
    let lab = TempDir::new("pg")?;
    let lab_path = lab.path();
    fs::create_dir_all(lab_path.join("home")).map_err(|e| format!("mkdir home: {e}"))?;
    fs::create_dir_all(lab_path.join("scarlett")).map_err(|e| format!("mkdir scarlett: {e}"))?;
    let _pg = PgCluster::init(lab_path, DEFAULT_PG_PORT)?;

    let path_env = env::var("PATH").unwrap_or_default();
    let scarlett_src = lab_path.join("scarlett").to_string_lossy().into_owned();
    let scarlett_dst = app.join(".scarlett").to_string_lossy().into_owned();
    let home_str = lab_path.join("home").to_string_lossy().into_owned();
    let app_str = app.to_string_lossy().into_owned();
    let lab_str = lab_path.to_string_lossy().into_owned();
    let root_str = root.to_string_lossy().into_owned();

    run_self_in_bwrap(
        lab_path,
        &[(&scarlett_src, &scarlett_dst, false)],
        &[
            ("PATH", &path_env),
            ("HOME", &home_str),
            ("APP", &app_str),
            ("LAB", &lab_str),
            ("PARITY_ROOT", &root_str),
        ],
        &["capture-thread-messages", "--inner"],
    )?;
    fs::copy(lab_path.join("out.json"), &out)
        .map_err(|e| format!("copy out.json to {}: {e}", out.display()))?;
    let count = fs::read_to_string(&out)
        .map(|s| s.lines().count())
        .unwrap_or(0);
    println!("captured {count} cases -> {}", out.display());
    Ok(())
}

fn run_generic_bwrap_capture<F>(
    subcmd: &str,
    args: &[String],
    temp_prefix: &str,
    copy_original_to: Option<&str>,
    inner_fn: F,
) -> Result<(), String>
where
    F: FnOnce(&Path, &Path, &str, &Path) -> Result<(), String>,
{
    if args.first().map(String::as_str) == Some("--inner") {
        let lab = PathBuf::from(env::var("LAB").map_err(|_| "LAB env var required".to_string())?);
        let app = PathBuf::from(env::var("APP").unwrap_or_default());
        let binary = env::var("BINARY").unwrap_or_default();
        let root = parity_root()?;
        return inner_fn(&lab, &app, &binary, &root);
    }

    let app_arg = args
        .first()
        .ok_or_else(|| format!("usage: parity-ops {subcmd} SHIPPED_FACTORY_APP [NATIVE_BINARY]"))?;
    let app = fs::canonicalize(app_arg).map_err(|e| format!("resolve {app_arg}: {e}"))?;
    ensure_no_runtime_env_files(&app)?;
    let binary = match args.get(1) {
        Some(b) if !b.is_empty() => {
            Some(fs::canonicalize(b).map_err(|e| format!("resolve {b}: {e}"))?)
        }
        _ => None,
    };
    let root = parity_root()?;
    let lab = TempDir::new(temp_prefix)?;
    let lab_path = lab.path();
    fs::create_dir_all(lab_path.join("home")).map_err(|e| format!("mkdir home: {e}"))?;
    copy_app_tree(&app, &lab_path.join("app"))?;
    let pg_port = env_u16("CAPTURE_PG_PORT", DEFAULT_PG_PORT)?;
    let _pg = PgCluster::init(lab_path, pg_port)?;

    let path_env = env::var("PATH").unwrap_or_default();
    let home_str = lab_path.join("home").to_string_lossy().into_owned();
    let app_str = lab_path.join("app").to_string_lossy().into_owned();
    let lab_str = lab_path.to_string_lossy().into_owned();
    let bin_str = binary
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let root_str = root.to_string_lossy().into_owned();

    run_self_in_bwrap(
        lab_path,
        &[],
        &[
            ("PATH", &path_env),
            ("HOME", &home_str),
            ("APP", &app_str),
            ("LAB", &lab_str),
            ("BINARY", &bin_str),
            ("PARITY_ROOT", &root_str),
        ],
        &[subcmd, "--inner"],
    )?;

    if let Some(dest_name) = copy_original_to {
        let src = lab_path.join("original.json");
        if src.is_file() {
            fs::copy(&src, root.join(dest_name))
                .map_err(|e| format!("copy original.json -> {dest_name}: {e}"))?;
        }
    }
    Ok(())
}
