//! Native local intake catalog and mutation routes.
//!
//! Source providers are owned by the shipped Factory integrations, not the Rust HTTP
//! experiment. When any provider is configured, source/item reads and valid mutations
//! remain delegated so their exact offline/provider behavior is preserved.
//! Loopback-host requests with a non-loopback Origin fail the original's local auth
//! (`local-auth.js:20-30`) and are answered natively with 401 `unauthorized`.

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::{
    Original, ProjectReads, local_mutation_request, native_json, original, plain_loopback_request,
};

pub(super) async fn handle(
    State(original_state): State<Original>,
    axum::Extension(storage): axum::Extension<ProjectReads>,
    request: Request,
) -> Response {
    let path = request.uri().path();
    match (path, request.method().as_str()) {
        ("/web/intake/label-routes", "GET") if plain_loopback_request(&request) => {
            removed_label_routes(request.headers())
        }
        ("/web/intake/label-routes", "PUT") if local_mutation_request(&request) => {
            removed_label_routes(request.headers())
        }
        ("/web/intake/config", "GET") if plain_loopback_request(&request) => {
            if let Err(error) = super::factory_intake_init::ensure_intake_ready(&storage.pool).await
            {
                eprintln!("Native intake init failed: {error}");
                return original::proxy(State(original_state), request).await;
            }
            match super::factory_intake_config::get_config(
                &storage.pool,
                "local",
                storage.integrations,
                true,
            )
            .await
            {
                Ok(Some(config)) => {
                    native_json(StatusCode::OK, json!({"config":config}), request.headers())
                }
                Ok(None) => original::proxy(State(original_state), request).await,
                Err(error) => {
                    eprintln!("Native intake config read failed: {error}");
                    original::proxy(State(original_state), request).await
                }
            }
        }
        ("/web/intake/bindings", "GET") if plain_loopback_request(&request) => {
            if let Err(error) = super::factory_intake_init::ensure_intake_ready(&storage.pool).await
            {
                eprintln!("Native intake init failed: {error}");
                return original::proxy(State(original_state), request).await;
            }
            match super::factory_intake_bindings::get_initialized(&storage.pool, "local").await {
                Ok(Some(body)) => super::native_raw_json(StatusCode::OK, body, request.headers()),
                Ok(None) => original::proxy(State(original_state), request).await,
                Err(error) => {
                    eprintln!("Native intake bindings read failed: {error}");
                    original::proxy(State(original_state), request).await
                }
            }
        }
        // Mutations keep the pre-catalog dispatch proven by the intake-mutations oracle.
        ("/web/intake/config", "PUT") | ("/web/intake/bindings", "PUT" | "DELETE")
            if local_mutation_request(&request) =>
        {
            super::factory_intake_mutation_route::handle(&storage, request).await
        }
        ("/web/intake/config", "PUT") | ("/web/intake/bindings", "PUT" | "DELETE")
            if super::local_auth_host(&request) =>
        {
            native_json(
                StatusCode::UNAUTHORIZED,
                json!({"error":"unauthorized"}),
                request.headers(),
            )
        }
        // Loopback host with a foreign Origin: the original's LocalFactoryAuth finds no user,
        // so `#resolveTenant` answers 401 before any route body runs (routes/intake.js).
        (
            "/web/intake/config"
            | "/web/intake/bindings"
            | "/web/intake/sources"
            | "/web/intake/items"
            | "/web/intake/label-routes",
            "GET",
        )
        | ("/web/intake/label-routes", "PUT")
            if super::local_auth_host(&request) && !plain_loopback_request(&request) =>
        {
            native_json(
                StatusCode::UNAUTHORIZED,
                json!({"error":"unauthorized"}),
                request.headers(),
            )
        }
        ("/web/intake/sources" | "/web/intake/items", "GET")
            if plain_loopback_request(&request)
                && !storage.integrations.is_empty()
                && !fake_intake_provider_enabled() =>
        {
            super::factory_intake_reads::handle(
                State(original_state),
                axum::Extension(storage),
                request,
            )
            .await
        }
        ("/web/intake/sources", "GET") if plain_loopback_request(&request) => {
            if fake_intake_provider_enabled() {
                original::proxy(State(original_state), request).await
            } else if matches!(storage.integrations, ["github"])
                && github_only_query(request.uri().query())
            {
                match github_sources(&storage.pool).await {
                    Ok(sources) => native_json(
                        StatusCode::OK,
                        json!({"sources":sources, "failures":[]}),
                        request.headers(),
                    ),
                    Err(error) => {
                        eprintln!("Native intake sources read failed: {error}");
                        original::proxy(State(original_state), request).await
                    }
                }
            } else {
                native_json(
                    StatusCode::OK,
                    json!({"sources":[], "failures":[]}),
                    request.headers(),
                )
            }
        }
        ("/web/intake/items", "GET") if plain_loopback_request(&request) => {
            if fake_intake_provider_enabled() {
                original::proxy(State(original_state), request).await
            } else {
                empty_items(request.headers(), request.uri().query())
            }
        }
        _ => original::proxy(State(original_state), request).await,
    }
}
fn fake_intake_provider_enabled() -> bool {
    std::env::var("SCARLETT_PARITY_INTAKE_FAKE_PROVIDER").as_deref() == Ok("yes")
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

fn items_cursor_error(headers: &axum::http::HeaderMap, query: Option<&str>) -> Option<Response> {
    let cursor = match query {
        None => None,
        Some(query) => match query_pairs_from_query(query) {
            Some(cursor) => cursor,
            None => return Some(invalid_cursor(headers)),
        },
    };
    cursor
        .as_ref()
        .is_some_and(|value| !valid_cursor(value))
        .then(|| invalid_cursor(headers))
}

fn invalid_cursor(headers: &axum::http::HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"invalid_cursor"}),
        headers,
    )
}

fn empty_items(headers: &axum::http::HeaderMap, query: Option<&str>) -> Response {
    items_cursor_error(headers, query).unwrap_or_else(|| {
        native_json(
            StatusCode::OK,
            json!({"items":[],"nextCursor":null,"failures":[]}),
            headers,
        )
    })
}

/// Items when no integration selection can reach a provider: the original reads a provider only
/// for an enabled selection with source ids (`routes/intake.js:404`), otherwise answers an empty
/// page. `None` defers to the original (any unexpected config shape or a provider read).
async fn items_without_provider_reads(
    storage: &ProjectReads,
    headers: &axum::http::HeaderMap,
    query: Option<&str>,
) -> Option<Response> {
    if let Some(error) = items_cursor_error(headers, query) {
        return Some(error);
    }
    if let Err(error) = super::factory_intake_init::ensure_intake_ready(&storage.pool).await {
        eprintln!("Native intake items init failed: {error}");
        return None;
    }
    let config = match super::factory_intake_config::get_config(
        &storage.pool,
        "local",
        storage.integrations,
        true,
    )
    .await
    {
        Ok(Some(config)) => config,
        Ok(None) => return None,
        Err(error) => {
            eprintln!("Native intake items config read failed: {error}");
            return None;
        }
    };
    for integration in storage.integrations {
        let Some(selection) = config.get(*integration) else {
            continue;
        };
        match selection.get("enabled") {
            Some(Value::Bool(false)) => continue,
            Some(Value::Bool(true)) => {}
            _ => return None,
        }
        match selection.get("sourceIds") {
            None | Some(Value::Null) => {}
            Some(Value::Array(ids)) if ids.is_empty() => {}
            _ => return None,
        }
    }
    Some(empty_items(headers, query))
}

/// The GitHub-only listing: every stored repository of every GitHub installation of the org,
/// in the original's table order (`source-control/base.js` `installations.list` and
/// `repositories.list`, flattened by `github/integration.js` `listSources`).
const GITHUB_SOURCES_SQL: &str = "\
SELECT r.id::text, r.slug, r.default_branch \
FROM source_control_installations i \
JOIN source_control_repositories r ON r.installation_id = i.id::text \
WHERE i.integration_id = 'github' AND i.org_id = $1 \
ORDER BY i.ctid, r.ctid";

async fn github_sources(pool: &PgPool) -> Result<Vec<Value>, sqlx::Error> {
    let rows: Vec<(String, String, Option<String>)> = sqlx::query_as(GITHUB_SOURCES_SQL)
        .bind("local")
        .fetch_all(pool)
        .await?;
    Ok(rows
        .into_iter()
        .map(|(id, slug, default_branch)| {
            json!({
                "integrationId":"github",
                "id":id,
                "name":slug,
                "type":"repository",
                "metadata":{"defaultBranch":default_branch}
            })
        })
        .collect())
}

fn github_only_query(query: Option<&str>) -> bool {
    matches!(query, None | Some("integrationId=github"))
}

fn query_pairs_from_query(query: &str) -> Option<Option<String>> {
    let raw = query.as_bytes();
    if raw.iter().enumerate().any(|(index, byte)| {
        *byte == b'%'
            && !raw
                .get(index + 1..index + 3)
                .is_some_and(|hex| hex.iter().all(u8::is_ascii_hexdigit))
    }) {
        return None;
    }
    let pairs = form_urlencoded::parse(raw).collect::<Vec<_>>();
    if pairs
        .iter()
        .any(|(key, value)| key.contains('\u{fffd}') || value.contains('\u{fffd}'))
    {
        return None;
    }
    Some(
        pairs
            .iter()
            .find_map(|(key, value)| (key == "cursor").then(|| value.to_string())),
    )
}

fn valid_cursor(cursor: &str) -> bool {
    let Ok(bytes) = URL_SAFE_NO_PAD.decode(cursor) else {
        return false;
    };
    let Ok(parsed) = serde_json::from_slice::<Value>(&bytes) else {
        return false;
    };
    parsed
        .as_object()
        .is_some_and(|object| object.values().all(Value::is_string))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_requires_object_with_string_values() {
        let good = URL_SAFE_NO_PAD.encode(br#"{"github":"next"}"#);
        let bad = URL_SAFE_NO_PAD.encode(br#"{"github":false}"#);
        assert!(valid_cursor(&good));
        assert!(!valid_cursor(&bad));
    }
}
