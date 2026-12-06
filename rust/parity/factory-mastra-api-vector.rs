//! Native parity for vector routes when Factory has not registered a Mastra vector store.
//!
//! `MastraFactory.prepare()` keeps `config.vector` in agent config (factory.js:452-465,
//! 1294-1297) and returns only `prepared.mastraArgs`, studio, workers, and workflows
//! (factory.js:1821-1828); it never sets Mastra's `vectors`. Thus the shipped server's
//! getVector/list/describe handlers return the observed missing-store behavior
//! (server vector-Bz-glead.js:25-29,76-94). `/api/vectors` consequently serializes an empty
//! registry (same source:105-117). Error handling comes from server handlers/error.js:104-174.
//!
//! POST bodies go through the zod schemas first (vectors-CadLydEJ.js:4-25), so every schema
//! issue is reported before the handler's own checks (vector-Bz-glead.js:33,46,64) and before
//! the store lookup.

use axum::{
    body::to_bytes,
    extract::{Path, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode},
    response::Response,
};
use serde_json::{Value, json};

use super::{Original, factory_catalog_routes, local_auth_host, native_json, original};

pub(super) async fn indexes(
    State(original_state): State<Original>,
    Path(vector_name): Path<String>,
    request: Request,
) -> Response {
    if !local_auth_host(&request) {
        return original::proxy(State(original_state), request).await;
    }
    if !factory_catalog_routes::local_origin(request.headers()) {
        return cors_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            request.headers(),
        );
    }
    vector_missing(&vector_name, request.headers())
}

pub(super) async fn describe(
    State(original_state): State<Original>,
    Path((vector_name, _index_name)): Path<(String, String)>,
    request: Request,
) -> Response {
    if !local_auth_host(&request) {
        return original::proxy(State(original_state), request).await;
    }
    if !factory_catalog_routes::local_origin(request.headers()) {
        return cors_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            request.headers(),
        );
    }
    vector_missing(&vector_name, request.headers())
}

pub(super) async fn vectors(State(original_state): State<Original>, request: Request) -> Response {
    if !local_auth_host(&request) {
        return original::proxy(State(original_state), request).await;
    }
    if !factory_catalog_routes::local_origin(request.headers()) {
        return cors_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            request.headers(),
        );
    }
    cors_json(StatusCode::OK, json!({"vectors":[]}), request.headers())
}

fn vector_missing(name: &str, headers: &HeaderMap) -> Response {
    cors_json(
        StatusCode::NOT_FOUND,
        json!({"error":format!("Vector with name {name} not found")}),
        headers,
    )
}

fn cors_json(status: StatusCode, body: Value, headers: &HeaderMap) -> Response {
    let mut response = native_json(status, body, headers);
    response.headers_mut().insert(
        "access-control-expose-headers",
        HeaderValue::from_static("Content-Length,X-Requested-With,WWW-Authenticate"),
    );
    response
        .headers_mut()
        .insert("vary", HeaderValue::from_static("Origin"));
    response
}

#[derive(Clone, Copy)]
enum BodyRoute {
    Upsert,
    CreateIndex,
    Query,
}

/// Zod shape subset used by the three POST schemas (vectors-CadLydEJ.js:4-25).
#[derive(Clone, Copy)]
enum Want {
    Object,
    Str,
    Num,
    Bool,
    Record,
    Array(&'static Want),
    Options(&'static [&'static str]),
}

const NUM_VECTOR: Want = Want::Array(&Want::Num);
const METRICS: &[&str] = &["cosine", "euclidean", "dotproduct"];

/// (field, shape, optional) in schema declaration order (zod reports issues in that order).
const UPSERT_FIELDS: &[(&str, Want, bool)] = &[
    ("indexName", Want::Str, false),
    ("vectors", Want::Array(&NUM_VECTOR), false),
    ("metadata", Want::Array(&Want::Record), true),
    ("ids", Want::Array(&Want::Str), true),
];
const CREATE_INDEX_FIELDS: &[(&str, Want, bool)] = &[
    ("indexName", Want::Str, false),
    ("dimension", Want::Num, false),
    ("metric", Want::Options(METRICS), true),
];
const QUERY_FIELDS: &[(&str, Want, bool)] = &[
    ("indexName", Want::Str, false),
    ("queryVector", Want::Array(&Want::Num), false),
    ("topK", Want::Num, true),
    ("filter", Want::Record, true),
    ("includeVector", Want::Bool, true),
];

impl BodyRoute {
    fn from_path(path: &str) -> Self {
        if path.ends_with("/upsert") {
            Self::Upsert
        } else if path.ends_with("/create-index") {
            Self::CreateIndex
        } else {
            Self::Query
        }
    }

    fn fields(self) -> &'static [(&'static str, Want, bool)] {
        match self {
            Self::Upsert => UPSERT_FIELDS,
            Self::CreateIndex => CREATE_INDEX_FIELDS,
            Self::Query => QUERY_FIELDS,
        }
    }

    /// Handler-level guard after schema success (vector-Bz-glead.js:33,46,64).
    fn handler_error(self, body: &Value) -> Option<&'static str> {
        let index_empty = body["indexName"].as_str().is_some_and(str::is_empty);
        match self {
            Self::Upsert => index_empty
                .then_some("Invalid request index. indexName and vectors array are required."),
            Self::CreateIndex => (index_empty
                || body["dimension"]
                    .as_f64()
                    .is_some_and(|dimension| dimension <= 0.0))
            .then_some(
                "Invalid request index, indexName and positive dimension number are required.",
            ),
            Self::Query => index_empty
                .then_some("Invalid request query. indexName and queryVector array are required."),
        }
    }
}

struct Issue {
    field: String,
    message: String,
}

fn received(value: Option<&Value>) -> &'static str {
    match value {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    }
}

fn mismatch(want: Want, received: &str) -> String {
    let expected = match want {
        Want::Object => "object",
        Want::Str => "string",
        Want::Num => "number",
        Want::Bool => "boolean",
        Want::Record => "record",
        Want::Array(_) => "array",
        Want::Options(options) => {
            let listed = options
                .iter()
                .map(|option| format!("\"{option}\""))
                .collect::<Vec<_>>()
                .join("|");
            return format!("Invalid option: expected one of {listed}");
        }
    };
    format!("Invalid input: expected {expected}, received {received}")
}

fn matches_shape(want: Want, value: &Value) -> bool {
    match want {
        Want::Object | Want::Record => value.is_object(),
        Want::Str => value.is_string(),
        Want::Num => value.is_number(),
        Want::Bool => value.is_boolean(),
        Want::Array(_) => value.is_array(),
        Want::Options(options) => value.as_str().is_some_and(|text| options.contains(&text)),
    }
}

fn check_value(field: &str, value: &Value, want: Want, issues: &mut Vec<Issue>) {
    match (want, value.as_array()) {
        (Want::Array(item), Some(elements)) => {
            for (index, element) in elements.iter().enumerate() {
                check_value(&format!("{field}.{index}"), element, *item, issues);
            }
        }
        _ if matches_shape(want, value) => {}
        _ => issues.push(Issue {
            field: field.to_owned(),
            message: mismatch(want, received(Some(value))),
        }),
    }
}

fn body_issues(route: BodyRoute, body: Option<&Value>) -> Vec<Issue> {
    let mut issues = Vec::new();
    let Some(object) = body.and_then(Value::as_object) else {
        issues.push(Issue {
            field: "root".to_owned(),
            message: mismatch(Want::Object, received(body)),
        });
        return issues;
    };
    for &(field, want, optional) in route.fields() {
        match object.get(field) {
            Some(value) => check_value(field, value, want, &mut issues),
            None if !optional => issues.push(Issue {
                field: field.to_owned(),
                message: mismatch(want, "undefined"),
            }),
            None => {}
        }
    }
    issues
}

pub(super) async fn no_vector_post(
    State(original_state): State<Original>,
    Path(vector_name): Path<String>,
    request: Request,
) -> Response {
    if !local_auth_host(&request) {
        return original::proxy(State(original_state), request).await;
    }
    if !factory_catalog_routes::local_origin(request.headers()) {
        return cors_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            request.headers(),
        );
    }
    if *request.method() != Method::POST {
        return vector_missing(&vector_name, request.headers());
    }
    let route = BodyRoute::from_path(request.uri().path());
    let (parts, body) = request.into_parts();
    let bytes = match to_bytes(body, 4_718_592).await {
        Ok(bytes) => bytes,
        Err(_) => return invalid_json_body(&parts.headers),
    };
    let parsed = if bytes.is_empty() {
        None
    } else {
        match serde_json::from_slice::<Value>(&bytes) {
            Ok(value) => Some(value),
            Err(_) => return invalid_json_body(&parts.headers),
        }
    };
    let issues = body_issues(route, parsed.as_ref());
    if !issues.is_empty() {
        let issues: Vec<Value> = issues
            .into_iter()
            .map(|issue| json!({"field": issue.field, "message": issue.message}))
            .collect();
        return cors_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":issues}),
            &parts.headers,
        );
    }
    let Some(body) = parsed else {
        return vector_missing(&vector_name, &parts.headers);
    };
    if let Some(message) = route.handler_error(&body) {
        return cors_json(
            StatusCode::BAD_REQUEST,
            json!({"error":message}),
            &parts.headers,
        );
    }
    vector_missing(&vector_name, &parts.headers)
}

fn invalid_json_body(headers: &HeaderMap) -> Response {
    cors_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Invalid request body","issues":[{"field":"body","message":"Expected property name or '}' in JSON at position 1 (line 1 column 2)"}]}),
        headers,
    )
}
