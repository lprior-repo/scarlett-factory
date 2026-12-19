use axum::extract::{Extension, Request};
use axum::http::{Method, StatusCode};
use axum::response::Response;
use serde_json::json;

use super::{ProjectReads, factory_route_registry, native_json, native_raw_json};

pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let headers = request.headers();
    if !storage.session_repository_registered {
        return if request.method() == Method::GET
            && !super::factory_board_routes::explicitly_accepts_json(headers)
        {
            factory_route_registry::welcome_html(headers)
        } else {
            factory_route_registry::not_found(headers)
        };
    }
    if !super::factory_request_gate::local_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            headers,
        );
    }
    let path = request.uri().path();
    match (path, request.method().as_str()) {
        ("/web/intake/label-routes", "GET" | "PUT") => return removed_label_routes(headers),
        ("/web/intake/config", "PUT") | ("/web/intake/bindings", "PUT" | "DELETE") => {
            return super::factory_intake_mutation_route::handle(&storage, request).await;
        }
        (_, "GET") => {}
        _ => return factory_route_registry::not_found(headers),
    }
    if let Err(error) = super::factory_intake_init::ensure_intake_ready(&storage.pool).await {
        eprintln!("Native intake init failed: {error}");
        return unavailable(headers);
    }
    let result = match path {
        "/web/intake/config" => super::factory_intake_config::get_config(
            &storage.pool,
            "local",
            storage.integrations,
            true,
        )
        .await
        .map(|config| {
            config.map(|config| native_json(StatusCode::OK, json!({"config":config}), headers))
        }),
        "/web/intake/bindings" => {
            super::factory_intake_bindings::get_initialized(&storage.pool, "local")
                .await
                .map(|body| body.map(|body| native_raw_json(StatusCode::OK, body, headers)))
        }
        _ => return super::factory_intake_reads::handle(&storage, request).await,
    };
    match result {
        Ok(Some(response)) => response,
        Ok(None) => unavailable(headers),
        Err(error) => {
            eprintln!("Native intake read failed: {error}");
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
