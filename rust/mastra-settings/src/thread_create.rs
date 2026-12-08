//! Request normalization for thread creation (`create_thread` in
//! `rust/parity/factory-mastra-api-memory.rs`). The upsert itself stays in the storage layer;
//! this module decides which resource, thread id, title and metadata the upsert receives.

use serde_json::Value;

/// Normalized input for the `mastra_threads` upsert.
#[derive(Debug, Clone, PartialEq)]
pub struct CreateThreadInput {
    pub resource_id: String,
    pub thread_id: String,
    pub title: String,
    pub metadata: Value,
}

/// The request carried no usable `resourceId` in the body or the query string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MissingResourceId;

/// `resourceId` from the body wins when it is a JSON string; otherwise the query value is used.
/// A non-string body value falls through to the query, matching `json_string(..).or_else(..)`.
pub fn normalize_create_thread(
    body: &Value,
    query_resource_id: Option<&str>,
    now_nanos: u128,
) -> Result<CreateThreadInput, MissingResourceId> {
    let resource_id = body
        .get("resourceId")
        .and_then(Value::as_str)
        .or(query_resource_id)
        .ok_or(MissingResourceId)?;
    let thread_id = match body.get("threadId").and_then(Value::as_str) {
        Some(id) => id.to_owned(),
        None => format!("memory-{now_nanos}"),
    };
    let title = body.get("title").and_then(Value::as_str).unwrap_or("");
    let metadata = body.get("metadata").cloned().unwrap_or(Value::Null);
    Ok(CreateThreadInput {
        resource_id: resource_id.to_owned(),
        thread_id,
        title: title.to_owned(),
        metadata,
    })
}
