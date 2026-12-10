//! Native `/web/gitlab/projects` for the isolated direct GitLab connection.

#[path = "factory-gitlab-project-list-result.rs"]
mod list;

use axum::Extension;
use axum::extract::{Request, State};
use axum::http::{Method, StatusCode};
use axum::response::Response;
use mastra_contracts::v8_json_diagnostic::json_parse_error;
use serde_json::{Value, json};

use super::super::{
    Original, ProjectReads, factory_audit_write, factory_gitlab_identity_store, native_json,
    plain_loopback_request,
};
use super::result::{
    StatusResponse, TransportOutcome, fetch_failure, fetch_json_text, map_status, redact,
};
use super::{DirectGitLab, respond, tenant_refusal};
use list::Projects;

const LOCAL: &str = "local";

pub(in crate::units) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    eprintln!(
        "GitLab projects route called: method={} path={}",
        request.method(),
        request.uri().path()
    );
    let has_gitlab = storage.gitlab.is_some();
    let is_get = request.method() == Method::GET;
    let is_loopback = plain_loopback_request(&request);
    eprintln!(
        "GitLab projects debug: has_gitlab={} is_get={} is_loopback={}",
        has_gitlab, is_get, is_loopback
    );
    let Some(gitlab) = storage
        .gitlab
        .as_ref()
        .filter(|_| request.method() == Method::GET)
    else {
        return crate::units::factory_route_registry::fallback(State(original), request).await;
    };
    if let Some(refusal) = tenant_refusal(&request) {
        return respond(refusal, request.headers());
    }
    let projects = match list_projects(gitlab).await {
        Ok(projects) => projects,
        Err(error) => return native_json(error.status, error.body, request.headers()),
    };
    let ids = projects.ids().collect::<Vec<_>>();
    let receipt = match factory_gitlab_identity_store::reconcile(&storage.pool, LOCAL, &ids).await {
        Ok(receipt) => receipt,
        Err(factory_gitlab_identity_store::Failure::Database(error)) => {
            let message = error
                .as_database_error()
                .map_or_else(|| error.to_string(), |error| error.message().to_owned());
            let failure = fetch_failure(message);
            return native_json(failure.status, failure.body, request.headers());
        }
        Err(factory_gitlab_identity_store::Failure::Js(message)) => {
            let failure = fetch_failure(message.to_owned());
            return native_json(failure.status, failure.body, request.headers());
        }
    };
    if !receipt.conflicts.is_empty() {
        let conflicts: Vec<_> = receipt
            .conflicts
            .into_iter()
            .map(|(from, to)| json!({"from": from, "to": to}))
            .collect();
        return native_json(
            StatusCode::CONFLICT,
            json!({
                "error": "gitlab_source_identity_conflict",
                "message": "Conflicting routes exist for the same GitLab project. Resolve the duplicate bindings.",
                "conflicts": conflicts
            }),
            request.headers(),
        );
    }
    if !receipt.migrations.is_empty() {
        let migrated = receipt.migrations.len();
        let targets = receipt
            .migrations
            .into_iter()
            .map(|(_, to)| json!({"type": "intake_source", "id": to}))
            .collect();
        let event = factory_audit_write::Event {
            org: LOCAL,
            actor: LOCAL,
            project: None,
            action: "factory.intake.config_updated",
            targets: Value::Array(targets),
            metadata: json!({"provider": "gitlab", "migrated": migrated}),
        };
        if let Err(error) =
            factory_audit_write::record_org(&storage.pool, event, request.headers()).await
        {
            eprintln!("GitLab intake migration audit: {error}");
        }
    }
    native_json(StatusCode::OK, projects.into_json(), request.headers())
}

pub(super) async fn list_projects(gitlab: &DirectGitLab) -> Result<Projects, StatusResponse> {
    let mut projects = Projects::default();
    let token = String::from_utf8_lossy(gitlab.token.as_bytes());
    for page in 1..=u64::MAX {
        let mut url = gitlab.projects_url.clone();
        url.query_pairs_mut()
            .append_pair("membership", "true")
            .append_pair("simple", "true")
            .append_pair("with_issues_enabled", "true")
            .append_pair("min_access_level", "20")
            .append_pair("order_by", "last_activity_at")
            .append_pair("sort", "desc")
            .append_pair("page", &page.to_string())
            .append_pair("per_page", "100");
        let (status, body) = gitlab.request(url).await.map_err(fetch_failure)?;
        if status == StatusCode::CONFLICT {
            // A 409 discards all pages from this connection, including prior successful pages.
            return Ok(Projects::default());
        }
        if !status.is_success() {
            return Err(map_status(
                &gitlab.endpoint_host,
                TransportOutcome::Response {
                    status,
                    body: &body,
                },
                &token,
            ));
        }
        let body = if status == StatusCode::NO_CONTENT {
            None
        } else {
            let text = fetch_json_text(&body);
            let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
            let value = serde_json::from_str(text).map_err(|error| {
                let diagnostic = json_parse_error(text).unwrap_or_else(|| error.to_string());
                fetch_failure(redact(diagnostic, &token))
            })?;
            Some(value)
        };
        if projects
            .add_page(body, &gitlab.endpoint_host)
            .map_err(fetch_failure)?
        {
            return Ok(projects);
        }
    }
    Err(fetch_failure(
        "GitLab API pagination exceeded the integer range",
    ))
}
