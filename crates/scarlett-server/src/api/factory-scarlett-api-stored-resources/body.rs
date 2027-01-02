use axum::{
    body::{Body, to_bytes},
    extract::Request,
};
use scarlett_core::contracts::v8_json_diagnostic::json_parse_error;
use serde_json::Value;

use super::problem::Problem;
use super::validate::{Issue, NUL_REFUSED, contains_nul};

pub(super) const BODY_LIMIT: usize = 4_718_592;

pub(super) async fn read(request: Request) -> Result<Option<Value>, Problem> {
    read_body(request.into_body()).await
}

async fn read_body(body: Body) -> Result<Option<Value>, Problem> {
    let bytes = to_bytes(body, BODY_LIMIT)
        .await
        .map_err(|_| Problem::TooLarge)?;
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(None);
    }
    let value = serde_json::from_slice(&bytes).map_err(|error| {
        let text = String::from_utf8_lossy(&bytes);
        Problem::Malformed(json_parse_error(&text).unwrap_or_else(|| error.to_string()))
    })?;
    if contains_nul(&value) {
        return Err(Problem::Body(vec![Issue::new("", NUL_REFUSED)]));
    }
    Ok(Some(value))
}
