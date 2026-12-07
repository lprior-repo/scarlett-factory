//! The HTTP seam and the GraphQL POST/error mapping. Port of
//! `linearFetchTransport` / `run` in `graphql.js`. Concrete HTTP clients are
//! supplied by the caller through [`LinearHttp`]; this crate performs no I/O.

use serde_json::Value;

use crate::error::LinearError;

pub const GRAPHQL_URL: &str = "https://api.linear.app/graphql";
pub const TOKEN_URL: &str = "https://api.linear.app/oauth/token";

/// Request body: JSON for GraphQL, `application/x-www-form-urlencoded` for OAuth.
#[derive(Debug, Clone, PartialEq)]
pub enum HttpBody {
    Json(Value),
    Form(Vec<(String, String)>),
}

/// One outbound POST.
#[derive(Debug, Clone, PartialEq)]
pub struct HttpRequest {
    pub url: &'static str,
    pub headers: Vec<(&'static str, String)>,
    pub body: HttpBody,
}

/// A received response; `retry_after` is the raw `retry-after` header value.
#[derive(Debug, Clone, PartialEq)]
pub struct HttpResponse {
    pub status: u16,
    pub retry_after: Option<String>,
    pub body: String,
}

/// Performs one POST. Implementations own timeouts (the JS used 15 s for
/// GraphQL and 10 s for token requests) and transport failures.
pub trait LinearHttp {
    fn post(&self, request: &HttpRequest) -> Result<HttpResponse, LinearError>;
}

/// `POST {query, variables}` to the GraphQL endpoint with a bearer token and
/// return the parsed response body (`data` and/or `errors`).
pub fn graphql_post(
    http: &dyn LinearHttp,
    access_token: &str,
    query: &str,
    variables: Value,
) -> Result<Value, LinearError> {
    let request = HttpRequest {
        url: GRAPHQL_URL,
        headers: vec![
            ("content-type", "application/json".to_owned()),
            ("authorization", format!("Bearer {access_token}")),
        ],
        body: HttpBody::Json(serde_json::json!({ "query": query, "variables": variables })),
    };
    let response = http.post(&request)?;
    if !(200..300).contains(&response.status) {
        let errors = serde_json::from_str::<Value>(&response.body)
            .ok()
            .and_then(|body| body.get("errors").cloned());
        let detail = first_error(&errors)
            .and_then(|e| e.get("message"))
            .and_then(Value::as_str);
        let message = match detail.filter(|d| !d.is_empty()) {
            Some(d) => format!("Linear API request failed ({}): {d}", response.status),
            None => format!("Linear API request failed ({})", response.status),
        };
        return Err(LinearError::Graphql {
            message,
            status: Some(response.status),
            code: error_code(&errors),
            retry_after_seconds: retry_after_seconds(response.retry_after.as_deref()),
            path: None,
        });
    }
    serde_json::from_str::<Value>(&response.body).map_err(|e| LinearError::Transport(e.to_string()))
}

/// Run a query and return its `data` value. Mirrors `run` in `graphql.js`:
/// a non-empty `errors` array fails, and a missing or falsy `data` fails.
pub fn run(
    http: &dyn LinearHttp,
    access_token: &str,
    query: &str,
    variables: Value,
) -> Result<Value, LinearError> {
    let mut body = graphql_post(http, access_token, query, variables)?;
    if let Some(list) = body
        .get("errors")
        .and_then(Value::as_array)
        .filter(|l| !l.is_empty())
    {
        let message = list
            .first()
            .and_then(|e| e.get("message"))
            .and_then(Value::as_str)
            .unwrap_or("unknown error");
        return Err(LinearError::Graphql {
            message: format!("Linear API error: {message}"),
            status: None,
            code: error_code(&body.get("errors").cloned()),
            retry_after_seconds: None,
            path: error_path(&body.get("errors").cloned()),
        });
    }
    match body.get_mut("data").map(Value::take) {
        Some(data) if truthy(&data) => Ok(data),
        _ => Err(LinearError::NoData),
    }
}

/// JS truthiness for the JSON values the API returns.
pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn first_error(errors: &Option<Value>) -> Option<&Value> {
    errors
        .as_ref()
        .and_then(Value::as_array)
        .and_then(|list| list.first())
}

fn error_code(errors: &Option<Value>) -> Option<String> {
    first_error(errors)
        .and_then(|e| e.get("extensions"))
        .and_then(|x| x.get("code"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// `errors[0].path` when every segment is a string or a number.
fn error_path(errors: &Option<Value>) -> Option<Vec<Value>> {
    let path = first_error(errors)?.get("path")?.as_array()?;
    path.iter()
        .all(|part| part.is_string() || part.is_number())
        .then(|| path.clone())
}

/// Node's `Number(header)` followed by the `> 0` and finite checks.
fn retry_after_seconds(header: Option<&str>) -> Option<f64> {
    let value = header?.trim();
    let number = node_number(value)?;
    (number.is_finite() && number > 0.0).then_some(number)
}

/// `Number(string)`: empty is 0, `0x`/`0o`/`0b` prefixes are integers, and
/// anything else must be a decimal literal.
fn node_number(value: &str) -> Option<f64> {
    if value.is_empty() {
        return Some(0.0);
    }
    let radix = match value.get(..2) {
        Some("0x" | "0X") => Some(16),
        Some("0o" | "0O") => Some(8),
        Some("0b" | "0B") => Some(2),
        _ => None,
    };
    match radix {
        Some(radix) => i64::from_str_radix(&value[2..], radix)
            .ok()
            .map(|n| n as f64),
        None => value.parse::<f64>().ok(),
    }
}
