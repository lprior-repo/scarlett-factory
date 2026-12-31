//! Seeds namespaced observability
//! rows into the disposable factory database, exercises the PG-backed
//! observability read routes (traces, spans, collections, discovery, range
//! filters, non-local isolation), and deletes exactly the seeded IDs.
//!
//! Env contract mirrors the Python smoke: `SCARLETT_BASE_URL` (loopback HTTP,
//! default `http://127.0.0.1:4112`), the `SCARLETT_DISPOSABLE_DB=1` gate, and
//! `SCARLETT_PG_CONTAINER`/`SCARLETT_PG_USER`/`SCARLETT_PG_DATABASE` for the
//! `docker exec ... psql` channel.

use std::fmt::Write as _;
use std::io::{Read as _, Write as _};
use std::process::{Command, Stdio};
use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::client::{Client, require_disposable};

const DEFAULT_BASE: &str = "http://127.0.0.1:4112";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const ERROR_BODY_LIMIT: usize = 500;
const EVENT_KINDS: [&str; 4] = ["metric", "log", "score", "feedback"];
const LOOPBACK_HOSTS: [&str; 2] = ["127.0.0.1", "localhost"];
const LOOPBACK_URL_ERROR: &str = "SCARLETT_BASE_URL must be a local loopback HTTP URL";

pub(crate) fn run(args: &[String]) -> Result<(), String> {
    require_disposable()?;
    let base = base_from_args(args)?;
    validate_loopback(&base)?;
    let client = Client::from_base(&base, REQUEST_TIMEOUT)?;
    let smoke = SmokeRun::new()?;
    let verification = seed_and_verify(&client, &smoke);
    match cleanup(&smoke) {
        Err(error) => Err(error),
        Ok(()) => verification,
    }
}

fn base_from_args(args: &[String]) -> Result<String, String> {
    let mut base: Option<String> = None;
    let mut unexpected: Vec<&str> = Vec::new();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--base" {
            match iter.next() {
                Some(value) => base = Some(value.clone()),
                None => return Err("usage: observability --base <loopback-url>".to_string()),
            }
        } else {
            unexpected.push(arg);
        }
    }
    if !unexpected.is_empty() {
        return Err(format!("unexpected arguments: {}", unexpected.join(" ")));
    }
    let raw = match base {
        Some(value) => value,
        None => match std::env::var("SCARLETT_BASE_URL") {
            Ok(value) => value,
            Err(_) => DEFAULT_BASE.to_string(),
        },
    };
    Ok(strip_trailing_slashes(&raw))
}

fn strip_trailing_slashes(text: &str) -> String {
    let mut trimmed = text.to_string();
    while trimmed.ends_with('/') {
        trimmed.pop();
    }
    trimmed
}

fn validate_loopback(base: &str) -> Result<(), String> {
    let (scheme, rest) = base.split_once("://").ok_or(LOOPBACK_URL_ERROR)?;
    if !scheme.eq_ignore_ascii_case("http") {
        return Err(LOOPBACK_URL_ERROR.to_string());
    }
    let (rest, fragment) = split_once_at(rest, '#');
    let (rest, query) = split_once_at(rest, '?');
    let (authority, path) = match rest.find('/') {
        Some(index) => rest.split_at(index),
        None => (rest, ""),
    };
    if !fragment.is_empty() || !query.is_empty() || !path.is_empty() || authority.contains('@') {
        return Err(LOOPBACK_URL_ERROR.to_string());
    }
    let (host, port) = authority.rsplit_once(':').ok_or(LOOPBACK_URL_ERROR)?;
    if port.is_empty() || port.parse::<u16>().is_err() {
        return Err(LOOPBACK_URL_ERROR.to_string());
    }
    if !LOOPBACK_HOSTS.contains(&host.to_ascii_lowercase().as_str()) {
        return Err(LOOPBACK_URL_ERROR.to_string());
    }
    Ok(())
}

fn split_once_at(input: &str, delimiter: char) -> (&str, &str) {
    match input.split_once(delimiter) {
        Some((head, tail)) => (head, tail),
        None => (input, ""),
    }
}

fn env_default(key: &str, fallback: &str) -> String {
    match std::env::var(key) {
        Ok(value) => value,
        Err(_) => fallback.to_string(),
    }
}

struct SmokeRun {
    prefix: String,
    trace: String,
    span: String,
    foreign_id: String,
    events: Vec<EventRow>,
}

struct EventRow {
    kind: String,
    id: String,
    payload: Value,
}

impl SmokeRun {
    fn new() -> Result<Self, String> {
        let prefix = format!("codex-observability-smoke-{}", random_hex(16)?);
        let events = EVENT_KINDS
            .iter()
            .map(|kind| EventRow {
                kind: (*kind).to_string(),
                id: format!("{prefix}-{kind}"),
                payload: event_payload(kind, &prefix),
            })
            .collect();
        Ok(Self {
            trace: format!("{prefix}-trace"),
            span: format!("{prefix}-span"),
            foreign_id: format!("{prefix}-foreign-metric"),
            prefix,
            events,
        })
    }

    fn seed_sql(&self) -> String {
        let foreign = EventRow {
            kind: "metric".to_owned(),
            id: self.foreign_id.clone(),
            payload: json!({
                "id": self.foreign_id,
                "organizationId": "other-org",
                "userId": "other-user",
                "name": format!("{}-foreign", self.prefix),
                "value": 99,
                "metricType": "counter",
                "timestamp": "2026-01-01T00:00:00Z"
            }),
        };
        let event_rows: Vec<String> = self
            .events
            .iter()
            .chain(std::iter::once(&foreign))
            .map(|row| {
                format!(
                    "('{kind}', '{id}', '{payload}'::jsonb, '2026-01-01T00:00:00Z')",
                    kind = row.kind,
                    id = row.id,
                    payload = compact(&row.payload)
                )
            })
            .collect();
        format!(
            concat!(
                "INSERT INTO scarlett_observability_events(kind,id,payload,\"timestamp\") VALUES\n",
                "{events}\n",
                "ON CONFLICT(kind,id) DO UPDATE SET payload=EXCLUDED.payload, \"timestamp\"=EXCLUDED.\"timestamp\";\n",
                "INSERT INTO scarlett_ai_spans(\"traceId\",\"spanId\",name,\"spanType\",\"isEvent\",\"startedAt\",\"organizationId\",\"userId\",\"entityType\",\"entityId\",\"entityName\",\"serviceName\",environment,tags,\"createdAt\",attributes,input,output)\n",
                "VALUES ('{trace}','{span}','{span_name}','agent_run',false,'2026-01-01T00:00:00','local','local','agent','{entity}','{entity_name}','{service}','{environment}','[\"{tag}\"]'::jsonb,'2026-01-01T00:00:00','{{\"smoke\":\"{prefix}\"}}','{{\"input\":\"{prefix}\"}}','{{\"output\":\"{prefix}\"}}'),\n",
                "('{trace}-foreign','{span}-foreign','{foreign_span}','agent_run',false,'2026-01-01T00:00:00','other-org','other-user','agent','{foreign_entity}','{foreign_entity_name}','{foreign_service}','{foreign_environment}','[\"{foreign_tag}\"]'::jsonb,'2026-01-01T00:00:00','{{\"smoke\":\"{prefix}-foreign\"}}','{{}}','{{}}')\n",
                "ON CONFLICT(\"traceId\",\"spanId\") DO UPDATE SET name=EXCLUDED.name;",
            ),
            events = event_rows.join(",\n"),
            trace = self.trace,
            span = self.span,
            span_name = format!("{}-span-name", self.prefix),
            entity = format!("{}-entity", self.prefix),
            entity_name = format!("{}-entity-name", self.prefix),
            service = format!("{}-service", self.prefix),
            environment = format!("{}-environment", self.prefix),
            tag = format!("{}-tag", self.prefix),
            prefix = self.prefix,
            foreign_span = format!("{}-foreign-span", self.prefix),
            foreign_entity = format!("{}-foreign-entity", self.prefix),
            foreign_entity_name = format!("{}-foreign-entity-name", self.prefix),
            foreign_service = format!("{}-foreign-service", self.prefix),
            foreign_environment = format!("{}-foreign-environment", self.prefix),
            foreign_tag = format!("{}-foreign-tag", self.prefix),
        )
    }

    fn cleanup_sql(&self) -> String {
        let ids: Vec<String> = self
            .events
            .iter()
            .map(|row| format!("'{}'", row.id))
            .chain(std::iter::once(format!("'{}'", self.foreign_id)))
            .collect();
        format!(
            concat!(
                "DELETE FROM scarlett_observability_events WHERE id IN ({ids});\n",
                "DELETE FROM scarlett_ai_spans WHERE \"traceId\" = '{trace}' AND \"spanId\" = '{span}' AND \"organizationId\" = 'local' AND \"userId\" = 'local';\n",
                "DELETE FROM scarlett_ai_spans WHERE \"traceId\" = '{trace}-foreign' AND \"spanId\" = '{span}-foreign' AND \"organizationId\" = 'other-org' AND \"userId\" = 'other-user';\n",
            ),
            ids = ids.join(","),
            trace = self.trace,
            span = self.span,
        )
    }

    fn reads(&self) -> Vec<(String, String)> {
        let entity = format!("{}-entity", self.prefix);
        let mut reads: Vec<(String, String)> = vec![
            (
                format!("/api/observability/traces?entityType=agent&entityId={entity}"),
                self.prefix.clone(),
            ),
            (
                format!("/api/observability/traces/light?entityType=agent&entityId={entity}"),
                self.prefix.clone(),
            ),
            (
                format!("/api/observability/branches?traceId={}", self.trace),
                self.prefix.clone(),
            ),
            (
                format!(
                    "/api/observability/traces/{}/branches/{}",
                    self.trace, self.span
                ),
                self.prefix.clone(),
            ),
            (
                format!("/api/observability/traces/{}", self.trace),
                self.prefix.clone(),
            ),
            (
                format!("/api/observability/traces/{}/light", self.trace),
                self.prefix.clone(),
            ),
            (
                format!(
                    "/api/observability/traces/{}/spans/{}",
                    self.trace, self.span
                ),
                self.prefix.clone(),
            ),
            (
                format!("/api/observability/traces/{}/trajectory", self.trace),
                "steps".to_string(),
            ),
        ];
        reads.extend(self.event_reads());
        reads.extend(self.discovery_reads());
        reads
    }

    fn event_reads(&self) -> Vec<(String, String)> {
        self.events
            .iter()
            .flat_map(|row| {
                let collection = collection_for(&row.kind);
                let mut entries = vec![(
                    format!("/api/observability/{collection}?traceId={}", self.trace),
                    row.id.clone(),
                )];
                if row.kind == "score" || row.kind == "feedback" {
                    entries.push((
                        format!("/api/observability/{collection}/{}", row.id),
                        row.id.clone(),
                    ));
                }
                entries
            })
            .collect()
    }

    fn discovery_reads(&self) -> Vec<(String, String)> {
        let entries: [(&str, String, String); 8] = [
            (
                "metric-names",
                String::new(),
                format!("{}-metric", self.prefix),
            ),
            (
                "metric-label-keys",
                format!("?metricName={}-metric", self.prefix),
                "smoke".to_string(),
            ),
            (
                "metric-label-values",
                format!("?metricName={}-metric&labelKey=smoke", self.prefix),
                self.prefix.clone(),
            ),
            ("entity-types", String::new(), "agent".to_string()),
            (
                "entity-names",
                "?entityType=agent".to_string(),
                format!("{}-entity-name", self.prefix),
            ),
            (
                "service-names",
                String::new(),
                format!("{}-service", self.prefix),
            ),
            (
                "environments",
                String::new(),
                format!("{}-environment", self.prefix),
            ),
            ("tags", String::new(), format!("{}-tag", self.prefix)),
        ];
        entries
            .into_iter()
            .map(|(name, query, marker)| {
                (
                    format!("/api/observability/discovery/{name}{query}"),
                    marker,
                )
            })
            .collect()
    }
}

fn random_hex(byte_count: usize) -> Result<String, String> {
    let mut raw = vec![0u8; byte_count];
    let mut source = std::fs::File::open("/dev/urandom")
        .map_err(|error| format!("cannot open /dev/urandom for smoke IDs: {error}"))?;
    source
        .read_exact(&mut raw)
        .map_err(|error| format!("cannot read /dev/urandom for smoke IDs: {error}"))?;
    let mut hex = String::with_capacity(byte_count.saturating_mul(2));
    raw.iter().copied().try_for_each(|byte| {
        write!(hex, "{byte:02x}").map_err(|error| format!("cannot format smoke ID hex: {error}"))
    })?;
    Ok(hex)
}

fn event_payload(kind: &str, prefix: &str) -> Value {
    let event_id = format!("{prefix}-{kind}");
    let mut map = Map::new();
    map.insert("id".to_string(), json!(event_id.clone()));
    map.insert("organizationId".to_string(), json!("local"));
    map.insert("userId".to_string(), json!("local"));
    map.insert("runId".to_string(), json!(format!("{prefix}-run")));
    map.insert("entityType".to_string(), json!("agent"));
    map.insert("entityId".to_string(), json!(format!("{prefix}-entity")));
    map.insert(
        "entityName".to_string(),
        json!(format!("{prefix}-entity-name")),
    );
    map.insert(
        "serviceName".to_string(),
        json!(format!("{prefix}-service")),
    );
    map.insert(
        "environment".to_string(),
        json!(format!("{prefix}-environment")),
    );
    map.insert("tags".to_string(), json!([format!("{prefix}-tag")]));
    map.insert("metadata".to_string(), json!({"smoke": prefix}));
    map.insert(format!("{kind}Id"), json!(event_id));
    map.insert("traceId".to_string(), json!(format!("{prefix}-trace")));
    map.insert("spanId".to_string(), json!(format!("{prefix}-span")));
    map.insert("timestamp".to_string(), json!("2026-01-01T00:00:00Z"));
    match kind {
        "metric" => {
            map.insert("name".to_string(), json!(format!("{prefix}-metric")));
            map.insert("value".to_string(), json!(42));
            map.insert("unit".to_string(), json!("count"));
            map.insert("metricType".to_string(), json!("counter"));
            map.insert("labels".to_string(), json!({"smoke": prefix}));
        }
        "log" => {
            map.insert("level".to_string(), json!("info"));
            map.insert("message".to_string(), json!(format!("{prefix}-message")));
            map.insert("data".to_string(), json!({"smoke": prefix}));
        }
        "score" => {
            map.insert("scorerId".to_string(), json!(format!("{prefix}-scorer")));
            map.insert("score".to_string(), json!(0.875));
            map.insert("source".to_string(), json!("LIVE"));
            map.insert("input".to_string(), json!({"smoke": prefix}));
            map.insert("output".to_string(), json!({"smoke": prefix}));
        }
        _ => {
            map.insert("feedbackType".to_string(), json!("thumbs_up"));
            map.insert("feedback".to_string(), json!({"value": "positive"}));
            map.insert("comment".to_string(), json!(format!("{prefix}-comment")));
            map.insert("value".to_string(), json!("positive"));
            map.insert("reviewStatus".to_string(), json!("needs-review"));
        }
    }
    Value::Object(map)
}

fn collection_for(kind: &str) -> &'static str {
    match kind {
        "metric" => "metrics",
        "log" => "logs",
        "score" => "scores",
        _ => "feedback",
    }
}

fn cleanup(smoke: &SmokeRun) -> Result<(), String> {
    psql(&smoke.cleanup_sql())
}

fn compact(value: &Value) -> String {
    match serde_json::to_string(value) {
        Ok(text) => text,
        Err(error) => format!(r#"{{"smoke_serialization_error":"{error}"}}"#),
    }
}

fn psql(sql: &str) -> Result<(), String> {
    let user = env_default("SCARLETT_PG_USER", "factory");
    let database = env_default("SCARLETT_PG_DATABASE", "factory");
    let mut command = match std::env::var_os("SCARLETT_PG_TEST_SOCKET_DIR") {
        Some(path) if std::path::Path::new(&path).is_absolute() => {
            let mut command = Command::new("psql");
            command
                .env_clear()
                .env("PATH", env_default("PATH", "/usr/bin:/bin"));
            command.arg("-h").arg(path);
            command
        }
        Some(_) => return Err("SCARLETT_PG_TEST_SOCKET_DIR must be an absolute path".to_owned()),
        None => {
            let mut command = Command::new("docker");
            let container = env_default("SCARLETT_PG_CONTAINER", "scarlett-factory-pg");
            command.args(["exec", "-i", &container, "psql"]);
            command
        }
    };
    // psql interprets a database name containing '=' as a connection string.
    if database.is_empty() || database.contains('=') || database.contains("://") {
        return Err("SCARLETT_PG_DATABASE must be a database name".to_owned());
    }
    let mut child = command
        .args(["-X", "-w"])
        .arg("-v")
        .arg("ON_ERROR_STOP=1")
        .arg("-U")
        .arg(&user)
        .arg("-d")
        .arg(&database)
        .arg("-q")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("psql failed to spawn: {error}"))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or("docker exec psql stdin unavailable")?;
    stdin
        .write_all(sql.as_bytes())
        .map_err(|error| format!("psql failed writing SQL: {error}"))?;
    drop(stdin);
    let output = child
        .wait_with_output()
        .map_err(|error| format!("psql failed: {error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("psql failed: {}", stderr.trim()));
    }
    Ok(())
}

fn request(client: &Client, path: &str) -> Result<Value, String> {
    request_status(client, path, 200)
}

fn request_status(client: &Client, path: &str, expected: u16) -> Result<Value, String> {
    let response = client.get(path)?;
    if response.status != expected {
        return Err(format!(
            "GET {path}: expected {expected}, got {}: {}",
            response.status,
            redact_body(&response.body)
        ));
    }
    let value = response
        .json()
        .map_err(|error| format!("GET {path}: expected JSON, got unparseable body: {error}"))?;
    println!("PASS GET {path} [{expected}]");
    Ok(value)
}

fn redact_body(body: &[u8]) -> String {
    let truncated: Vec<u8> = body.iter().take(ERROR_BODY_LIMIT).copied().collect();
    format!("{:?}", String::from_utf8_lossy(&truncated))
}

fn range_url(path: &str, key: &str, value: &Value, trace: &str) -> String {
    let encoded = quote_plus(&compact(value));
    format!("{path}?traceId={}&{key}={encoded}", quote_plus(trace))
}

fn quote_plus(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-' | b'~' => {
                char::from(byte).to_string()
            }
            b' ' => "+".to_string(),
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

fn contains(value: &Value, needle: &str) -> Result<bool, String> {
    let mut pending = vec![(value, 0usize)];
    let mut remaining = 99_999usize;
    while let Some((node, depth)) = pending.pop() {
        let count = match node {
            Value::String(text) if text.contains(needle) => return Ok(true),
            Value::Array(items) => items.len(),
            Value::Object(map) => map.len(),
            _ => continue,
        };
        if count > remaining || (depth >= 64 && count > 0) {
            return Err("response exceeds traversal limits".into());
        }
        remaining -= count;
        match node {
            Value::Array(items) => pending.extend(items.iter().map(|v| (v, depth + 1))),
            Value::Object(map) => {
                if map.keys().any(|k| k.contains(needle)) {
                    return Ok(true);
                }
                pending.extend(map.values().map(|v| (v, depth + 1)));
            }
            _ => {}
        }
    }
    Ok(false)
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(map)) => !map.is_empty(),
        Some(Value::Number(number)) => match number.as_i64() {
            Some(value) => value != 0,
            None => number.as_f64() != Some(0.0),
        },
    }
}

fn seed_and_verify(client: &Client, smoke: &SmokeRun) -> Result<(), String> {
    psql(&smoke.seed_sql())?;
    let reads = smoke.reads();
    reads.iter().try_for_each(|(path, marker)| {
        request(client, path).and_then(|value| {
            if contains(&value, marker)? {
                Ok(())
            } else {
                Err(format!(
                    "GET {path}: response did not include seeded marker '{marker}'"
                ))
            }
        })
    })?;
    verify_trace_shapes(client, smoke)?;
    verify_trajectory(client, &smoke.trace)?;
    verify_trace_ranges(client, smoke)?;
    verify_event_ranges(client, smoke)?;
    verify_logs_range(client, smoke)?;
    verify_foreign_isolation(client, smoke)?;
    println!(
        "PASS {} seeded observability reads + non-local isolation",
        reads.len()
    );
    Ok(())
}

fn verify_trace_shapes(client: &Client, smoke: &SmokeRun) -> Result<(), String> {
    let light = request(
        client,
        &format!("/api/observability/traces/{}/light", smoke.trace),
    )?;
    let light_fields = [
        "traceId",
        "spanId",
        "name",
        "spanType",
        "isEvent",
        "startedAt",
        "parentSpanId",
        "endedAt",
        "error",
        "status",
        "entityType",
        "entityId",
        "entityName",
        "threadId",
        "resourceId",
        "inputPreview",
        "outputPreview",
        "errorPreview",
        "createdAt",
        "updatedAt",
    ];
    let spans = light
        .get("spans")
        .and_then(Value::as_array)
        .ok_or("light trace response is missing spans")?;
    if spans.iter().any(|span| {
        span.as_object().is_none_or(|fields| {
            fields
                .keys()
                .any(|key| !light_fields.contains(&key.as_str()))
                || !fields.contains_key("status")
                || fields.get("error") != Some(&Value::Null)
        })
    }) {
        return Err("light trace does not match the declared span schema".to_owned());
    }

    let branch = request(
        client,
        &format!(
            "/api/observability/traces/{}/branches/{}",
            smoke.trace, smoke.span
        ),
    )?;
    let branch_spans = branch
        .get("spans")
        .and_then(Value::as_array)
        .ok_or("branch response is missing spans")?;
    if branch_spans.iter().any(|span| span.get("status").is_some()) {
        return Err("branch spans contain undeclared status fields".to_owned());
    }
    if !branch_spans.iter().any(|span| span["spanId"] == smoke.span) {
        return Err("branch response is missing the seeded span".to_owned());
    }

    let span = request(
        client,
        &format!(
            "/api/observability/traces/{}/spans/{}",
            smoke.trace, smoke.span
        ),
    )?;
    if span.get("span").and_then(Value::as_object).is_none()
        || span["span"].get("status").is_some()
        || span["span"]["input"]["input"] != smoke.prefix
        || span["span"]["output"]["output"] != smoke.prefix
    {
        return Err("span detail response does not match the declared record".to_owned());
    }
    Ok(())
}

fn verify_trajectory(client: &Client, trace: &str) -> Result<(), String> {
    let trajectory = request(
        client,
        &format!("/api/observability/traces/{trace}/trajectory"),
    )?;
    if trajectory.get("steps") != Some(&json!([])) || trajectory.get("rawOutput").is_some() {
        return Err(
            "a lone agent run must yield an empty trajectory without raw output".to_string(),
        );
    }
    Ok(())
}

fn verify_trace_ranges(client: &Client, smoke: &SmokeRun) -> Result<(), String> {
    let future = json!({"start": "2099-01-01T00:00:00Z", "end": "2099-01-02T00:00:00Z"});
    let future_exclusive = json!({"start": "2026-01-01T00:00:00Z", "startExclusive": true, "end": "2099-01-02T00:00:00Z"});
    ["startedAt", "endedAt", "dateRange"]
        .iter()
        .try_for_each(|field| {
            [future.clone(), future_exclusive.clone()]
                .into_iter()
                .try_for_each(|bounds| {
                    let path = range_url("/api/observability/traces", field, &bounds, &smoke.trace);
                    let filtered = request(client, &path)?;
                    if truthy(filtered.get("spans")) {
                        let first = match filtered.get("spans").and_then(|spans| spans.get(0)) {
                            Some(value) => value.clone(),
                            None => json!([]),
                        };
                        return Err(format!(
                            "trace {field} range returned seeded/current rows: [{first:?}]"
                        ));
                    }
                    Ok(())
                })?;
            let invalid_path = range_url(
                "/api/observability/traces",
                field,
                &json!({"start": "not-a-date"}),
                &smoke.trace,
            );
            let invalid = request_status(client, &invalid_path, 400)?;
            if !truthy(invalid.get("issues")) {
                return Err(format!(
                    "invalid trace {field} range did not include validation issues"
                ));
            }
            Ok(())
        })
}

fn verify_event_ranges(client: &Client, smoke: &SmokeRun) -> Result<(), String> {
    let future = json!({"start": "2099-01-01T00:00:00Z", "end": "2099-01-02T00:00:00Z"});
    ["scores", "feedback", "metrics"]
        .iter()
        .try_for_each(|path| {
            let base = format!("/api/observability/{path}");
            let data = request(
                client,
                &range_url(&base, "timestamp", &future, &smoke.trace),
            )?;
            let total = data
                .get("pagination")
                .and_then(|pagination| pagination.get("total"));
            if truthy(data.get(*path)) || total != Some(&json!(0)) {
                return Err(format!("event {path} did not respect timestamp filter"));
            }
            let bad_url = range_url(&base, "timestamp", &json!({"start": "bad"}), &smoke.trace);
            request_status(client, &bad_url, 400)?;
            Ok(())
        })
}

fn verify_logs_range(client: &Client, smoke: &SmokeRun) -> Result<(), String> {
    let future = json!({"start": "2099-01-01T00:00:00Z", "end": "2099-01-02T00:00:00Z"});
    let filtered_logs = request(
        client,
        &range_url(
            "/api/observability/logs",
            "timestamp",
            &future,
            &smoke.trace,
        ),
    )?;
    if truthy(filtered_logs.get("logs")) {
        return Err("logs timestamp range returned seeded/current rows".to_string());
    }
    let invalid_logs = request_status(
        client,
        &range_url(
            "/api/observability/logs",
            "timestamp",
            &json!({"start": "not-a-date"}),
            &smoke.trace,
        ),
        400,
    )?;
    if !truthy(invalid_logs.get("issues")) {
        return Err("invalid logs timestamp range did not include validation issues".to_string());
    }
    Ok(())
}

fn verify_foreign_isolation(client: &Client, smoke: &SmokeRun) -> Result<(), String> {
    let foreign = request(
        client,
        &format!("/api/observability/metrics?name={}-foreign", smoke.prefix),
    )?;
    if contains(&foreign, &smoke.foreign_id)? {
        return Err("non-local seeded metric leaked into local observability results".to_string());
    }
    Ok(())
}
