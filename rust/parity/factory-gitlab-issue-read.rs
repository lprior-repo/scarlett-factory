//! Native direct GitLab issue read with local intake-routing checks.

use axum::Extension;
use axum::extract::{Request, State};
use axum::http::{Method, StatusCode};
use axum::response::Response;
use mastra_contracts::gitlab_api_issue_normalization::normalize_issue;
use mastra_contracts::gitlab_reference::{
    SourceReference, decode_issue_reference, encode_canonical_source_id, encode_source_id,
    normalize_gitlab_host,
};
use serde_json::{Value, json};
use sqlx::PgPool;

use super::super::{
    Original, ProjectReads, factory_intake_config, factory_js_text, factory_request_gate, original,
};
use super::result::{StatusResponse, fetch_failure};
use super::{
    LoopbackGitLab, auth_failure, error, issue_result, local_project_id, owns_project,
    path_segment, respond, store_failure,
};

const LOCAL: &str = "local";
const GITLAB: &str = "gitlab";

pub(in crate::units) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let Some(gitlab) = storage
        .gitlab
        .as_ref()
        .filter(|_| request.method() == Method::GET || request.method() == Method::HEAD)
    else {
        return original::proxy(State(original), request).await;
    };
    let Some(raw_issue_id) = request.uri().path().strip_prefix("/web/gitlab/issues/") else {
        return factory_request_gate::not_found(&request);
    };
    let issue_id = path_segment(raw_issue_id);
    let Some(factory_project_id) = local_project_id(&request) else {
        return respond(
            error(StatusCode::BAD_REQUEST, "invalid_factory_project_id"),
            request.headers(),
        );
    };
    match owns_project(&storage.pool, factory_project_id.as_ref()).await {
        Ok(true) => {}
        Ok(false) => {
            return respond(
                error(StatusCode::NOT_FOUND, "factory_project_not_found"),
                request.headers(),
            );
        }
        Err(store_error) => {
            return respond(
                store_failure("GitLab issue project lookup", &store_error),
                request.headers(),
            );
        }
    }
    let Some(reference) =
        decode_issue_reference(issue_id.trim_matches(factory_js_text::is_whitespace))
    else {
        return respond(
            error(StatusCode::BAD_REQUEST, "invalid_gitlab_issue_id"),
            request.headers(),
        );
    };
    let Some(source_id) = source_id(&reference.source) else {
        return respond(
            error(StatusCode::BAD_REQUEST, "invalid_gitlab_issue_id"),
            request.headers(),
        );
    };
    match routed(&storage.pool, &factory_project_id, &source_id).await {
        Ok(true) => {}
        Ok(false) => {
            return respond(
                error(StatusCode::NOT_FOUND, "gitlab_issue_not_routed"),
                request.headers(),
            );
        }
        Err(store_error) => {
            return respond(
                store_failure("GitLab issue route store lookup", &store_error),
                request.headers(),
            );
        }
    }
    if let Err(message) = check_direct_reference(gitlab, &reference.source) {
        return respond(auth_failure(message), request.headers());
    }
    let result = read_issue(gitlab, &reference.source, reference.issue_iid).await;
    match result {
        Ok(Some(issue)) => respond_issue(issue, request.headers()),
        Ok(None) => respond(
            error(StatusCode::NOT_FOUND, "gitlab_issue_not_found"),
            request.headers(),
        ),
        Err(mapped) => respond(mapped, request.headers()),
    }
}

fn source_id(source: &SourceReference) -> Option<String> {
    if source.has_host() {
        return Some(encode_canonical_source_id(
            source.host.as_deref()?,
            &source.project_id,
        ));
    }
    let connection_id = source.connection_id.as_deref()?;
    let project_path = source.project_path.as_deref()?;
    encode_source_id(&json!({
        "connectionId": connection_id,
        "projectId": source.project_id,
        "projectPath": project_path,
    }))
    .ok()
}

fn check_direct_reference(
    gitlab: &LoopbackGitLab,
    source: &SourceReference,
) -> Result<(), &'static str> {
    if let Some(connection_id) = source.connection_id.as_deref().filter(|id| !id.is_empty()) {
        return if connection_id == "direct" {
            Ok(())
        } else {
            Err("GitLab connection is unavailable.")
        };
    }
    if source
        .host
        .as_deref()
        .is_none_or(|host| host.is_empty() || normalize_gitlab_host(host) == gitlab.endpoint_host)
    {
        Ok(())
    } else {
        Err("No active GitLab connection can access this source.")
    }
}

async fn routed(
    pool: &PgPool,
    factory_project_id: &str,
    source_id: &str,
) -> Result<bool, sqlx::Error> {
    let Some(config) = factory_intake_config::get_config(pool, LOCAL, &[GITLAB], true).await?
    else {
        return Ok(false);
    };
    let source_units = factory_js_text::js_units(source_id);
    let selected = config.get(GITLAB).is_some_and(|selection| {
        selection.get("enabled") == Some(&factory_js_text::JsValue::Bool(true))
            && matches!(
                selection.get("sourceIds"),
                Some(factory_js_text::JsValue::Array(ids))
                    if ids.iter().any(|id| matches!(
                        id,
                        factory_js_text::JsValue::String(units) if *units == source_units
                    ))
            )
    });
    if !selected {
        return Ok(false);
    }
    sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM intake_source_subscriptions WHERE org_id = $1 AND integration_id = $2 AND source_id = $3 AND factory_project_id::text = $4)",
    )
    .bind(LOCAL)
    .bind(GITLAB)
    .bind(source_id)
    .bind(factory_project_id)
    .fetch_one(pool)
    .await
}

async fn read_issue(
    gitlab: &LoopbackGitLab,
    source: &SourceReference,
    issue_iid: u64,
) -> Result<Option<Value>, StatusResponse> {
    let project_id = &source.project_id;
    let project;
    let project_path = if let Some(path) = source.project_path.as_deref() {
        Some(path)
    } else {
        project = gitlab.read_required_project(project_id, &[], &[]).await?;
        let value = project
            .as_ref()
            .filter(|value| !value.is_null())
            .ok_or_else(|| {
                fetch_failure("Cannot read properties of null (reading 'path_with_namespace')")
            })?;
        value.get("path_with_namespace").and_then(Value::as_str)
    };
    let iid = issue_iid.to_string();
    let issues = gitlab
        .read_project(
            project_id,
            &["issues"],
            &[
                ("iids[]", &iid),
                ("state", "all"),
                ("scope", "all"),
                ("with_labels_details", "true"),
            ],
        )
        .await?;
    let Some(issues) = issues else {
        return Ok(None);
    };
    let Value::Array(issues) = issues else {
        return Err(fetch_failure("(intermediate value).find is not a function"));
    };
    for raw in issues {
        if raw.is_null() {
            return Err(fetch_failure(
                "Cannot read properties of null (reading 'iid')",
            ));
        }
        if raw.get("iid").and_then(Value::as_f64) != Some(issue_iid as f64) {
            continue;
        }
        let issue = normalize_issue(raw).map_err(fetch_failure)?;
        let notes = fetch_notes(gitlab, project_id, &iid).await?;
        return issue_result::project_issue(project_path, &issue, &notes)
            .map(Some)
            .map_err(fetch_failure);
    }
    Ok(None)
}

async fn fetch_notes(
    gitlab: &LoopbackGitLab,
    project_id: &str,
    issue_iid: &str,
) -> Result<Vec<Value>, StatusResponse> {
    let mut notes = Vec::new();
    for page in 1..=20 {
        let page = page.to_string();
        let result = gitlab
            .read_required_project(
                project_id,
                &["issues", issue_iid, "notes"],
                &[
                    ("order_by", "created_at"),
                    ("sort", "asc"),
                    ("page", &page),
                    ("per_page", "100"),
                ],
            )
            .await?;
        let Some(Value::Array(notes_page)) = result else {
            return Err(fetch_failure(
                "Spread syntax requires ...iterable[Symbol.iterator] to be a function",
            ));
        };
        let short_page = notes_page.len() < 100;
        notes.extend(notes_page);
        if short_page {
            break;
        }
    }
    Ok(notes)
}

fn respond_issue(issue: Value, headers: &axum::http::HeaderMap) -> Response {
    super::respond(
        super::result::StatusResponse {
            status: StatusCode::OK,
            body: issue,
        },
        headers,
    )
}
