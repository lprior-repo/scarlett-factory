#[path = "gitlab-project-list-result.rs"]
mod list;

use axum::Extension;
use axum::extract::{Request, State};
use axum::http::{Method, StatusCode};
use axum::response::Response;
use scarlett_core::contracts::v8_json_diagnostic::json_parse_error;
use serde_json::{Value, json};

use super::super::{
    Original, ProjectReads, audit_write, factory_gitlab_identity_store, native_json,
};
use super::result::{
    StatusResponse, TransportOutcome, fetch_failure, fetch_json_text, map_status, redact,
};
use super::{DirectGitLab, respond, tenant_refusal};
use list::{MAX_PAGES, PageError, ProjectLimit, Projects};

const LOCAL: &str = "local";

pub(in crate::units) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    if request.method() != Method::GET {
        return crate::units::route_registry_api::fallback(State(original), request).await;
    }
    if let Some(refusal) = tenant_refusal(&request) {
        return respond(refusal, request.headers());
    }
    let gitlab = match storage.live_gitlab(LOCAL).await {
        Ok(Some(client)) => client,
        Ok(None) => return crate::units::route_registry_api::fallback(State(original), request).await,
        Err(cause) => return respond(super::store_failure("GitLab credential lookup", &cause), request.headers()),
    };
    let projects = match list_projects(&gitlab).await {
        Ok(projects) => projects,
        Err(error) => {
            let error = error.into_response();
            return native_json(error.status, error.body, request.headers());
        }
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
        let event = audit_write::Event {
            org: LOCAL,
            actor: LOCAL,
            project: None,
            action: "factory.intake.config_updated",
            targets: Value::Array(targets),
            metadata: json!({"provider": "gitlab", "migrated": migrated}),
        };
        if let Err(error) =
            audit_write::record_org(&storage.pool, event, request.headers()).await
        {
            tracing::error!("GitLab intake migration audit: {error}");
        }
    }
    native_json(StatusCode::OK, projects.into_json(), request.headers())
}

impl DirectGitLab {
    pub(in crate::units) async fn list_sources(
        &self,
    ) -> Result<Vec<serde_json::Map<String, Value>>, String> {
        list_projects(self)
            .await
            .map(Projects::into_sources)
            .map_err(ProjectListError::message)
    }
}

#[derive(Debug)]
pub(super) enum ProjectListError {
    Response(StatusResponse),
    Limit(ProjectLimit),
}

impl ProjectListError {
    fn message(self) -> String {
        match self {
            Self::Response(response) => response.message(),
            Self::Limit(ProjectLimit::Pages(limit)) => {
                format!("GitLab project pagination exceeded the {limit}-page limit")
            }
            Self::Limit(ProjectLimit::Projects(limit)) => {
                format!("GitLab project listing exceeded the {limit}-project limit")
            }
        }
    }

    pub(super) fn into_response(self) -> StatusResponse {
        match self {
            Self::Response(response) => response,
            Self::Limit(ProjectLimit::Pages(limit)) => StatusResponse {
                status: StatusCode::BAD_GATEWAY,
                body: json!({
                    "error": "gitlab_project_limit_exceeded",
                    "message": format!("GitLab project pagination exceeded the {limit}-page limit"),
                    "limit": limit,
                    "kind": "pages"
                }),
            },
            Self::Limit(ProjectLimit::Projects(limit)) => StatusResponse {
                status: StatusCode::BAD_GATEWAY,
                body: json!({
                    "error": "gitlab_project_limit_exceeded",
                    "message": format!("GitLab project listing exceeded the {limit}-project limit"),
                    "limit": limit,
                    "kind": "projects"
                }),
            },
        }
    }
}

impl From<StatusResponse> for ProjectListError {
    fn from(response: StatusResponse) -> Self {
        Self::Response(response)
    }
}

pub(super) async fn list_projects(gitlab: &DirectGitLab) -> Result<Projects, ProjectListError> {
    let mut projects = Projects::default();
    let token = String::from_utf8_lossy(gitlab.token.as_bytes());
    for page in 1..=MAX_PAGES {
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
            )
            .into());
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
        let finished =
            projects
                .add_page(body, &gitlab.endpoint_host)
                .map_err(|error| match error {
                    PageError::Invalid(message) => {
                        ProjectListError::Response(fetch_failure(message))
                    }
                    PageError::ProjectLimit(limit) => {
                        ProjectListError::Limit(ProjectLimit::Projects(limit))
                    }
                })?;
        if finished {
            return Ok(projects);
        }
        if page_cap_exceeded(page) {
            return Err(ProjectListError::Limit(ProjectLimit::Pages(MAX_PAGES)));
        }
    }
    unreachable!("pagination loop returns or errors at its configured page limit")
}

fn page_cap_exceeded(page: usize) -> bool {
    page >= MAX_PAGES
}

#[cfg(test)]
mod tests {
    use super::page_cap_exceeded;

    #[test]
    fn page_cap_bounds_pagination() {
        assert!(!page_cap_exceeded(1));
        assert!(!page_cap_exceeded(super::MAX_PAGES - 1));
        assert!(page_cap_exceeded(super::MAX_PAGES));
        assert!(page_cap_exceeded(super::MAX_PAGES + 1));
    }
}
