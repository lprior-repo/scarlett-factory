use std::collections::{BTreeMap, HashMap};
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::capture_controller::{LabSuite, cmd_capture_controller_lab};
use crate::http::{http_request, run_capture_controller_http_jsonl};
use crate::json::{JsonValue, parse_json, parse_jsonl};
use crate::util::{
    DEFAULT_ENCRYPTION_KEY, DEFAULT_HTTP_PORT, DEFAULT_PG_PORT, DEFAULT_STATE_SECRET,
    ManagedProcess, PgCluster, TempDir, assert_equal_text, copy_app_tree,
    ensure_no_runtime_env_files, normalize_uuids_and_timestamps, parity_root, repo_root, run_psql_file,
    run_psql_sql, run_self_in_bwrap, sha256_hex, wait_health_ready,
};

pub const WEB_PROVIDER_KEY_ROWS_SQL: &str = "SELECT COALESCE(json_agg(json_build_object('orgId',org_id,'userId',user_id,'provider',provider,'type',type,'data',CASE WHEN data::text LIKE '\"scarlett:factory-secret:v1:%' THEN 'encrypted' ELSE data::text END,'refreshFailed',refresh_failed_at IS NOT NULL,'createdAgo',extract(epoch from now() - created_at)::int < 600,'updatedAgo',extract(epoch from now() - updated_at)::int < 600,'createdBeforeUpdated',created_at <= updated_at) ORDER BY org_id, provider, user_id NULLS FIRST),'[]'::json) FROM model_provider_credentials;";

pub const WEB_CONFIG_PROVIDERS_SELECTION_SQL: &str = "SELECT json_build_object('selection', metadata->'factoryModelSelection', 'model', metadata->'currentModelId', 'thinking', metadata->'thinkingLevel') FROM scarlett_threads WHERE id='model-selection-thread' AND \"resourceId\"='local';";

pub const WEB_CUSTOM_PROVIDERS_ROWS_SQL: &str = "SELECT jsonb_build_object('user', COALESCE((SELECT jsonb_agg(jsonb_build_object('id', provider_id, 'name', name, 'url', url, 'models', models, 'auth', auth_scheme, 'key', api_key IS NOT NULL, 'headers', headers IS NOT NULL, 'check', last_check) ORDER BY provider_id) FROM user_custom_providers WHERE provider_id LIKE 'capture-%'), '[]'::jsonb), 'org', COALESCE((SELECT jsonb_agg(jsonb_build_object('id', provider_id, 'name', name, 'url', url, 'models', models) ORDER BY provider_id) FROM custom_providers WHERE provider_id LIKE 'capture-%'), '[]'::jsonb));";

pub fn query_web_config_providers_rows(db: &str) -> Result<JsonValue, String> {
    let creds = parse_json(&run_psql_sql(db, WEB_PROVIDER_KEY_ROWS_SQL)?)?;
    let sel_raw = run_psql_sql(db, WEB_CONFIG_PROVIDERS_SELECTION_SQL)?;
    let session = if sel_raw.is_empty() {
        JsonValue::Null
    } else {
        parse_json(&sel_raw)?
    };
    Ok(JsonValue::object(vec![
        ("credentials", creds),
        ("session", session),
    ]))
}

pub fn build_web_config_providers_receipt(input_json: &str) -> Result<JsonValue, String> {
    let mut data = parse_json(input_json)?;
    if let JsonValue::Object(ref mut entries) = data {
        for (k, v) in entries.iter_mut() {
            if k == "requests"
                && let JsonValue::Array(reqs) = v
            {
                for req in reqs.iter_mut() {
                    if let Some(body) = req.get("body").cloned()
                        && let Some(models) = body
                            .get("models")
                            .and_then(JsonValue::as_array)
                            .map(|m| m.to_vec())
                        && !models.is_empty()
                    {
                        let canonical = JsonValue::Array(models.clone()).to_canonical_string();
                        let digest = sha256_hex(canonical.as_bytes());
                        let mut new_body = body;
                        new_body.set_key(
                            "models",
                            JsonValue::object(vec![
                                ("length", JsonValue::Number(models.len().to_string())),
                                ("sha256", JsonValue::String(digest)),
                            ]),
                        );
                        req.set_key("body", new_body);
                    }
                }
            }
        }
    }
    Ok(data)
}

pub fn cmd_capture_web_config_providers(args: &[String]) -> Result<(), String> {
    match args.first().map(String::as_str) {
        Some("--rows") => {
            let db = args
                .get(1)
                .ok_or_else(|| "missing DB URL after --rows".to_string())?;
            let val = query_web_config_providers_rows(db)?;
            println!("{}", val.to_compact_string());
            Ok(())
        }
        Some("--receipt") => {
            let file = args
                .get(1)
                .ok_or_else(|| "missing JSON file after --receipt".to_string())?;
            let raw = fs::read_to_string(file).map_err(|e| format!("read {file}: {e}"))?;
            let receipt = build_web_config_providers_receipt(&raw)?;
            println!("{}", receipt.to_compact_string());
            Ok(())
        }
        _ => {
            let mut lab_args = vec![LabSuite::WebConfigProviders.as_str().to_string()];
            lab_args.extend_from_slice(args);
            cmd_capture_controller_lab(&lab_args)
        }
    }
}

pub fn cmd_capture_web_provider_key(args: &[String]) -> Result<(), String> {
    if args.first().map(String::as_str) == Some("--rows") {
        let db = args
            .get(1)
            .ok_or_else(|| "missing DB URL after --rows".to_string())?;
        let out = run_psql_sql(db, WEB_PROVIDER_KEY_ROWS_SQL)?;
        println!("{out}");
        return Ok(());
    }
    let mut lab_args = vec![LabSuite::WebProviderKey.as_str().to_string()];
    lab_args.extend_from_slice(args);
    cmd_capture_controller_lab(&lab_args)
}

pub fn normalize_custom_provider_json(val: &JsonValue) -> JsonValue {
    match val {
        JsonValue::Array(items) => {
            JsonValue::Array(items.iter().map(normalize_custom_provider_json).collect())
        }
        JsonValue::Object(entries) => {
            let has_latency = entries.iter().any(|(k, _)| k == "latencyMs");
            let has_at_ok =
                entries.iter().any(|(k, _)| k == "at") && entries.iter().any(|(k, _)| k == "ok");
            let mut out = Vec::with_capacity(entries.len());
            for (k, v) in entries {
                let next_v = if has_latency && k == "latencyMs" {
                    JsonValue::Number("0".to_string())
                } else if has_at_ok && k == "at" {
                    JsonValue::String("normalized".to_string())
                } else {
                    normalize_custom_provider_json(v)
                };
                out.push((k.clone(), next_v));
            }
            JsonValue::Object(out)
        }
        other => other.clone(),
    }
}

pub fn normalize_custom_provider_wire(jsonl: &str) -> Result<JsonValue, String> {
    let entries = parse_jsonl(jsonl)?;
    let mut rows = Vec::new();
    for entry in entries {
        let method = entry.get("method").cloned().unwrap_or(JsonValue::Null);
        let path = entry.get("path").cloned().unwrap_or(JsonValue::Null);
        let body = match entry.get("body").and_then(JsonValue::as_str) {
            None | Some("") => JsonValue::Null,
            Some(s) => parse_json(s).unwrap_or_else(|_| JsonValue::String(s.to_string())),
        };
        let mut hdr_map = BTreeMap::new();
        if let Some(hdrs) = entry.get("headers").and_then(JsonValue::as_array) {
            for pair in hdrs {
                if let Some(arr) = pair.as_array()
                    && let (Some(k), Some(v)) =
                        (arr.first().and_then(JsonValue::as_str), arr.get(1).cloned())
                {
                    let lower = k.to_ascii_lowercase();
                    if lower == "authorization" || lower == "x-api-key" || lower.starts_with("x-") {
                        hdr_map.insert(lower, v);
                    }
                }
            }
        }
        let headers = JsonValue::Object(hdr_map.into_iter().collect());
        rows.push(JsonValue::object(vec![
            ("method", method),
            ("path", path),
            ("body", body),
            ("headers", headers),
        ]));
    }
    rows.sort_by_key(JsonValue::to_canonical_string);
    Ok(JsonValue::Array(rows))
}

pub fn web_custom_providers_capture(
    lab: &Path,
    root: &Path,
    side: &str,
    http_port: u16,
) -> Result<(), String> {
    let fixture_bin = lab
        .join("provider-check-fixture")
        .to_string_lossy()
        .into_owned();
    let req_log = lab
        .join(format!("{side}-requests.jsonl"))
        .to_string_lossy()
        .into_owned();
    let path_env = env::var("PATH").unwrap_or_default();
    let mut fixture = ManagedProcess::spawn_clean(
        &fixture_bin,
        &[&req_log],
        &[("PATH", &path_env)],
        None,
        &lab.join(format!("{side}-fixture.log")),
    )?;
    let reqs = fs::read_to_string(root.join("capture-web-custom-providers.jsonl"))
        .map_err(|e| format!("read capture-web-custom-providers.jsonl: {e}"))?;
    let http =
        run_capture_controller_http_jsonl(&reqs, "127.0.0.1", http_port, Duration::from_secs(8))?;
    fixture.stop();
    fs::write(
        lab.join(format!("{side}-http.json")),
        format!("{}\n", http.to_compact_string()),
    )
    .map_err(|e| format!("write {side}-http.json: {e}"))?;
    Ok(())
}

pub fn web_custom_providers_snapshot(
    lab: &Path,
    root: &Path,
    side: &str,
    db: &str,
    compare_against_recorded: bool,
) -> Result<(), String> {
    let rows_raw = run_psql_sql(db, WEB_CUSTOM_PROVIDERS_ROWS_SQL)?;
    fs::write(
        lab.join(format!("{side}-rows.json")),
        format!("{rows_raw}\n"),
    )
    .map_err(|e| format!("write {side}-rows.json: {e}"))?;
    let wire_raw =
        fs::read_to_string(lab.join(format!("{side}-requests.jsonl"))).unwrap_or_default();
    let wire = normalize_custom_provider_wire(&wire_raw)?;
    fs::write(
        lab.join(format!("{side}-wire.json")),
        format!("{}\n", wire.to_canonical_string()),
    )
    .map_err(|e| format!("write {side}-wire.json: {e}"))?;

    if compare_against_recorded {
        let exp_http = normalize_custom_provider_json(&parse_json(
            &fs::read_to_string(root.join("web-custom-providers-original.json"))
                .map_err(|e| format!("read original http: {e}"))?,
        )?);
        let act_http = normalize_custom_provider_json(&parse_json(
            &fs::read_to_string(lab.join(format!("{side}-http.json")))
                .map_err(|e| format!("read {side}-http.json: {e}"))?,
        )?);
        assert_equal_text(
            "custom providers http",
            &exp_http.to_canonical_string(),
            &act_http.to_canonical_string(),
        )?;

        let exp_rows = normalize_custom_provider_json(&parse_json(
            &fs::read_to_string(root.join("web-custom-providers-original-rows.json"))
                .map_err(|e| format!("read original rows: {e}"))?,
        )?);
        let act_rows = normalize_custom_provider_json(&parse_json(&rows_raw)?);
        assert_equal_text(
            "custom providers rows",
            &exp_rows.to_canonical_string(),
            &act_rows.to_canonical_string(),
        )?;

        let exp_wire = fs::read_to_string(root.join("web-custom-providers-original-wire.json"))
            .map_err(|e| format!("read original wire: {e}"))?;
        assert_equal_text(
            "custom providers wire",
            exp_wire.trim(),
            &wire.to_canonical_string(),
        )?;
        let count = act_http.as_array().map_or(0, |a| a.len());
        println!(
            "Matched {count} {side} custom provider requests, persisted rows and provider wire requests."
        );
    }
    Ok(())
}

pub fn cmd_capture_web_custom_providers(args: &[String]) -> Result<(), String> {
    let root = parity_root()?;
    match args.first().map(String::as_str) {
        Some("--capture") => {
            let side = args
                .get(1)
                .ok_or_else(|| "missing side after --capture".to_string())?;
            let lab = PathBuf::from(env::var("LAB").map_err(|_| "LAB required".to_string())?);
            web_custom_providers_capture(&lab, &root, side, DEFAULT_HTTP_PORT)
        }
        Some("--snapshot") => {
            let side = args
                .get(1)
                .ok_or_else(|| "missing side after --snapshot".to_string())?;
            let db = args
                .get(2)
                .ok_or_else(|| "missing db URL after --snapshot".to_string())?;
            let lab = PathBuf::from(env::var("LAB").map_err(|_| "LAB required".to_string())?);
            let compare = !env::var("BINARY").unwrap_or_default().is_empty();
            web_custom_providers_snapshot(&lab, &root, side, db, compare)
        }
        _ => {
            let mut lab_args = vec![LabSuite::WebCustomProviders.as_str().to_string()];
            lab_args.extend_from_slice(args);
            cmd_capture_controller_lab(&lab_args)
        }
    }
}

pub fn standin_handle_request(
    provider: &str,
    method: &str,
    path: &str,
    headers: &[(String, String)],
) -> (String, &'static str, String) {
    let auth = if headers.iter().any(|(k, v)| {
        let lower = k.to_ascii_lowercase();
        (lower == "authorization" || lower == "private-token") && !v.trim().is_empty()
    }) {
        "yes"
    } else {
        "no"
    };
    let log_line = format!("{method} {auth} {path}");
    let page = extract_page_param(path).unwrap_or(1);

    if provider == "github" {
        if let Some((repo, kind)) = parse_github_repo_path(path) {
            match repo {
                "acme/forbidden" => {
                    return (
                        log_line,
                        "403 Forbidden",
                        "{\"message\":\"Resource not accessible by integration\"}".to_string(),
                    );
                }
                "acme/alpha" | "acme/beta" | "octo-org/gamma" => {
                    let body = build_github_standin_body(repo, kind, page);
                    return (log_line, "200 OK", body);
                }
                _ => {
                    return (
                        log_line,
                        "404 Not Found",
                        "{\"message\":\"Not Found\",\"documentation_url\":\"https://docs.github.com/rest\"}"
                            .to_string(),
                    );
                }
            }
        }
        return (
            log_line,
            "404 Not Found",
            "{\"message\":\"Not Found\"}".to_string(),
        );
    }

    if provider == "gitlab" {
        let p9901 = "{\"id\":9901,\"path_with_namespace\":\"gitlab-local/zeta\",\"default_branch\":\"main\",\"web_url\":\"http://127.0.0.1:4128/gitlab-local/zeta\"}";
        let p9902 = "{\"id\":9902,\"path_with_namespace\":\"gitlab-local/empty\",\"default_branch\":null,\"web_url\":\"http://127.0.0.1:4128/gitlab-local/empty\"}";
        let projects = format!("[{p9901},{p9902}]");
        let issues = "[{\"id\":11,\"iid\":7,\"title\":\"Zeta broken\",\"state\":\"opened\",\"labels\":[\"bug\",{\"name\":\"urgent\",\"color\":\"#c11\"}],\"assignee\":{\"name\":\"  Git Lab  \",\"username\":\"gitlab\",\"id\":1},\"web_url\":\"http://127.0.0.1:4128/gitlab-local/zeta/-/issues/7\",\"created_at\":\"2026-03-01T00:00:00.000Z\",\"updated_at\":\"2026-03-02T00:00:00.000Z\"},{\"id\":12,\"iid\":8,\"title\":\"Zeta blank name\",\"state\":\"opened\",\"labels\":[],\"assignee\":{\"name\":\"   \",\"username\":\"nameless\",\"id\":2},\"web_url\":\"http://127.0.0.1:4128/gitlab-local/zeta/-/issues/8\",\"created_at\":\"2026-03-03T00:00:00.000Z\",\"updated_at\":\"2026-03-04T00:00:00.000Z\"}]";
        if path.starts_with("/api/v4/projects?") {
            return (log_line, "200 OK", projects);
        }
        if path == "/api/v4/projects/9901" {
            return (log_line, "200 OK", p9901.to_string());
        }
        if path == "/api/v4/projects/9902" {
            return (log_line, "200 OK", p9902.to_string());
        }
        if path.starts_with("/api/v4/projects/") && path.contains("/issues?") {
            let body = if path.starts_with("/api/v4/projects/9901/") && page == 1 {
                issues.to_string()
            } else {
                "[]".to_string()
            };
            return (log_line, "200 OK", body);
        }
        return (
            log_line,
            "404 Not Found",
            "{\"message\":\"404 Project Not Found\"}".to_string(),
        );
    }

    (
        log_line,
        "404 Not Found",
        "{\"message\":\"Not Found\"}".to_string(),
    )
}

fn extract_page_param(path: &str) -> Option<usize> {
    let (_, query) = path.split_once('?')?;
    for pair in query.split('&') {
        if let Some(val) = pair.strip_prefix("page=")
            && let Ok(n) = val.parse::<usize>()
        {
            return Some(n);
        }
    }
    None
}

fn parse_github_repo_path(path: &str) -> Option<(&str, &str)> {
    let (route, _) = path.split_once('?')?;
    let rest = route.strip_prefix("/repos/")?;
    let (owner_repo, kind) = rest.rsplit_once('/')?;
    if !matches!(kind, "issues" | "pulls") {
        return None;
    }
    let (owner, repo) = owner_repo.split_once('/')?;
    if owner.is_empty() || repo.is_empty() || repo.contains('/') {
        return None;
    }
    Some((owner_repo, kind))
}

fn build_github_standin_body(repo: &str, kind: &str, page: usize) -> String {
    if repo == "acme/beta" {
        return "[]".to_string();
    }
    let items: Vec<JsonValue> = if kind == "issues" {
        let range = if repo == "acme/alpha" {
            101..104
        } else {
            1..33
        };
        range
            .map(|n| {
                if n == 101 || n == 102 {
                    JsonValue::object(vec![
                        ("number", JsonValue::Number(n.to_string())),
                        ("title", JsonValue::String(format!("{repo} PR-ish {n}"))),
                        (
                            "html_url",
                            JsonValue::String(format!("https://github.com/{repo}/pull/{n}")),
                        ),
                        (
                            "pull_request",
                            JsonValue::object(vec![(
                                "url",
                                JsonValue::String(format!(
                                    "https://api.github.com/repos/{repo}/pulls/{n}"
                                )),
                            )]),
                        ),
                    ])
                } else {
                    JsonValue::object(vec![
                        ("number", JsonValue::Number(n.to_string())),
                        ("title", JsonValue::String(format!("{repo} #{n}"))),
                        (
                            "html_url",
                            JsonValue::String(format!("https://github.com/{repo}/issues/{n}")),
                        ),
                        (
                            "user",
                            JsonValue::object(vec![(
                                "login",
                                JsonValue::String("octocat".to_string()),
                            )]),
                        ),
                        (
                            "assignees",
                            JsonValue::Array(vec![JsonValue::object(vec![(
                                "login",
                                JsonValue::String("alice".to_string()),
                            )])]),
                        ),
                        (
                            "labels",
                            JsonValue::Array(vec![
                                JsonValue::String("bug".to_string()),
                                JsonValue::object(vec![(
                                    "name",
                                    JsonValue::String("needs-triage".to_string()),
                                )]),
                            ]),
                        ),
                        ("comments", JsonValue::Number("2".to_string())),
                        (
                            "created_at",
                            JsonValue::String("2026-02-01T03:04:05Z".to_string()),
                        ),
                        (
                            "updated_at",
                            JsonValue::String("2026-02-02T03:04:05Z".to_string()),
                        ),
                        ("pull_request", JsonValue::Null),
                    ])
                }
            })
            .collect()
    } else {
        [900usize, 901, 904]
            .into_iter()
            .map(|n| {
                let title = if n == 904 {
                    "draft pull".to_string()
                } else {
                    format!("{repo} pull {}", n - 900)
                };
                JsonValue::object(vec![
                    ("number", JsonValue::Number(n.to_string())),
                    ("title", JsonValue::String(title)),
                    (
                        "html_url",
                        JsonValue::String(format!("https://github.com/{repo}/pull/{n}")),
                    ),
                    (
                        "user",
                        JsonValue::object(vec![(
                            "login",
                            JsonValue::String("octocat".to_string()),
                        )]),
                    ),
                    (
                        "assignees",
                        JsonValue::Array(vec![
                            JsonValue::object(vec![(
                                "login",
                                JsonValue::String("alice".to_string()),
                            )]),
                            JsonValue::object(vec![("login", JsonValue::Null)]),
                        ]),
                    ),
                    (
                        "requested_reviewers",
                        JsonValue::Array(vec![
                            JsonValue::object(vec![(
                                "login",
                                JsonValue::String("bob".to_string()),
                            )]),
                            JsonValue::Object(Vec::new()),
                        ]),
                    ),
                    (
                        "labels",
                        JsonValue::Array(vec![
                            JsonValue::String("bug".to_string()),
                            JsonValue::object(vec![(
                                "name",
                                JsonValue::String("drafts".to_string()),
                            )]),
                            JsonValue::object(vec![("name", JsonValue::Null)]),
                        ]),
                    ),
                    ("body", JsonValue::String("  write tests  ".to_string())),
                    ("state", JsonValue::String("open".to_string())),
                    ("draft", JsonValue::Bool(n == 904)),
                    ("merged", JsonValue::Null),
                    ("merged_at", JsonValue::Null),
                    ("mergeable", JsonValue::Bool(true)),
                    (
                        "base",
                        JsonValue::object(vec![("ref", JsonValue::String("main".to_string()))]),
                    ),
                    (
                        "head",
                        JsonValue::object(vec![("ref", JsonValue::String("feature".to_string()))]),
                    ),
                    (
                        "created_at",
                        JsonValue::String("2026-02-03T03:04:05Z".to_string()),
                    ),
                    (
                        "updated_at",
                        JsonValue::String("2026-02-04T03:04:05Z".to_string()),
                    ),
                ])
            })
            .collect()
    };
    let start = page.saturating_sub(1).saturating_mul(30);
    let end = page.saturating_mul(30).min(items.len());
    let slice = if start < items.len() {
        items[start..end].to_vec()
    } else {
        Vec::new()
    };
    JsonValue::Array(slice).to_compact_string()
}

pub fn cmd_intake_read_provider_standin(args: &[String]) -> Result<(), String> {
    let provider = args
        .first()
        .ok_or_else(|| "usage: parity-ops intake-read-provider-standin PROVIDER LOG".to_string())?;
    let log_path = args
        .get(1)
        .ok_or_else(|| "usage: parity-ops intake-read-provider-standin PROVIDER LOG".to_string())?;
    let stdin = std::io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    let mut first_line = String::new();
    reader
        .read_line(&mut first_line)
        .map_err(|e| format!("read request line: {e}"))?;
    let mut parts = first_line.trim_end_matches(['\r', '\n']).split(' ');
    let method = parts.next().unwrap_or("GET");
    let path = parts.next().unwrap_or("/");
    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        let n = reader
            .read_line(&mut line)
            .map_err(|e| format!("read header: {e}"))?;
        if n == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            headers.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    let (log_line, status, body) = standin_handle_request(provider, method, path, &headers);
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(log_path) {
        let _ = writeln!(file, "{log_line}");
    }
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let mut stdout = std::io::stdout().lock();
    stdout
        .write_all(resp.as_bytes())
        .map_err(|e| format!("write response: {e}"))?;
    stdout.flush().map_err(|e| format!("flush response: {e}"))?;
    Ok(())
}

pub fn cmd_capture_web_intake_read(args: &[String]) -> Result<(), String> {
    if args.first().map(String::as_str) == Some("--inner") {
        let lab = PathBuf::from(env::var("LAB").map_err(|_| "LAB required".to_string())?);
        let app = PathBuf::from(env::var("APP").map_err(|_| "APP required".to_string())?);
        let binary = env::var("BINARY").unwrap_or_default();
        let root = parity_root()?;
        let db = format!(
            "postgres://factory@localhost/scarlett_rust_parity?host={}",
            lab.join("pgsock").display()
        );
        let status = Command::new("createdb")
            .args([
                "-h",
                &lab.join("pgsock").to_string_lossy(),
                "-U",
                "factory",
                "scarlett_rust_parity",
            ])
            .status()
            .map_err(|e| format!("createdb: {e}"))?;
        if !status.success() {
            return Err("createdb failed for web-intake-read".to_string());
        }
        let exe = env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
        let log_file = lab.join("standin.log");
        let path_env = env::var("PATH").unwrap_or_default();
        let exec_gitlab = format!(
            "EXEC:{} intake-read-provider-standin gitlab {}",
            exe.display(),
            log_file.display()
        );
        let exec_github = format!(
            "EXEC:{} intake-read-provider-standin github {}",
            exe.display(),
            log_file.display()
        );
        let openssl_listen = format!(
            "OPENSSL-LISTEN:443,bind=127.0.0.1,reuseaddr,fork,cert={},key={},verify=0",
            lab.join("leaf.pem").display(),
            lab.join("leaf-key.pem").display()
        );
        let mut _gitlab = ManagedProcess::spawn_clean(
            "socat",
            &[
                "TCP-LISTEN:4128,bind=127.0.0.1,reuseaddr,fork",
                &exec_gitlab,
            ],
            &[("PATH", &path_env)],
            None,
            &lab.join("standin-gitlab.err"),
        )?;
        let mut _github = ManagedProcess::spawn_clean(
            "socat",
            &[&openssl_listen, &exec_github],
            &[("PATH", &path_env)],
            None,
            &lab.join("standin-github.err"),
        )?;

        let fixture = root.join("sql/factory-web-intake-read-fixtures.sql");
        if fixture.is_file() {
            run_psql_file(&db, &fixture)?;
        }
        let cases_tsv = fs::read_to_string(root.join("web-intake-read-cases.tsv"))
            .map_err(|e| format!("read web-intake-read-cases.tsv: {e}"))?;
        let stages = [
            (
                "github",
                "{\"github\":{\"enabled\":true,\"sourceIds\":[\"f3000000-0000-4000-8000-000000000001\",\"f3000000-0000-4000-8000-000000000002\",\"f3000000-0000-4000-8000-000000000003\",\"f3000000-0000-4000-8000-000000000005\",\"f3000000-0000-4000-8000-000000000009\"]}}",
            ),
            (
                "both",
                "{\"github\":{\"enabled\":true,\"sourceIds\":[\"f3000000-0000-4000-8000-000000000001\",\"f3000000-0000-4000-8000-000000000002\",\"f3000000-0000-4000-8000-000000000004\"]},\"gitlab\":{\"enabled\":true,\"sourceIds\":[\"gitlab-project:eyJ2ZXJzaW9uIjoyLCJob3N0IjoiMTI3LjAuMC4xOjQxMjgiLCJwcm9qZWN0SWQiOiI5OTAyIn0\",\"gitlab-project:eyJ2ZXJzaW9uIjoyLCJob3N0IjoiMTI3LjAuMC4xOjQxMjgiLCJwcm9qZWN0SWQiOiI5OTAxIn0\",\"gitlab-project:eyJ2ZXJzaW9uIjoyLCJob3N0IjoiMTI3LjAuMC4xOjQxMjgiLCJwcm9qZWN0SWQiOiI5OTk5In0\",\"not-a-gitlab-source\"]}}",
            ),
            (
                "off",
                "{\"github\":{\"enabled\":false,\"sourceIds\":[\"f3000000-0000-4000-8000-000000000001\"]},\"gitlab\":{\"enabled\":true,\"sourceIds\":null}}",
            ),
            (
                "failing",
                "{\"github\":{\"enabled\":true,\"sourceIds\":[\"f3000000-0000-4000-8000-000000000007\",\"f3000000-0000-4000-8000-000000000001\"]}}",
            ),
            (
                "failing2",
                "{\"github\":{\"enabled\":true,\"sourceIds\":[\"f3000000-0000-4000-8000-000000000008\",\"f3000000-0000-4000-8000-000000000002\"]}}",
            ),
        ];

        let run_kind = |kind: &str| -> Result<JsonValue, String> {
            let mut stage_results = Vec::new();
            for (stage, cfg) in stages {
                run_psql_sql(
                    &db,
                    &format!(
                        "UPDATE intake_org_settings SET config = '{cfg}'::jsonb WHERE org_id = 'local';"
                    ),
                )?;
                let mut srv = spawn_intake_server(kind, &lab, &app, &binary, &db)?;
                let _ = fs::write(&log_file, "");
                let mut reqs = Vec::new();
                for line in cases_tsv.lines() {
                    let cols: Vec<&str> = line.split('\t').collect();
                    if cols.len() < 3 || cols[0] != stage {
                        continue;
                    }
                    let origin = cols
                        .get(3)
                        .copied()
                        .filter(|s| !s.is_empty())
                        .unwrap_or("http://127.0.0.1:4127");
                    let resp = http_request(
                        "127.0.0.1",
                        DEFAULT_HTTP_PORT,
                        "GET",
                        cols[2],
                        &[("Origin".to_string(), origin.to_string())],
                        None,
                        Duration::from_secs(25),
                    )?;
                    let ct = resp.header("content-type").unwrap_or("");
                    let body = if ct.starts_with("application/json") {
                        parse_json(&resp.body_text())?
                    } else {
                        JsonValue::String(resp.body_text())
                    };
                    reqs.push(JsonValue::object(vec![
                        ("name", JsonValue::String(cols[1].to_string())),
                        ("status", JsonValue::Number(resp.status.to_string())),
                        (
                            "headers",
                            JsonValue::object(vec![
                                (
                                    "content-type",
                                    resp.header("content-type")
                                        .map(|s| JsonValue::String(s.to_string()))
                                        .unwrap_or(JsonValue::Null),
                                ),
                                (
                                    "vary",
                                    resp.header("vary")
                                        .map(|s| JsonValue::String(s.to_string()))
                                        .unwrap_or(JsonValue::Null),
                                ),
                                (
                                    "access-control-allow-origin",
                                    resp.header("access-control-allow-origin")
                                        .map(|s| JsonValue::String(s.to_string()))
                                        .unwrap_or(JsonValue::Null),
                                ),
                            ]),
                        ),
                        ("body", body),
                    ]));
                }
                srv.stop();
                let mut reads: Vec<String> = fs::read_to_string(&log_file)
                    .unwrap_or_default()
                    .lines()
                    .filter(|l| !l.is_empty())
                    .map(String::from)
                    .collect();
                reads.sort();
                let pin = JsonValue::object(vec![
                    ("requests", JsonValue::Array(reqs)),
                    (
                        "upstreamReads",
                        JsonValue::Array(reads.into_iter().map(JsonValue::String).collect()),
                    ),
                ]);
                stage_results.push((stage.to_string(), pin));
            }
            Ok(JsonValue::Object(stage_results))
        };

        let orig = run_kind("original")?;
        fs::write(
            lab.join("original.json"),
            format!("{}\n", orig.to_compact_string()),
        )
        .map_err(|e| format!("write original.json: {e}"))?;
        if !binary.is_empty() {
            let nat = run_kind("native")?;
            assert_equal_text(
                "web-intake-read",
                &orig.to_canonical_string(),
                &nat.to_canonical_string(),
            )?;
        }
        return Ok(());
    }

    let app_arg = args
        .first()
        .ok_or_else(|| "usage: parity-ops capture-web-intake-read APP [BINARY]".to_string())?;
    let app = fs::canonicalize(app_arg).map_err(|e| format!("resolve {app_arg}: {e}"))?;
    let binary = match args.get(1) {
        Some(b) if !b.is_empty() => {
            Some(fs::canonicalize(b).map_err(|e| format!("resolve {b}: {e}"))?)
        }
        _ => None,
    };
    let root = parity_root()?;
    let lab = TempDir::new("pg")?;
    let lab_path = lab.path();
    fs::create_dir_all(lab_path.join("home")).map_err(|e| format!("mkdir home: {e}"))?;
    fs::create_dir_all(lab_path.join("scarlett")).map_err(|e| format!("mkdir scarlett: {e}"))?;
    copy_app_tree(&app, &lab_path.join("app"))?;
    let mut pg = PgCluster::init(lab_path, DEFAULT_PG_PORT)?;
    pg.start(10)?;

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
        &["capture-web-intake-read", "--inner"],
    )?;
    fs::copy(
        lab_path.join("original.json"),
        root.join("web-intake-read-original.json"),
    )
    .map_err(|e| format!("copy web-intake-read-original.json: {e}"))?;
    Ok(())
}

fn spawn_intake_server(
    kind: &str,
    lab: &Path,
    app: &Path,
    binary: &str,
    db: &str,
) -> Result<ManagedProcess, String> {
    let log = lab.join(format!("{kind}.log"));
    let home = lab.join("home").to_string_lossy().into_owned();
    let ca_pem = lab.join("ca.pem").to_string_lossy().into_owned();
    let mut proc_handle = if kind == "original" {
        let path_env = env::var("PATH").unwrap_or_default();
        let app_str = app.to_string_lossy().into_owned();
        ManagedProcess::spawn_clean(
            "npm",
            &["--prefix", &app_str, "run", "dev"],
            &[
                ("PATH", &path_env),
                ("HOME", &home),
                ("DATABASE_URL", db),
                ("SCARLETT_PARITY_DISPOSABLE_DB", "yes"),
                ("GITHUB_ACCESS_TOKEN", "offline-oracle-token"),
                ("GITLAB_ACCESS_TOKEN", "offline-gitlab-token"),
                ("GITLAB_BASE_URL", "http://127.0.0.1:4128"),
                ("NODE_EXTRA_CA_CERTS", &ca_pem),
                ("SCARLETT_TELEMETRY_DISABLED", "1"),
                ("FACTORY_CREDENTIAL_ENCRYPTION_KEY", DEFAULT_ENCRYPTION_KEY),
                ("SCARLETTCODE_GITHUB_RECONCILE_ENABLED", "false"),
                ("FACTORY_STATE_SECRET", DEFAULT_STATE_SECRET),
                ("PORT", "4127"),
                ("HOST", "127.0.0.1"),
                ("SCARLETT_AUTO_REFRESH_PROVIDERS", "false"),
            ],
            None,
            &log,
        )?
    } else {
        ManagedProcess::spawn_clean(
            binary,
            &[],
            &[
                ("PATH", "/nonexistent"),
                ("HOME", &home),
                ("DATABASE_URL", db),
                ("SCARLETT_PARITY_DISPOSABLE_DB", "yes"),
                ("SCARLETT_PARITY_NATIVE_ONLY", "yes"),
                ("SCARLETT_PARITY_GITHUB_CA_FILE", &ca_pem),
                ("GITHUB_ACCESS_TOKEN", "offline-oracle-token"),
                ("GITLAB_ACCESS_TOKEN", "offline-gitlab-token"),
                ("GITLAB_BASE_URL", "http://127.0.0.1:4128"),
                ("SCARLETT_PARITY_SOURCE_CONTROL", "github,gitlab"),
                ("FACTORY_CREDENTIAL_ENCRYPTION_KEY", DEFAULT_ENCRYPTION_KEY),
                ("PORT", "4127"),
            ],
            None,
            &log,
        )?
    };
    wait_health_ready(DEFAULT_HTTP_PORT, &mut proc_handle, 55)?;
    Ok(proc_handle)
}

pub fn normalize_source_control_value(
    val: &JsonValue,
    id_map: &mut HashMap<String, String>,
) -> JsonValue {
    match val {
        JsonValue::String(s) => JsonValue::String(normalize_uuids_and_timestamps(
            s,
            Some("5c000000-0000-4000-8000-"),
            id_map,
        )),
        JsonValue::Array(items) => JsonValue::Array(
            items
                .iter()
                .map(|i| normalize_source_control_value(i, id_map))
                .collect(),
        ),
        JsonValue::Object(entries) => JsonValue::Object(
            entries
                .iter()
                .map(|(k, v)| (k.clone(), normalize_source_control_value(v, id_map)))
                .collect(),
        ),
        other => other.clone(),
    }
}

pub fn cmd_capture_web_project_source_control(args: &[String]) -> Result<(), String> {
    if args.first().map(String::as_str) == Some("--inner") {
        let lab = PathBuf::from(env::var("LAB").map_err(|_| "LAB required".to_string())?);
        let app = PathBuf::from(env::var("APP").map_err(|_| "APP required".to_string())?);
        let binary = env::var("BINARY").unwrap_or_default();
        let root = parity_root()?;
        let mut pg = PgCluster::from_existing(&lab, DEFAULT_PG_PORT);
        pg.start(10)?;
        pg.createdb("scarlett_rust_parity")?;
        let db = pg.database_url("scarlett_rust_parity");
        let fixture = root.join("sql/web-project-source-control-fixtures.sql");
        let reqs = fs::read_to_string(root.join("capture-web-project-source-control.jsonl"))
            .map_err(|e| format!("read capture-web-project-source-control.jsonl: {e}"))?;

        let run_one = |kind: &str| -> Result<JsonValue, String> {
            let mut srv = spawn_source_control_server(kind, &lab, &app, &binary, &db)?;
            srv.stop();
            if fixture.is_file() {
                run_psql_file(&db, &fixture)?;
            }
            let mut srv = spawn_source_control_server(kind, &lab, &app, &binary, &db)?;
            let http = run_capture_controller_http_jsonl(
                &reqs,
                "127.0.0.1",
                DEFAULT_HTTP_PORT,
                Duration::from_secs(20),
            )?;
            srv.stop();
            let rows = dump_source_control_rows(&db)?;
            let mut id_map = HashMap::new();
            Ok(normalize_source_control_value(
                &JsonValue::object(vec![("requests", http), ("after", rows)]),
                &mut id_map,
            ))
        };

        let orig = run_one("original")?;
        fs::write(
            lab.join("original.json"),
            format!("{}\n", orig.to_compact_string()),
        )
        .map_err(|e| format!("write original.json: {e}"))?;
        if !binary.is_empty() {
            pg.dropdb("scarlett_rust_parity", false)?;
            pg.createdb("scarlett_rust_parity")?;
            for schema in ["scarlett", "intake-integrations", "projects-runs"] {
                let path = repo_root()?.join("migrations").join(format!("whole-schema-{schema}.sql"));
                if path.is_file() {
                    run_psql_file(&db, &path)?;
                }
            }
            let nat = run_one("native")?;
            assert_equal_text(
                "project source-control",
                &orig.to_canonical_string(),
                &nat.to_canonical_string(),
            )?;
        }
        return Ok(());
    }

    let app_arg = args.first().ok_or_else(|| {
        "usage: parity-ops capture-web-project-source-control APP [BINARY]".to_string()
    })?;
    let app = fs::canonicalize(app_arg).map_err(|e| format!("resolve {app_arg}: {e}"))?;
    let binary = match args.get(1) {
        Some(b) if !b.is_empty() => {
            Some(fs::canonicalize(b).map_err(|e| format!("resolve {b}: {e}"))?)
        }
        _ => None,
    };
    let root = parity_root()?;
    let lab = TempDir::new("pg")?;
    let lab_path = lab.path();
    fs::create_dir_all(lab_path.join("home")).map_err(|e| format!("mkdir home: {e}"))?;
    copy_app_tree(&app, &lab_path.join("app"))?;
    let _pg = PgCluster::init(lab_path, DEFAULT_PG_PORT)?;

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
        &["capture-web-project-source-control", "--inner"],
    )?;
    fs::copy(
        lab_path.join("original.json"),
        root.join("web-project-source-control-original.json"),
    )
    .map_err(|e| format!("copy web-project-source-control-original.json: {e}"))?;
    Ok(())
}

fn spawn_source_control_server(
    kind: &str,
    lab: &Path,
    app: &Path,
    binary: &str,
    db: &str,
) -> Result<ManagedProcess, String> {
    let log = lab.join(format!("{kind}.log"));
    let home = lab.join("home").to_string_lossy().into_owned();
    let mut proc_handle = if kind == "original" {
        let path_env = env::var("PATH").unwrap_or_default();
        let app_str = app.to_string_lossy().into_owned();
        ManagedProcess::spawn_clean(
            "npm",
            &["--prefix", &app_str, "run", "dev"],
            &[
                ("PATH", &path_env),
                ("HOME", &home),
                ("DATABASE_URL", db),
                ("SCARLETT_PARITY_DISPOSABLE_DB", "yes"),
                ("SCARLETT_TELEMETRY_DISABLED", "1"),
                ("FACTORY_CREDENTIAL_ENCRYPTION_KEY", DEFAULT_ENCRYPTION_KEY),
                ("FACTORY_STATE_SECRET", DEFAULT_STATE_SECRET),
                ("PORT", "4127"),
                ("HOST", "127.0.0.1"),
                ("SCARLETT_AUTO_REFRESH_PROVIDERS", "false"),
                ("GITHUB_ACCESS_TOKEN", "synthetic-github-token"),
                ("GITLAB_ACCESS_TOKEN", "synthetic-gitlab-token"),
                ("GITLAB_BASE_URL", "http://127.0.0.1:43999"),
            ],
            None,
            &log,
        )?
    } else {
        ManagedProcess::spawn_clean(
            binary,
            &[],
            &[
                ("PATH", "/nonexistent"),
                ("HOME", &home),
                (
                    "DATABASE_URL",
                    "postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity",
                ),
                ("SCARLETT_PARITY_DISPOSABLE_DB", "yes"),
                ("SCARLETT_PARITY_NATIVE_ONLY", "yes"),
                ("SCARLETT_PARITY_SOURCE_CONTROL", "github,gitlab"),
                ("FACTORY_CREDENTIAL_ENCRYPTION_KEY", DEFAULT_ENCRYPTION_KEY),
                ("PORT", "4127"),
            ],
            None,
            &log,
        )?
    };
    wait_health_ready(DEFAULT_HTTP_PORT, &mut proc_handle, 90)?;
    Ok(proc_handle)
}

fn dump_source_control_rows(db: &str) -> Result<JsonValue, String> {
    let connections = parse_json(&run_psql_sql(
        db,
        "SELECT COALESCE(json_agg(json_build_object('id',id,'factoryProjectId',factory_project_id,'integrationId',integration_id,'installationId',installation_id,'createdByUserId',created_by_user_id) ORDER BY factory_project_id, integration_id, installation_id),'[]'::json) FROM factory_project_source_control_connections;",
    )?)?;
    let links = parse_json(&run_psql_sql(
        db,
        "SELECT COALESCE(json_agg(json_build_object('id',id,'connectionId',connection_id,'repositoryId',repository_id,'branch',branch,'setupCommand',setup_command,'teardownCommand',teardown_command,'position',position,'inEnvironment',in_environment,'lastBuildStatus',last_build_status,'lastBuildError',last_build_error) ORDER BY connection_id, repository_id),'[]'::json) FROM factory_project_repositories;",
    )?)?;
    let repositories = parse_json(&run_psql_sql(
        db,
        "SELECT COALESCE(json_agg(json_build_object('id',id,'installationId',installation_id,'externalId',external_id,'slug',slug,'defaultBranch',default_branch,'providerMetadata',provider_metadata) ORDER BY id),'[]'::json) FROM source_control_repositories;",
    )?)?;
    let sessions = parse_json(&run_psql_sql(
        db,
        "SELECT COALESCE(json_agg(json_build_object('id',id,'sessionId',session_id) ORDER BY session_id),'[]'::json) FROM source_control_sessions;",
    )?)?;
    let session_repositories = parse_json(&run_psql_sql(
        db,
        "SELECT COALESCE(json_agg(json_build_object('id',id,'sessionId',session_id) ORDER BY session_id),'[]'::json) FROM source_control_session_repositories;",
    )?)?;
    let intake = parse_json(&run_psql_sql(
        db,
        "SELECT COALESCE(json_agg(json_build_object('orgId',org_id,'config',config) ORDER BY org_id),'[]'::json) FROM intake_org_settings;",
    )?)?;
    Ok(JsonValue::object(vec![
        ("connections", connections),
        ("links", links),
        ("repositories", repositories),
        ("sessions", sessions),
        ("sessionRepositories", session_repositories),
        ("intake", intake),
    ]))
}

pub fn cmd_capture_web_voice(args: &[String]) -> Result<(), String> {
    if args.first().map(String::as_str) == Some("--inner") {
        let lab = PathBuf::from(env::var("LAB").map_err(|_| "LAB required".to_string())?);
        let app = PathBuf::from(env::var("APP").unwrap_or_default());
        let binary = env::var("BINARY").unwrap_or_default();
        let fake_bin =
            env::var("FAKE_PROVIDER").map_err(|_| "FAKE_PROVIDER required".to_string())?;
        let native_only = env::var("NATIVE_ONLY").unwrap_or_default() == "yes";
        let root = parity_root()?;

        let mut pg = PgCluster::from_existing(&lab, DEFAULT_PG_PORT);
        pg.start(10)?;
        pg.createdb("scarlett_rust_parity")?;
        let db = pg.database_url("scarlett_rust_parity");
        let rows_sql = "SELECT json_build_object('voice_settings', (SELECT COALESCE(json_agg(json_build_object('orgId',org_id,'userId',user_id,'provider',provider,'model',model) ORDER BY org_id, user_id), '[]'::json) FROM voice_settings), 'credentials', (SELECT COALESCE(json_agg(json_build_object('orgId',org_id,'userId',user_id,'provider',provider,'type',type) ORDER BY id), '[]'::json) FROM model_provider_credentials));";
        let reqs = fs::read_to_string(root.join("web-voice-requests.jsonl"))
            .map_err(|e| format!("read web-voice-requests.jsonl: {e}"))?;

        let run_one = |kind: &str| -> Result<JsonValue, String> {
            let mut srv = spawn_voice_server(kind, &lab, &app, &binary, &db)?;
            srv.stop();
            let fixture = root.join("sql/web-voice-fixtures.sql");
            if fixture.is_file() {
                run_psql_file(&db, &fixture)?;
            }
            let before = parse_json(&run_psql_sql(&db, rows_sql)?)?;
            let provider_log = lab.join(format!("{kind}.provider.jsonl"));
            let _ = fs::write(&provider_log, "");
            let path_env = env::var("PATH").unwrap_or_default();
            let home = lab.join("home").to_string_lossy().into_owned();
            let mut fake = ManagedProcess::spawn_clean(
                &fake_bin,
                &["speech"],
                &[
                    ("PATH", &path_env),
                    ("HOME", &home),
                    ("FAKE_SPEECH_PORT", "4133"),
                    ("FAKE_SPEECH_LOG", &provider_log.to_string_lossy()),
                ],
                None,
                &lab.join(format!("{kind}.provider.log")),
            )?;
            wait_health_ready(4133, &mut fake, 55)?;
            let mut srv = spawn_voice_server(kind, &lab, &app, &binary, &db)?;
            let http = run_capture_controller_http_jsonl(
                &reqs,
                "127.0.0.1",
                DEFAULT_HTTP_PORT,
                Duration::from_secs(15),
            )?;
            srv.stop();
            fake.stop();
            let after = parse_json(&run_psql_sql(&db, rows_sql)?)?;
            let provider = parse_jsonl(&fs::read_to_string(&provider_log).unwrap_or_default())?;
            Ok(JsonValue::object(vec![
                ("requests", http),
                ("provider", JsonValue::Array(provider)),
                ("before", before),
                ("after", after),
            ]))
        };

        if native_only {
            let nat = run_one("native")?;
            let orig = parse_json(
                &fs::read_to_string(root.join("web-voice-original.json"))
                    .map_err(|e| format!("read web-voice-original.json: {e}"))?,
            )?;
            assert_equal_text(
                "web-voice native-only",
                &orig.to_canonical_string(),
                &nat.to_canonical_string(),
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
                "web-voice",
                &orig.to_canonical_string(),
                &nat.to_canonical_string(),
            )?;
        }
        return Ok(());
    }

    let app_arg = args.first().ok_or_else(|| {
        "usage: parity-ops capture-web-voice APP [BINARY] [--native-only]".to_string()
    })?;
    let app = fs::canonicalize(app_arg).map_err(|e| format!("resolve {app_arg}: {e}"))?;
    ensure_no_runtime_env_files(&app)?;
    let binary = match args.get(1) {
        Some(b) if !b.is_empty() && b != "--native-only" => {
            Some(fs::canonicalize(b).map_err(|e| format!("resolve {b}: {e}"))?)
        }
        _ => None,
    };
    let native_only = args.iter().any(|a| a == "--native-only");
    let fake_provider = env::var("SCARLETT_FAKE_PROVIDER_SERVER")
        .map_err(|_| "SCARLETT_FAKE_PROVIDER_SERVER env var required".to_string())?;
    let root = parity_root()?;
    let lab = TempDir::new("pg")?;
    let lab_path = lab.path();
    fs::create_dir_all(lab_path.join("home")).map_err(|e| format!("mkdir home: {e}"))?;
    if !native_only {
        copy_app_tree(&app, &lab_path.join("app"))?;
    }
    let _pg = PgCluster::init(lab_path, DEFAULT_PG_PORT)?;

    let path_env = env::var("PATH").unwrap_or_default();
    let home_str = lab_path.join("home").to_string_lossy().into_owned();
    let app_str = lab_path.join("app").to_string_lossy().into_owned();
    let lab_str = lab_path.to_string_lossy().into_owned();
    let bin_str = binary
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let root_str = root.to_string_lossy().into_owned();
    let native_only_str = if native_only { "yes" } else { "no" };

    run_self_in_bwrap(
        lab_path,
        &[],
        &[
            ("PATH", &path_env),
            ("HOME", &home_str),
            ("APP", &app_str),
            ("LAB", &lab_str),
            ("BINARY", &bin_str),
            ("FAKE_PROVIDER", &fake_provider),
            ("NATIVE_ONLY", native_only_str),
            ("PARITY_ROOT", &root_str),
        ],
        &["capture-web-voice", "--inner"],
    )?;
    if !native_only {
        let orig = lab_path.join("original.json");
        if orig.is_file() {
            fs::copy(&orig, root.join("web-voice-original.json"))
                .map_err(|e| format!("copy web-voice-original.json: {e}"))?;
        }
    }
    Ok(())
}

fn spawn_voice_server(
    kind: &str,
    lab: &Path,
    app: &Path,
    binary: &str,
    db: &str,
) -> Result<ManagedProcess, String> {
    let log = lab.join(format!("{kind}.log"));
    let home = lab.join("home").to_string_lossy().into_owned();
    let mut proc_handle = if kind == "original" {
        let path_env = env::var("PATH").unwrap_or_default();
        let app_str = app.to_string_lossy().into_owned();
        ManagedProcess::spawn_clean(
            "npm",
            &["--prefix", &app_str, "run", "dev"],
            &[
                ("PATH", &path_env),
                ("HOME", &home),
                ("DATABASE_URL", db),
                ("SCARLETT_PARITY_DISPOSABLE_DB", "yes"),
                ("SCARLETT_TELEMETRY_DISABLED", "1"),
                ("FACTORY_CREDENTIAL_ENCRYPTION_KEY", DEFAULT_ENCRYPTION_KEY),
                ("FACTORY_STATE_SECRET", DEFAULT_STATE_SECRET),
                ("PORT", "4127"),
                ("HOST", "127.0.0.1"),
                ("SCARLETT_AUTO_REFRESH_PROVIDERS", "false"),
                ("OPENAI_BASE_URL", "http://127.0.0.1:4133/v1"),
            ],
            None,
            &log,
        )?
    } else {
        ManagedProcess::spawn_clean(
            binary,
            &[],
            &[
                ("PATH", "/nonexistent"),
                ("HOME", &home),
                (
                    "DATABASE_URL",
                    "postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity",
                ),
                ("SCARLETT_PARITY_DISPOSABLE_DB", "yes"),
                ("SCARLETT_PARITY_NATIVE_ONLY", "yes"),
                ("FACTORY_CREDENTIAL_ENCRYPTION_KEY", DEFAULT_ENCRYPTION_KEY),
                ("PORT", "4127"),
                ("OPENAI_BASE_URL", "http://127.0.0.1:4133/v1"),
            ],
            None,
            &log,
        )?
    };
    wait_health_ready(DEFAULT_HTTP_PORT, &mut proc_handle, 90)?;
    Ok(proc_handle)
}
