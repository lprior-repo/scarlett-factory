use axum::{Extension, extract::{Path, Request, rejection::PathRejection}, http::StatusCode, response::Response};
use serde_json::{Value, json};
use super::{ProjectReads, native_json};
use scarlett_runtime::cli::verify::permitted_steps;

pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<(String, String)>, PathRejection>,
    request: Request,
) -> Response {
    let Ok(Path((project, card))) = path else {
        return native_json(StatusCode::NOT_FOUND, json!({"error":"Work item not found"}), request.headers());
    };
    let auth = super::request_auth::resolve_request_auth(&request);
    let (parts, _) = request.into_parts();
    let principal = parts.extensions.get::<super::contract::ApiPrincipal>();
    let scope = match super::manual_run_preflight::caller_scope(&storage.pool, auth, principal, &project).await {
        Ok(scope) => scope,
        Err(status) => return native_json(status, json!({"error":"Project not found"}), &parts.headers),
    };
    let load = load(&storage.pool, scope.org_id(), scope.project_key(), &card);
    let (status, data) = match tokio::time::timeout(std::time::Duration::from_secs(5), load).await {
        Ok(Ok(Some(runs))) => (StatusCode::OK, json!({"runs":runs})),
        Ok(Ok(None)) => (StatusCode::NOT_FOUND, json!({"error":"Work item not found"})),
        _ => (StatusCode::SERVICE_UNAVAILABLE, json!({"error":"Rust gate results unavailable"})),
    };
    native_json(status, data, &parts.headers)
}

async fn load(pool: &sqlx::PgPool, org: &str, project: &str, card: &str) -> sqlx::Result<Option<Vec<Value>>> {
    if !super::projects::is_uuid(card) { return Ok(None); }
    let runs: Option<sqlx::types::Json<Vec<Value>>> = sqlx::query_scalar(
        "SELECT COALESCE((SELECT jsonb_agg(to_jsonb(gate) ORDER BY gate.at DESC, gate.request DESC) FROM (
            SELECT g.request_id AS request, g.tree, g.base, g.package, g.passed, g.steps,
                   g.created_at AS at, g.generation, g.artifact_id AS artifact
              FROM factory_run_bindings rb
              JOIN factory_pending_starts p ON p.org_id=rb.org_id AND p.factory_project_id=rb.factory_project_id
                AND p.binding_id=rb.id::text
              JOIN factory_rust_gate_runs g ON g.org_id=p.org_id AND g.factory_project_id=p.factory_project_id
                AND g.task_id=p.id::text
             WHERE rb.org_id=b.org_id AND rb.factory_project_id=b.factory_project_id AND rb.work_item_id=b.id::text
             ORDER BY g.created_at DESC,g.request_id DESC LIMIT 12
         ) gate), '[]'::jsonb) FROM factory_board_items b
         WHERE b.org_id=$1 AND b.factory_project_id=$2 AND b.id=$3::uuid")
        .bind(org).bind(project).bind(card).fetch_optional(pool).await?;
    let Some(sqlx::types::Json(mut runs)) = runs else { return Ok(None) };
    for run in &mut runs {
        let steps = permitted_steps(&run["steps"]).ok_or_else(|| sqlx::Error::Protocol("Invalid Rust gate evidence".into()))?;
        run["steps"] = Value::Array(steps);
    }
    Ok(Some(runs))
}
