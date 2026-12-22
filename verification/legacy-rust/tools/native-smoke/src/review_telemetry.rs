//! Port of `rust/tools/smoke-review-telemetry.py`: smoke-tests persisted
//! verification review telemetry on a disposable local DB. Runs a local
//! verification review, finds the new "Verification review" trace, and asserts
//! the persisted duration metric, log, and score line up with the review
//! verdict and span timing.

use std::fmt::Write as _;
use std::time::Duration;

use chrono::Datelike;

use serde_json::{Value, json};
use url::form_urlencoded;

use crate::client::{Client, require_disposable};

const PORT_ENV: &str = "SCARLETT_PORT";
const DEFAULT_PORT: &str = "4112";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(40);
const TRACES_QUERY: &str =
    "/api/observability/traces?entityId=verified-factory&name=Verification%20review&perPage=100";
const REVIEW_PATH: &str = "/web/verification/review";
const ENTITY_ID: &str = "verified-factory";
const REVIEW_NAME: &str = "Verification review";
const DURATION_METRIC: &str = "verification.duration_ms";
const SCORER_ID: &str = "verified-factory";
const INVALID_TIMESTAMP: &str = "invalid span timestamp";
const MISSING_TIMEZONE: &str = "span timestamps must include a timezone";
const DURATION_TOLERANCE_MS: f64 = 1.0;

pub(crate) fn run(_args: &[String]) -> Result<(), String> {
    require_disposable()?;
    let port = resolve_port()?;
    let base = format!("http://127.0.0.1:{port}");
    if !base.starts_with("http://127.0.0.1:") {
        return Err("loopback-only base required".to_owned());
    }
    let client = Client::from_base(&base, REQUEST_TIMEOUT)?;
    telemetry_flow(&client)
}

fn resolve_port() -> Result<String, String> {
    let port = match std::env::var(PORT_ENV) {
        Ok(value) => value,
        Err(_) => DEFAULT_PORT.to_owned(),
    };
    if port.is_empty() || !port.chars().all(|character| character.is_ascii_digit()) {
        return Err("invalid port".to_owned());
    }
    let number: u32 = port.parse().map_err(|_| "invalid port".to_owned())?;
    if number == 0 || number >= 65536 {
        return Err("invalid port".to_owned());
    }
    Ok(port)
}

fn telemetry_flow(client: &Client) -> Result<(), String> {
    let before = api(client, "GET", TRACES_QUERY, None)?;
    let before_ids = trace_ids(&before);
    let result = api(client, "POST", REVIEW_PATH, Some(&json!({})))?;
    let certificate = certificate_of(&result);
    let approved = approved_verdict(&certificate)?;
    let traces = api(client, "GET", TRACES_QUERY, None)?;
    let trace = new_trace(&traces, &before_ids)?;
    let trace_id = trace
        .get("traceId")
        .and_then(Value::as_str)
        .ok_or_else(|| "review trace missing traceId".to_owned())?
        .to_owned();
    let span_id = trace
        .get("spanId")
        .and_then(Value::as_str)
        .ok_or_else(|| "review trace has no spanId".to_owned())?
        .to_owned();
    let metric = find_event(
        client,
        "metrics",
        &[
            ("traceId", &trace_id),
            ("spanId", &span_id),
            ("name", DURATION_METRIC),
        ],
        |entry| entry.get("name").and_then(Value::as_str) == Some(DURATION_METRIC),
        "verification duration metric missing",
    )?;
    check_metric_value(&metric)?;
    let log = find_event(
        client,
        "logs",
        &[("traceId", &trace_id), ("spanId", &span_id)],
        |entry| entry.get("traceId").and_then(Value::as_str) == Some(trace_id.as_str()),
        "verification log missing",
    )?;
    let score = find_event(
        client,
        "scores",
        &[
            ("traceId", &trace_id),
            ("spanId", &span_id),
            ("scorerId", SCORER_ID),
        ],
        |entry| entry.get("scorerId").and_then(Value::as_str) == Some(SCORER_ID),
        "verification score missing",
    )?;
    check_span_match(&metric, &trace_id, &span_id, "metric")?;
    check_span_match(&log, &trace_id, &span_id, "log")?;
    check_span_match(&score, &trace_id, &span_id, "score")?;
    check_verdict_label(&metric, approved)?;
    check_score_verdict(&score, approved)?;
    check_duration(&metric, trace)?;
    let score_id = score_identifier(&score)?;
    verify_score_detail(client, &score, &score_id)?;
    verify_trace_scores(client, &trace_id, &span_id, &score_id)?;
    print_summary(approved, &trace_id, &span_id, &metric, &log, &score)
}

fn api(client: &Client, method: &str, path: &str, body: Option<&Value>) -> Result<Value, String> {
    let response = client.request(method, path, body)?;
    if response.status != 200 {
        let detail = String::from_utf8_lossy(&response.body);
        return Err(format!(
            "{method} {path}: HTTP {}: {detail}",
            response.status
        ));
    }
    response
        .json()
        .map_err(|error| format!("{method} {path}: invalid JSON response: {error}"))
}

fn events(client: &Client, kind: &str, params: &[(&str, &str)]) -> Result<Vec<Value>, String> {
    let mut query = form_urlencoded::Serializer::new(String::new());
    for (key, value) in params {
        query.append_pair(key, value);
    }
    let path = format!("/api/observability/{kind}?{}", query.finish());
    let body = api(client, "GET", &path, None)?;
    Ok(body
        .get(kind)
        .and_then(Value::as_array)
        .map_or_else(Vec::new, Clone::clone))
}

fn find_event(
    client: &Client,
    kind: &str,
    params: &[(&str, &str)],
    matcher: impl Fn(&Value) -> bool,
    missing_message: &str,
) -> Result<Value, String> {
    let rows = events(client, kind, params)?;
    rows.into_iter()
        .find(matcher)
        .ok_or_else(|| missing_message.to_owned())
}

fn trace_ids(traces: &Value) -> Vec<Option<String>> {
    traces
        .get("spans")
        .and_then(Value::as_array)
        .map_or_else(Vec::new, |spans| {
            spans
                .iter()
                .map(|span| {
                    span.get("traceId")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .collect()
        })
}

fn certificate_of(result: &Value) -> Value {
    match result.get("certificate").filter(|value| truthy(value)) {
        Some(certificate) => certificate.clone(),
        None => result.clone(),
    }
}

fn approved_verdict(certificate: &Value) -> Result<bool, String> {
    certificate
        .get("approved")
        .and_then(Value::as_bool)
        .ok_or_else(|| "review response lacks approved verdict".to_owned())
}

fn new_trace<'a>(traces: &'a Value, before_ids: &[Option<String>]) -> Result<&'a Value, String> {
    traces
        .get("spans")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find(|span| {
            span.get("entityId").and_then(Value::as_str) == Some(ENTITY_ID)
                && span.get("name").and_then(Value::as_str) == Some(REVIEW_NAME)
                && !before_ids.contains(
                    &span
                        .get("traceId")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                )
        })
        .ok_or_else(|| "new verification trace not found".to_owned())
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|value| value != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(entries) => !entries.is_empty(),
    }
}

fn check_metric_value(metric: &Value) -> Result<(), String> {
    let value = metric
        .get("value")
        .and_then(Value::as_f64)
        .ok_or_else(|| "invalid review duration".to_owned())?;
    if value < 0.0 {
        return Err("invalid review duration".to_owned());
    }
    Ok(())
}

fn check_span_match(
    entry: &Value,
    trace_id: &str,
    span_id: &str,
    label: &str,
) -> Result<(), String> {
    let trace_ok = entry.get("traceId").and_then(Value::as_str) == Some(trace_id);
    let span_ok = entry.get("spanId").and_then(Value::as_str) == Some(span_id);
    if trace_ok && span_ok {
        Ok(())
    } else {
        Err(format!("{label} trace/span mismatch"))
    }
}

fn check_verdict_label(metric: &Value, approved: bool) -> Result<(), String> {
    let expected = json!(if approved { "approved" } else { "rejected" });
    let actual = metric
        .get("labels")
        .and_then(|labels| labels.get("verdict"));
    if actual == Some(&expected) {
        Ok(())
    } else {
        Err("metric verdict label mismatch".to_owned())
    }
}

fn check_score_verdict(score: &Value, approved: bool) -> Result<(), String> {
    let expected_number = if approved { 1.0 } else { 0.0 };
    let matched = score.get("score").is_some_and(|value| {
        value.as_f64() == Some(expected_number) || value.as_bool() == Some(approved)
    });
    if matched {
        Ok(())
    } else {
        Err("score does not match review verdict".to_owned())
    }
}

fn check_duration(metric: &Value, trace: &Value) -> Result<(), String> {
    let started_at = trace
        .get("startedAt")
        .and_then(Value::as_str)
        .ok_or_else(|| INVALID_TIMESTAMP.to_owned())?;
    let ended_at = trace
        .get("endedAt")
        .and_then(Value::as_str)
        .ok_or_else(|| INVALID_TIMESTAMP.to_owned())?;
    let started = parse_timestamp_millis(started_at)?;
    let ended = parse_timestamp_millis(ended_at)?;
    let span_ms = ended - started;
    let metric_value = metric
        .get("value")
        .and_then(Value::as_f64)
        .ok_or_else(|| "invalid review duration".to_owned())?;
    if (span_ms - metric_value).abs() > DURATION_TOLERANCE_MS {
        let printed_metric = match metric.get("value") {
            Some(value) => value.to_string(),
            None => String::from("null"),
        };
        return Err(format!(
            "metric duration {printed_metric}ms differs from span duration {span_ms}ms"
        ));
    }
    Ok(())
}

fn score_identifier(score: &Value) -> Result<Value, String> {
    score
        .get("scoreId")
        .filter(|value| truthy(value))
        .or_else(|| score.get("id").filter(|value| truthy(value)))
        .cloned()
        .ok_or_else(|| "score has no ID".to_owned())
}

fn verify_score_detail(client: &Client, score: &Value, score_id: &Value) -> Result<(), String> {
    let identifier = score_id
        .as_str()
        .ok_or_else(|| "score has no usable string ID".to_owned())?;
    let path = format!("/api/observability/scores/{}", percent_encode(identifier)?);
    let detail = api(client, "GET", &path, None)?;
    if detail.get("score") != Some(score) {
        return Err("score detail does not match list record".to_owned());
    }
    Ok(())
}

fn verify_trace_scores(
    client: &Client,
    trace_id: &str,
    span_id: &str,
    score_id: &Value,
) -> Result<(), String> {
    let path = format!(
        "/api/observability/traces/{}/{}/scores",
        percent_encode(trace_id)?,
        percent_encode(span_id)?
    );
    let body = api(client, "GET", &path, None)?;
    let matched = score_records(&body).iter().any(|item| {
        item.get("scoreId")
            .filter(|value| truthy(value))
            .or_else(|| item.get("id").filter(|value| truthy(value)))
            == Some(score_id)
    });
    if !matched {
        return Err("trace score endpoint does not include matching score ID".to_owned());
    }
    Ok(())
}

fn score_records(body: &Value) -> Vec<Value> {
    if let Some(records) = body.get("scores").and_then(Value::as_array) {
        return records.clone();
    }
    body.as_array().map_or_else(Vec::new, |rows| rows.clone())
}

fn print_summary(
    approved: bool,
    trace_id: &str,
    span_id: &str,
    metric: &Value,
    log: &Value,
    score: &Value,
) -> Result<(), String> {
    let mut summary = serde_json::Map::new();
    summary.insert("approved".to_owned(), json!(approved));
    summary.insert("traceId".to_owned(), json!(trace_id));
    summary.insert("spanId".to_owned(), json!(span_id));
    summary.insert("metric".to_owned(), metric.clone());
    summary.insert("log".to_owned(), log.clone());
    summary.insert("score".to_owned(), score.clone());
    let printed = serde_json::to_string_pretty(&Value::Object(summary))
        .map_err(|error| format!("summary serialization failed: {error}"))?;
    println!("{printed}");
    Ok(())
}

fn percent_encode(text: &str) -> Result<String, String> {
    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                encoded.push(char::from(byte));
            }
            _ => {
                write!(encoded, "%{byte:02X}")
                    .map_err(|error| format!("encoding failed: {error}"))?;
            }
        }
    }
    Ok(encoded)
}

fn parse_timestamp_millis(text: &str) -> Result<f64, String> {
    let (_, rest) = text
        .split_once('T')
        .ok_or_else(|| INVALID_TIMESTAMP.to_owned())?;
    let has_offset = rest.ends_with(['Z', 'z']) || rest.contains(['+', '-']);
    if !has_offset {
        return Err(MISSING_TIMEZONE.to_owned());
    }
    let parsed =
        chrono::DateTime::parse_from_rfc3339(text).map_err(|_| INVALID_TIMESTAMP.to_owned())?;
    if !(1..=9999).contains(&parsed.year()) {
        return Err(INVALID_TIMESTAMP.to_owned());
    }
    let micros = parsed.timestamp_micros();
    Ok(micros as f64 / 1_000.0)
}
