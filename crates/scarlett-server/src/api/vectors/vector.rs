use axum::{
    body::to_bytes,
    extract::{Extension, Path, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode},
    response::Response,
};
use serde_json::{Value, json};

use super::{
    Original, ProjectReads,
    vector_pg::{VectorPgError, VectorPgStore},
    native_json, native_raw_json,
};

struct ProjectResolution {
    status: StatusCode,
    message: &'static str,
    code: Option<&'static str>,
}

impl ProjectResolution {
    fn required() -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message: "Project is required: send the X-Scarlett-Project header.",
            code: Some("project_required"),
        }
    }

    fn not_found() -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            message: "Project not found",
            code: None,
        }
    }

    fn lookup_failed() -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: "Project lookup failed",
            code: Some("project_lookup_failed"),
        }
    }
}

async fn resolve_project(
    projects: &ProjectReads,
    headers: &HeaderMap,
) -> Result<uuid::Uuid, ProjectResolution> {
    let mut values = headers.get_all("x-scarlett-project").iter();
    let requested = values.next();
    if values.next().is_some() {
        return Err(ProjectResolution {
            status: StatusCode::BAD_REQUEST,
            message: "X-Scarlett-Project must be sent at most once",
            code: Some("project_required"),
        });
    }
    let id = match requested {
        Some(value) => value
            .to_str()
            .ok()
            .and_then(|value| uuid::Uuid::parse_str(value).ok())
            .ok_or_else(ProjectResolution::not_found)?,
        None => return Err(ProjectResolution::required()),
    };
    let exists = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM projects WHERE org_id = 'local' AND id = $1)",
    )
    .bind(id)
    .fetch_one(&projects.pool)
    .await
    .map_err(|_| ProjectResolution::lookup_failed())?;
    if !exists {
        return Err(ProjectResolution::not_found());
    }
    Ok(id)
}

fn project_error(error: ProjectResolution, headers: &HeaderMap) -> Response {
    let mut body = json!({"error":error.message});
    if let Some(code) = error.code {
        body["code"] = json!(code);
    }
    cors_json(error.status, body, headers)
}

async fn project_store(
    projects: &ProjectReads,
    vector_name: &str,
    headers: &HeaderMap,
) -> Result<VectorPgStore, Response> {
    let Some(store) = projects
        .vector_store
        .as_ref()
        .filter(|store| store.config().store_name == vector_name)
    else {
        return Err(vector_missing(vector_name, headers));
    };
    let project = resolve_project(projects, headers)
        .await
        .map_err(|error| project_error(error, headers))?;
    store
        .project(project)
        .map_err(|error| store_error(error, headers))
}

fn native_error(status: u16, message: String, headers: &HeaderMap) -> Response {
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    cors_json(status, json!({"error": message}), headers)
}

fn store_error(error: VectorPgError, headers: &HeaderMap) -> Response {
    native_error(error.status, error.message, headers)
}

async fn dispatch_store(
    store: &VectorPgStore,
    route: BodyRoute,
    body: &Value,
    headers: &HeaderMap,
    scope: &crate::units::contract::agent_api::stored_scope::StoredScope,
    judge: &crate::units::stored_judge_runtime::StoredJudgeConfig,
) -> Response {
    let result = match route {
        BodyRoute::CreateIndex => store.create_index(body).await,
        BodyRoute::Upsert => store.upsert(body).await,
        BodyRoute::Query => {
            return match store.query_scoped(body, scope, judge).await {
                Ok(body) => expose_vector_headers(native_raw_json(StatusCode::OK, body, headers)),
                Err(error) => store_error(error, headers),
            };
        }
    };
    match result {
        Ok(value) => cors_json(StatusCode::OK, value, headers),
        Err(error) => store_error(error, headers),
    }
}

async fn store_list(store: &VectorPgStore, headers: &HeaderMap) -> Response {
    match store.list_indexes().await {
        Ok(value) => cors_json(StatusCode::OK, value, headers),
        Err(error) => store_error(error, headers),
    }
}

pub(super) async fn indexes(
    State(_original_state): State<Original>,
    Extension(projects): Extension<ProjectReads>,
    Path(vector_name): Path<String>,
    request: Request,
) -> Response {
    match project_store(&projects, &vector_name, request.headers()).await {
        Ok(store) => store_list(&store, request.headers()).await,
        Err(response) => response,
    }
}

pub(super) async fn describe(
    State(_original_state): State<Original>,
    Extension(projects): Extension<ProjectReads>,
    Path((vector_name, index_name)): Path<(String, String)>,
    request: Request,
) -> Response {
    let headers = request.headers();
    let store = match project_store(&projects, &vector_name, headers).await {
        Ok(store) => store,
        Err(response) => return response,
    };
    match store.describe_index(&index_name).await {
        Ok(value) => cors_json(StatusCode::OK, value, headers),
        Err(error) => store_error(error, headers),
    }
}

pub(super) async fn delete_index(
    Extension(projects): Extension<ProjectReads>,
    Path((vector_name, index_name)): Path<(String, String)>,
    request: Request,
) -> Response {
    let headers = request.headers();
    if index_name.is_empty() {
        return cors_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Index name is required"}),
            headers,
        );
    }
    let store = match project_store(&projects, &vector_name, headers).await {
        Ok(store) => store,
        Err(response) => return response,
    };
    store.set_namespace(headers.get("x-vector-namespace").and_then(|v| v.to_str().ok()).map(str::to_owned));
    match store.delete_index(&index_name).await {
        Ok(value) => cors_json(StatusCode::OK, value, headers),
        Err(error) => store_error(error, headers),
    }
}

pub(super) async fn vectors(
    State(_original_state): State<Original>,
    Extension(projects): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let body = match projects.vector_store.as_ref() {
        Some(store) => store.list_vectors(),
        None => json!({"vectors":[]}),
    };
    cors_json(StatusCode::OK, body, request.headers())
}

fn vector_missing(name: &str, headers: &HeaderMap) -> Response {
    cors_json(
        StatusCode::NOT_FOUND,
        json!({"error":format!("Vector with name {name} not found")}),
        headers,
    )
}

fn cors_json(status: StatusCode, body: Value, headers: &HeaderMap) -> Response {
    expose_vector_headers(native_json(status, body, headers))
}

fn expose_vector_headers(mut response: Response) -> Response {
    response.headers_mut().insert(
        "access-control-expose-headers",
        HeaderValue::from_static("Content-Length,X-Requested-With,WWW-Authenticate"),
    );
    response
        .headers_mut()
        .insert("vary", HeaderValue::from_static("Origin"));
    response
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BodyRoute {
    Upsert,
    CreateIndex,
    Query,
}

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
    ("graph", Want::Record, true),
    ("rerank", Want::Record, true),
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

    fn handler_error(self, body: &Value) -> Option<&'static str> {
        let index_empty = body["indexName"].as_str().is_some_and(str::is_empty);
        match self {
            Self::Upsert => (index_empty
                || body["vectors"].as_array().is_none_or(|vectors| vectors.is_empty()))
            .then_some("Invalid request index. indexName and vectors array are required."),
            Self::CreateIndex => (index_empty
                || body["dimension"].as_i64().is_none_or(|dimension| dimension <= 0))
            .then_some(
                "Invalid request index, indexName and positive dimension number are required.",
            ),
            Self::Query => (index_empty
                || body["queryVector"].as_array().is_none_or(|vector| vector.is_empty()))
            .then_some("Invalid request query. indexName and queryVector array are required."),
        }
    }
}

struct Issue {
    field: String,
    message: String,
}

use scarlett_core::domain::js_text::json_type as received;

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

pub(super) async fn vector_post(
    State(_original_state): State<Original>,
    Extension(projects): Extension<ProjectReads>,
    Path(vector_name): Path<String>,
    request: Request,
) -> Response {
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
    if route == BodyRoute::Upsert || route == BodyRoute::Query {
        let array = if route == BodyRoute::Upsert {
            body["vectors"].as_array()
        } else {
            body["queryVector"].as_array()
        };
        if let Some(array) = array {
            let finite = array.iter().all(|value| {
                value.as_array().is_some_and(|row| {
                    row.iter().all(|number| number.as_f64().is_some_and(f64::is_finite))
                })
            });
            if !finite {
                return cors_json(
                    StatusCode::BAD_REQUEST,
                    json!({"error":"Invalid request body","issues":[{"field":"vectors","message":"Invalid input: expected finite numbers"}]}),
                    &parts.headers,
                );
            }
        }
    }
    if let Some(message) = route.handler_error(&body) {
        return cors_json(
            StatusCode::BAD_REQUEST,
            json!({"error":message}),
            &parts.headers,
        );
    }
    let store = match project_store(&projects, &vector_name, &parts.headers).await {
        Ok(store) => store,
        Err(response) => return response,
    };
    let project = match resolve_project(&projects, &parts.headers).await {
        Ok(project) => project,
        Err(error) => return project_error(error, &parts.headers),
    };
    let scope = crate::units::contract::agent_api::stored_scope::StoredScope::new("local", project, "local");
    let judge = parts.extensions.get::<crate::units::stored_judge_runtime::StoredJudgeConfig>().cloned().unwrap_or_default();
    dispatch_store(&store, route, &body, &parts.headers, &scope, &judge).await
}

fn invalid_json_body(headers: &HeaderMap) -> Response {
    cors_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Invalid request body","issues":[{"field":"body","message":"Expected property name or '}' in JSON at position 1 (line 1 column 2)"}]}),
        headers,
    )
}
