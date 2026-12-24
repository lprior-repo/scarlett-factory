use std::collections::BTreeMap;
use std::time::Duration;

use axum::extract::Request;
use axum::http::StatusCode;
use axum::response::Response;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use scarlett_core::contracts::js_json::write_js_value;
use serde_json::{Map, Value, json};

use super::{ProjectReads, native_json, native_raw_json};

#[path = "factory-intake-reads-github.rs"]
mod github;
#[path = "factory-intake-reads-gitlab.rs"]
mod gitlab;
#[path = "factory-intake-reads-linear.rs"]
mod linear;

const PROVIDER_READ_TIMEOUT: Duration = Duration::from_secs(15);

async fn within_budget<F: Future<Output = Result<T, String>>, T>(
    integration: &str,
    read: F,
) -> Result<T, String> {
    match tokio::time::timeout(PROVIDER_READ_TIMEOUT, read).await {
        Ok(result) => result,
        Err(_) => Err(format!("{integration} did not answer within 15s")),
    }
}

struct Page {
    items: Vec<Map<String, Value>>,
    next_cursor: Option<String>,
}

pub(super) async fn linear_status_route(
    axum::Extension(storage): axum::Extension<ProjectReads>,
    request: Request,
) -> Response {
    linear::status(&storage, request).await
}
pub(super) async fn handle(storage: &ProjectReads, request: Request) -> Response {
    let query = request.uri().query().unwrap_or_default();
    let listed = if request.uri().path() == "/web/intake/sources" {
        sources(storage, query).await
    } else {
        items(storage, query).await
    };
    match listed {
        Ok(body) => native_raw_json(StatusCode::OK, body, request.headers()),
        Err(ListedError::Cursor) => native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"invalid_cursor"}),
            request.headers(),
        ),
        Err(ListedError::Unavailable) => {
            super::factory_intake_catalog::unavailable(request.headers())
        }
    }
}

fn query_param(query: &str, key: &str) -> Option<String> {
    form_urlencoded::parse(query.as_bytes())
        .find_map(|(name, value)| (name == key).then(|| value.into_owned()))
}

fn ordered(fields: &[(&str, Value)]) -> Map<String, Value> {
    fields
        .iter()
        .map(|(key, value)| ((*key).to_owned(), value.clone()))
        .collect()
}

fn with_integration_id(source: Map<String, Value>, integration: &str) -> Map<String, Value> {
    let mut projected = ordered(&[("integrationId", json!(integration))]);
    projected.extend(source);
    projected
}

#[derive(Debug)]
enum ListedError {
    Cursor,
    Unavailable,
}

async fn sources(storage: &ProjectReads, query: &str) -> Result<String, ListedError> {
    let requested = query_param(query, "integrationId").filter(|id| !id.is_empty());
    let mut sources = Vec::new();
    let mut failures = Vec::new();
    for integration in storage.integrations {
        if requested.as_deref().is_some_and(|id| id != *integration) {
            continue;
        }
        let listed = match *integration {
            "github" => within_budget(integration, github::list_sources(&storage.pool)).await,
            "gitlab" => match storage.gitlab.as_ref() {
                Some(client) => within_budget(integration, client.list_sources()).await,
                None => Err("GitLab is not configured".to_owned()),
            },
            "linear" => within_budget(integration, linear::list_sources(storage)).await,
            _ => continue,
        };
        match listed {
            Ok(list) => sources.extend(
                list.into_iter()
                    .map(|source| with_integration_id(source, integration)),
            ),
            Err(message) => failures.push(Value::Object(ordered(&[
                ("integrationId", json!(integration)),
                ("message", Value::String(message)),
            ]))),
        }
    }
    let mut out = String::from("{\"sources\":");
    write_array(&mut out, &sources);
    out.push_str(",\"failures\":");
    write_js_value(&Value::Array(failures), &mut out);
    out.push('}');
    Ok(out)
}

fn write_array(out: &mut String, items: &[Map<String, Value>]) {
    let values: Vec<Value> = items.iter().cloned().map(Value::Object).collect();
    write_js_value(&Value::Array(values), out);
}

async fn items(storage: &ProjectReads, query: &str) -> Result<String, ListedError> {
    let cursors = decode_cursor_query(query)?;
    let config = super::factory_intake_config::get_config(
        &storage.pool,
        "local",
        storage.integrations,
        true,
    )
    .await
    .map_err(|_| ListedError::Unavailable)?
    .ok_or(ListedError::Unavailable)?;
    let mut items = Vec::new();
    let mut next_cursors: Vec<(String, String)> = Vec::new();
    let mut failures = Vec::new();
    for integration in storage.integrations {
        let Some(selection) = config.get(*integration) else {
            continue;
        };
        if !js_truthy(selection.get("enabled")) {
            continue;
        }
        let Some(source_ids) = selection.get("sourceIds").and_then(Value::as_array) else {
            continue;
        };
        if source_ids.is_empty() {
            continue;
        }
        let cursor = cursors.get(*integration).map(String::as_str);
        let listed = match *integration {
            "github" => {
                within_budget(
                    integration,
                    github::list_items(
                        &storage.pool,
                        storage.github_app.as_ref(),
                        source_ids,
                        cursor,
                    ),
                )
                .await
            }
            "gitlab" => match storage.gitlab.as_ref() {
                Some(client) => {
                    within_budget(integration, gitlab::list_items(client, source_ids, cursor)).await
                }
                None => Err("GitLab is not configured".to_owned()),
            },
            "linear" => {
                let ids = source_ids
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect();
                within_budget(
                    integration,
                    linear::list_items(storage, ids, cursor.map(str::to_owned)),
                )
                .await
                .and_then(|page| {
                    let items = page
                        .get("items")
                        .and_then(Value::as_array)
                        .ok_or_else(|| "Linear returned an invalid items page".to_owned())?
                        .iter()
                        .filter_map(|item| item.as_object().cloned())
                        .collect();
                    let next_cursor = page
                        .get("nextCursor")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    Ok(Page { items, next_cursor })
                })
            }
            _ => continue,
        };
        match listed {
            Ok(page) => {
                items.extend(page.items.into_iter().map(|mut item| {
                    let external_source =
                        item.shift_remove("source").and_then(|source| match source {
                            Value::Object(source) => {
                                Some(Value::Object(with_integration_id(source, integration)))
                            }
                            _ => None,
                        });
                    item.insert("integrationId".to_owned(), json!(integration));
                    if let Some(external_source) = external_source {
                        item.insert("externalSource".to_owned(), external_source);
                    }
                    item
                }));
                if let Some(next) = page.next_cursor.filter(|next| !next.is_empty()) {
                    next_cursors.push(((*integration).to_owned(), next));
                }
            }
            Err(message) => {
                if let Some(cursor) = cursor {
                    next_cursors.push(((*integration).to_owned(), cursor.to_owned()));
                }
                failures.push(Value::Object(ordered(&[
                    ("integrationId", json!(integration)),
                    ("message", Value::String(message)),
                ])));
            }
        }
    }
    let mut out = String::from("{\"items\":");
    write_array(&mut out, &items);
    out.push_str(",\"nextCursor\":");
    if next_cursors.is_empty() {
        out.push_str("null");
    } else {
        let mut cursors = Map::new();
        for (key, value) in &next_cursors {
            if !cursors.contains_key(key) {
                cursors.insert(key.clone(), Value::String(value.clone()));
            }
        }
        let encoded = URL_SAFE_NO_PAD.encode(write_js_value_to_string(&Value::Object(cursors)));
        write_js_value(&Value::String(encoded), &mut out);
    }
    out.push_str(",\"failures\":");
    write_js_value(&Value::Array(failures), &mut out);
    out.push('}');
    Ok(out)
}

fn write_js_value_to_string(value: &Value) -> String {
    let mut out = String::new();
    write_js_value(value, &mut out);
    out
}

fn js_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(_)) | Some(Value::Object(_)) => true,
    }
}

fn decode_cursor_query(query: &str) -> Result<BTreeMap<String, String>, ListedError> {
    let mut values = form_urlencoded::parse(query.as_bytes())
        .filter_map(|(name, value)| (name == "cursor").then_some(value));
    let cursor = values.next().map(|value| value.into_owned());
    if values.next().is_some() {
        return Err(ListedError::Cursor);
    }
    decode_cursor(cursor.as_deref())
}

fn decode_cursor(raw: Option<&str>) -> Result<BTreeMap<String, String>, ListedError> {
    let Some(raw) = raw.filter(|raw| !raw.is_empty()) else {
        return Ok(BTreeMap::new());
    };
    let bytes = node_base64url_decode(raw);
    let parsed = serde_json::from_slice::<Value>(&bytes).map_err(|_| ListedError::Cursor)?;
    let Value::Object(map) = parsed else {
        return Err(ListedError::Cursor);
    };
    let mut cursors = BTreeMap::new();
    for (key, value) in map {
        let Value::String(cursor) = value else {
            return Err(ListedError::Cursor);
        };
        if key.is_empty() {
            return Err(ListedError::Cursor);
        }
        cursors.insert(key, cursor);
    }
    Ok(cursors)
}

fn node_base64url_decode(raw: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let mut group: [u8; 4] = [0; 4];
    let mut count = 0usize;
    for byte in raw.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            _ => continue,
        };
        group[count] = value;
        count += 1;
        if count == 4 {
            out.extend_from_slice(&[
                (group[0] << 2) | (group[1] >> 4),
                (group[1] << 4) | (group[2] >> 2),
                (group[2] << 6) | group[3],
            ]);
            count = 0;
        }
    }
    match count {
        2 => out.push((group[0] << 2) | (group[1] >> 4)),
        3 => {
            out.push((group[0] << 2) | (group[1] >> 4));
            out.push((group[1] << 4) | (group[2] >> 2));
        }
        _ => {}
    }
    out
}

#[cfg(test)]
#[path = "factory-intake-reads-tests.rs"]
mod tests;
