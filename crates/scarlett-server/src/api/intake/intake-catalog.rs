use std::sync::Arc;

use axum::extract::{Extension, Request};
use axum::http::{Method, StatusCode};
use axum::response::Response;
use serde_json::json;

use super::contract::agent_api::stored_scope::StoredScope;
use super::contract::{ApiPrincipal, ProjectScope};
use super::{Feed, ProjectReads, route_registry_api, native_json, native_raw_json};

pub(super) fn scoped_path(path: &str) -> bool {
    matches!(path, "/web/intake/config" | "/web/intake/bindings" | "/web/intake/sources"
        | "/web/intake/items" | "/web/intake/items/import")
}

pub(super) async fn authenticate(request: &mut Request) -> Result<(), Response> {
    if *request.method() == Method::OPTIONS {
        return Ok(());
    }
    if !super::run_api::terminal::origin_allowed(request.headers()) {
        return Err(native_json(StatusCode::FORBIDDEN, json!({"error":"origin_not_allowed"}), request.headers()));
    }
    let existing = request.extensions().get::<ApiPrincipal>().cloned();
    let explicit = super::contract::principal::has_explicit_credential(request);
    if existing.is_none() && !explicit && super::auth::sign_in_configured(request.extensions()) {
        return Err(native_json(StatusCode::UNAUTHORIZED, json!({"error":"unauthorized"}), request.headers()));
    }
    let project_header = request.headers().contains_key(ProjectScope::HEADER);
    if existing.is_none() && !explicit && !project_header && request.uri().path() != "/web/intake/items/import" {
        return Ok(());
    }
    let Some(pool) = request.extensions().get::<ProjectReads>().map(|storage| storage.pool.clone()) else {
        return Err(unavailable(request.headers()));
    };
    let principal = match existing {
        Some(principal) => principal,
        None if !explicit && super::request_auth::resolve_request_auth(request).is_ok() => ApiPrincipal::local(Vec::new(), None),
        None => ApiPrincipal::resolve(&pool, request, jiff::Timestamp::now())
            .await.map_err(|error| error.encode_agent_api())?,
    };
    principal.require_user().map_err(|error| error.encode_agent_api())?;
    let scope = ProjectScope::from_headers(&pool, &principal, request.headers())
        .await.map_err(|error| error.encode_agent_api())?;
    request.extensions_mut().insert(StoredScope::new(scope.org_id(), scope.project_id(), principal.user_id()));
    request.extensions_mut().insert(scope);
    request.extensions_mut().insert(principal);
    Ok(())
}

pub(super) struct IntakeCaller {
    scope: Option<StoredScope>,
    identity: super::request_auth::RequestAuth,
}

impl IntakeCaller {
    pub(super) fn org(&self) -> &str { &self.identity.org_id }
    pub(super) fn user(&self) -> &str { &self.identity.user_id }
    pub(super) fn project(&self) -> Option<&str> { self.scope.as_ref().map(StoredScope::project_key) }
    pub(super) fn scope(&self) -> Option<&StoredScope> { self.scope.as_ref() }
}

pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    Extension(feed): Extension<Arc<Feed>>,
    request: Request,
) -> Response {
    let headers = request.headers();
    if !storage.session_repository_registered {
        return if request.method() == Method::GET
            && !super::board_routes::explicitly_accepts_json(headers)
        {
            route_registry_api::welcome_html(headers)
        } else {
            route_registry_api::not_found(headers)
        };
    }
    let Ok(identity) = super::request_auth::resolve_request_auth(&request) else {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            headers,
        );
    };
    let caller = IntakeCaller { scope: StoredScope::from_verified(request.extensions()), identity };
    let path = request.uri().path();
    match (path, request.method().as_str()) {
        ("/web/intake/label-routes", "GET" | "PUT") => return removed_label_routes(headers),
        ("/web/intake/config", "PUT") | ("/web/intake/bindings", "PUT" | "DELETE") => {
            return super::intake_mutation_route::handle(&storage, &caller, request).await;
        }
        ("/web/intake/items/import", "POST") => {
            return super::webhooks::import_github_issue(&storage, &feed, &caller, request).await;
        }
        (_, "GET") => {}
        _ => return route_registry_api::not_found(headers),
    }
    let result = match path {
        "/web/intake/config" => super::intake_config::get_scoped_config(
            &storage.pool, caller.org(), caller.project(), storage.integrations,
        )
        .await
        .map(|config| {
            config.map(|config| native_json(StatusCode::OK, json!({"config":config}), headers))
        }),
        "/web/intake/bindings" => {
            super::factory_intake_bindings::get_for_project(&storage.pool, caller.org(), caller.project())
                .await
                .map(|body| body.map(|body| native_raw_json(StatusCode::OK, body, headers)))
        }
        _ => return super::intake_reads::handle(&storage, &caller, request).await,
    };
    match result {
        Ok(Some(response)) => response,
        Ok(None) => unavailable(headers),
        Err(error) => {
            tracing::error!("Native intake read failed: {error}");
            unavailable(headers)
        }
    }
}

pub(super) fn unavailable(headers: &axum::http::HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"intake_unavailable"}),
        headers,
    )
}

fn removed_label_routes(headers: &axum::http::HeaderMap) -> Response {
    native_json(
        StatusCode::GONE,
        json!({
            "error":"label_routes_removed",
            "message":"Label routes were removed. Add an intake route on the project instead: POST /web/factory/projects/:id/intake-routes with a condition on 'item.labels'."
        }),
        headers,
    )
}
