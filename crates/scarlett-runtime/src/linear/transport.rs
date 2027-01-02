use serde_json::Value;

use crate::linear::error::LinearError;

pub const GRAPHQL_URL: &str = "https://api.linear.app/graphql";
pub const TOKEN_URL: &str = "https://api.linear.app/oauth/token";

#[derive(Debug, Clone, PartialEq)]
pub enum HttpBody {
    Json(Value),
    Form(Vec<(String, String)>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct HttpRequest {
    pub url: &'static str,
    pub headers: Vec<(&'static str, String)>,
    pub body: HttpBody,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HttpResponse {
    pub status: u16,
    pub retry_after: Option<String>,
    pub body: String,
}

pub trait LinearHttp {
    fn post(&self, request: &HttpRequest) -> Result<HttpResponse, LinearError>;
}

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
        let body = match serde_json::from_str::<Value>(&response.body) {
            Ok(body) => body,
            Err(_) => Value::Null,
        };
        let errors = body.get("errors");
        let detail = first_error(errors)
            .and_then(|e| e.get("message"))
            .and_then(Value::as_str);
        let message = match detail.filter(|d| !d.is_empty()) {
            Some(d) => format!("Linear API request failed ({}): {d}", response.status),
            None => format!("Linear API request failed ({})", response.status),
        };
        return Err(LinearError::Graphql {
            message,
            status: Some(response.status),
            code: error_code(errors),
            retry_after_seconds: retry_after_seconds(response.retry_after.as_deref()),
            path: None,
        });
    }
    serde_json::from_str::<Value>(&response.body).map_err(|e| LinearError::Transport(e.to_string()))
}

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
            .and_then(Value::as_str);
        let message = match message {
            Some(message) => message,
            None => "unknown error",
        };
        return Err(LinearError::Graphql {
            message: format!("Linear API error: {message}"),
            status: None,
            code: error_code(body.get("errors")),
            retry_after_seconds: None,
            path: error_path(body.get("errors")),
        });
    }
    match body.get_mut("data").map(Value::take) {
        Some(data) if data.is_object() => Ok(data),
        _ => Err(LinearError::NoData),
    }
}

fn first_error(errors: Option<&Value>) -> Option<&Value> {
    errors
        .and_then(Value::as_array)
        .and_then(|list| list.first())
}

fn error_code(errors: Option<&Value>) -> Option<String> {
    first_error(errors)
        .and_then(|e| e.get("extensions"))
        .and_then(|x| x.get("code"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn error_path(errors: Option<&Value>) -> Option<Vec<Value>> {
    let path = first_error(errors)?.get("path")?.as_array()?;
    path.iter()
        .all(|part| part.is_string() || part.is_number())
        .then(|| path.clone())
}

fn retry_after_seconds(header: Option<&str>) -> Option<f64> {
    let value = header?.trim();
    let number = node_number(value)?;
    (number.is_finite() && number > 0.0).then_some(number)
}

fn integer_to_float(number: i64) -> Option<f64> {
    let high = match i32::try_from(number >> 32) {
        Ok(high) => high,
        Err(_) => return None,
    };
    let low = match u32::try_from(number & 0xffff_ffff) {
        Ok(low) => low,
        Err(_) => return None,
    };
    Some(f64::from(high) * 4_294_967_296.0 + f64::from(low))
}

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
        Some(radix) => match value.get(2..) {
            Some(digits) => match i64::from_str_radix(digits, radix) {
                Ok(number) => integer_to_float(number),
                Err(_) => None,
            },
            None => None,
        },
        None => match value.parse::<f64>() {
            Ok(number) => Some(number),
            Err(_) => None,
        },
    }
}
