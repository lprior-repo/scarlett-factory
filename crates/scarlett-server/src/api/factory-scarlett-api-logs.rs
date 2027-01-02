use super::{
    ProjectReads, factory_scarlett_api_observability::local_enabled, hono_decode_component,
    native_json, observability_events,
};
use axum::{Extension, extract::Request, http::StatusCode, response::Response};
use chrono::{DateTime, NaiveDate, Utc};
use serde_json::{Map, Value, json};

const TRANSPORT: &str = "postgres";
type Issue = (&'static str, &'static str);

struct Query {
    page: i64,
    per_page: i64,
    from: Option<DateTime<Utc>>,
    to: Option<DateTime<Utc>>,
    filters: Map<String, Value>,
    matches: bool,
}

fn date(raw: &str) -> Option<DateTime<Utc>> {
    if let Ok(value) = DateTime::parse_from_rfc3339(raw) {
        return Some(value.with_timezone(&Utc));
    }
    Some(
        NaiveDate::parse_from_str(raw, "%Y-%m-%d")
            .ok()?
            .and_hms_opt(0, 0, 0)?
            .and_utc(),
    )
}

fn parse(request: &Request, local: bool) -> Result<Query, Issue> {
    let raw = request.uri().query().unwrap_or_default();
    let mut params = Map::new();
    let mut filters = Map::new();
    for (name, value) in url::form_urlencoded::parse(raw.as_bytes()) {
        if name == "filters" {
            let (key, value) = value.split_once(':').unwrap_or((&value, ""));
            let key = match key {
                "msg" => "message",
                "time" => "timestamp",
                "name" => "serviceName",
                other => other,
            };
            filters.insert(key.to_owned(), Value::String(value.to_owned()));
        } else if let Some(field) = [
            "transportId",
            "fromDate",
            "toDate",
            "page",
            "perPage",
            "logLevel",
        ]
        .into_iter()
        .find(|field| *field == name)
            && params
                .insert(name.into_owned(), Value::String(value.into_owned()))
                .is_some()
        {
            return Err((field, "Invalid input: expected string, received array"));
        }
    }
    let transport = params.get("transportId").and_then(Value::as_str).ok_or((
        "transportId",
        "Invalid input: expected string, received undefined",
    ))?;
    if transport.is_empty() {
        return Err(("transportId", "Transport ID is required"));
    }
    let page_number =
        |key: &'static str, default: i64| match params.get(key).and_then(Value::as_str) {
            None | Some("" | "0") => Ok(default),
            Some(raw) => raw
                .parse::<i64>()
                .ok()
                .filter(|n| *n > 0)
                .ok_or((key, "Expected a nonnegative integer")),
        };
    let page = page_number("page", 1)?;
    let per_page = page_number("perPage", 100)?;
    if per_page > 500
        || page
            .checked_mul(per_page)
            .is_none_or(|end| end > 9_007_199_254_740_991)
    {
        return Err(("perPage", "Pagination range too large"));
    }
    let timestamp = |key: &'static str| {
        params
            .get(key)
            .and_then(Value::as_str)
            .map(|raw| date(raw).ok_or((key, "Invalid date")))
            .transpose()
    };
    let from = timestamp("fromDate")?;
    let to = timestamp("toDate")?;
    let mut matches = local && transport == TRANSPORT;
    if let Some(level) = params.remove("logLevel") {
        if !matches!(
            level.as_str(),
            Some("debug" | "info" | "warn" | "error" | "silent")
        ) {
            return Err((
                "logLevel",
                "Invalid option: expected one of \"debug\"|\"info\"|\"warn\"|\"error\"|\"silent\"",
            ));
        }
        matches &= filters.get("level").is_none_or(|filter| *filter == level);
        filters.insert("level".into(), level);
    }
    if let Some(run) = request.uri().path().strip_prefix("/api/logs/") {
        let run = hono_decode_component(run);
        matches &= filters
            .get("runId")
            .is_none_or(|filter| filter.as_str() == Some(&run));
        filters.insert("runId".into(), Value::String(run.to_string()));
    }
    Ok(Query {
        page,
        per_page,
        from,
        to,
        filters,
        matches,
    })
}

pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let headers = request.headers();
    let local = local_enabled(&request);
    if request.uri().path() == "/api/logs/transports" {
        let transports = if local { &[TRANSPORT][..] } else { &[] };
        return native_json(StatusCode::OK, json!({"transports":transports}), headers);
    }
    let scope = match super::observability_scope::resolve(&storage.pool, &request).await {
        Ok(scope) => scope,
        Err((status, body)) => return native_json(status, body, headers),
    };
    let query = match parse(&request, local) {
        Ok(query) => query,
        Err((field, message)) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid query parameters","issues":[{"field":field,"message":message}]}),
                headers,
            );
        }
    };
    let Query {
        page,
        per_page,
        from,
        to,
        filters,
        matches,
    } = query;
    if !matches {
        return native_json(
            StatusCode::OK,
            json!({"logs":[],"total":0,"hasMore":false,"page":page,"perPage":per_page}),
            headers,
        );
    }
    let mut result = match observability_events::transport_logs(
        &storage.pool,
        &scope,
        page,
        per_page,
        from,
        to,
        filters,
    )
    .await
    {
        Ok((_, body)) => body,
        Err(error) => {
            tracing::warn!(%error, "Log transport read failed");
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error getting logs"}),
                headers,
            );
        }
    };
    let mut body = result["pagination"].take();
    let mut logs = result["logs"].take();
    if let Some(records) = logs.as_array_mut() {
        for record in records.iter_mut().filter_map(Value::as_object_mut) {
            for (source, target) in [
                ("message", "msg"),
                ("timestamp", "time"),
                ("serviceName", "name"),
            ] {
                if let Some(value) = record.remove(source) {
                    record.insert(target.into(), value);
                }
            }
        }
    }
    body["logs"] = logs;
    native_json(StatusCode::OK, body, headers)
}
