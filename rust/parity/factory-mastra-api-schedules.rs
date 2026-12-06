//! Native system information and background-task endpoints.

#![forbid(unsafe_code)]

use std::collections::HashMap;

use axum::body::to_bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, header};
use axum::response::Response;
use chrono::{DateTime, NaiveDate};
use serde_json::{Value, json};

use super::{Original, local_mutation_request, native_json, native_raw_json};

const API_SCHEMA: &str = include_str!("factory-mastra-api-schema.json");
const PACKAGES: &str = include_str!("factory-mastra-packages-response.json");

pub(super) async fn handle(
    State(original): State<Original>,
    request: axum::extract::Request,
) -> Response {
    let path = request.uri().path().to_owned();
    let query = request.uri().query().unwrap_or_default().to_owned();
    let method = request.method().clone();
    let headers = request.headers().clone();
    if !local_mutation_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
            &headers,
        );
    }
    match (method, path.as_str()) {
        (Method::GET, "/api/system/api-schema") => {
            native_raw_json(StatusCode::OK, API_SCHEMA, &headers)
        }
        (Method::GET, "/api/system/packages") => {
            native_raw_json(StatusCode::OK, PACKAGES, &headers)
        }
        (Method::GET, "/api/background-tasks") => list_tasks(&query, &headers),
        (Method::GET, "/api/background-tasks/stream") => {
            super::original::proxy(State(original), request).await
        }
        (Method::GET, task_path) if task_path.starts_with("/api/background-tasks/") => {
            get_task(&headers)
        }
        (Method::POST, task_path)
            if task_path.starts_with("/api/background-tasks/")
                && task_path.ends_with("/resume") =>
        {
            resume_task(request).await
        }
        _ => super::original::proxy(State(original), request).await,
    }
}

fn query_values(query: &str) -> HashMap<String, String> {
    form_urlencoded::parse(query.as_bytes())
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect()
}

fn invalid_query(field: &str, message: &str) -> Value {
    json!({
        "error": "Invalid query parameters",
        "issues": [{"field": field, "message": message}]
    })
}

fn parse_date(value: Option<&String>, field: &'static str) -> Result<(), Value> {
    let Some(value) = value else {
        return Ok(());
    };
    if DateTime::parse_from_rfc3339(value).is_ok()
        || NaiveDate::parse_from_str(value, "%Y-%m-%d").is_ok()
    {
        Ok(())
    } else {
        Err(invalid_query(
            field,
            "Invalid input: expected date, received Date",
        ))
    }
}

fn parse_page(value: Option<&String>, field: &'static str) -> Result<(), Value> {
    let Some(value) = value else {
        return Ok(());
    };
    let number = if value.trim().is_empty() {
        Some(0.0)
    } else {
        value.trim().parse::<f64>().ok()
    };
    match number {
        None => Err(invalid_query(
            field,
            "Invalid input: expected number, received NaN",
        )),
        Some(number) if !number.is_finite() => Err(invalid_query(
            field,
            "Invalid input: expected number, received number",
        )),
        Some(number) if number < 0.0 => {
            Err(invalid_query(field, "Too small: expected number to be >=0"))
        }
        Some(number) if number.fract() != 0.0 => Err(invalid_query(
            field,
            "Invalid input: expected integer, received number",
        )),
        Some(_) => Ok(()),
    }
}

fn validate_task_query(query: &str) -> Result<(), Value> {
    let values = query_values(query);
    if let Some(status) = values.get("status")
        && ![
            "pending",
            "running",
            "suspended",
            "completed",
            "failed",
            "cancelled",
            "timed_out",
        ]
        .contains(&status.as_str())
    {
        return Err(invalid_query("status", "Invalid input"));
    }
    parse_date(values.get("fromDate"), "fromDate")?;
    parse_date(values.get("toDate"), "toDate")?;
    let valid_date_column = |field: &str| {
        values.get(field).is_none_or(|value| {
            ["createdAt", "startedAt", "suspendedAt", "completedAt"].contains(&value.as_str())
        })
    };
    if !valid_date_column("dateFilterBy") {
        return Err(invalid_query("dateFilterBy", "Invalid input"));
    }
    if !valid_date_column("orderBy") {
        return Err(invalid_query("orderBy", "Invalid input"));
    }
    if values
        .get("orderDirection")
        .is_some_and(|value| value != "asc" && value != "desc")
    {
        return Err(invalid_query("orderDirection", "Invalid input"));
    }
    parse_page(values.get("page"), "page")?;
    parse_page(values.get("perPage"), "perPage")
}

// Scarlett registers no task-capable agent/workflow; without a manager the installed handler
// returns an empty list and 404s for get/resume (background-tasks-B9YLamYP.js:147-175, 190-195).
fn list_tasks(query: &str, headers: &axum::http::HeaderMap) -> Response {
    match validate_task_query(query) {
        Ok(()) => native_json(StatusCode::OK, json!({"tasks": [], "total": 0}), headers),
        Err(error) => native_json(StatusCode::BAD_REQUEST, error, headers),
    }
}

fn get_task(headers: &axum::http::HeaderMap) -> Response {
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error": "Background task not found"}),
        headers,
    )
}

async fn resume_task(request: axum::extract::Request) -> Response {
    let headers = request.headers().clone();
    let json_content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("application/json"));
    let body = to_bytes(request.into_body(), 1024 * 1024).await.ok();
    let body = body
        .filter(|_| json_content_type)
        .and_then(|body| serde_json::from_slice::<Value>(&body).ok());
    let Some(body) = body.filter(Value::is_object) else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({
                "error": "Invalid request body",
                "issues": [{"field": "root", "message": "Invalid input: expected object, received undefined"}]
            }),
            &headers,
        );
    };
    if body.get("resumeData").is_none() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({
                "error": "Invalid request body",
                "issues": [{"field": "resumeData", "message": "Invalid input: expected nonoptional, received undefined"}]
            }),
            &headers,
        );
    }
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error": "Background task not found"}),
        &headers,
    )
}
