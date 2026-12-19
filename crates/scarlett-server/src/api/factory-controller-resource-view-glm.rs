use axum::{
    extract::Request,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::{Value, json};
use sqlx::{PgPool, Row};

use super::{
    ProjectReads, Registry, controller_not_found, native_json, plain_loopback_request,
    session_not_started,
};
use crate::units::{
    factory_session_reads::{bound_thread, guarded_session_resource_with_live},
    hono_decode_component,
};

const THREADS_SQL: &str = r#"SELECT "resourceId" AS resource_id, metadata->'forkedSubagent' AS forked FROM mastra_threads"#;

#[derive(Debug, thiserror::Error)]
enum ReadError {
    #[error(transparent)]
    Storage(#[from] sqlx::Error),
}

pub(super) async fn handle(
    storage: &ProjectReads,
    registry: &Registry,
    live_thread: Option<String>,
    controller_id: &str,
    session_id: &str,
    request: Request,
) -> Response {
    let headers = request.headers().clone();
    if !plain_loopback_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            &headers,
        );
    }
    let controller_id = hono_decode_component(controller_id);
    if controller_id != "code" {
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(&controller_id),
            &headers,
        );
    }
    let session_id = hono_decode_component(session_id);
    let live_resource = registry.resource_for(&session_id).await;
    let integrations = storage.integrations;
    let resource = match guarded_session_resource_with_live(
        &storage.pool,
        &session_id,
        integrations,
        live_resource.as_deref(),
    )
    .await
    {
        Ok(Some(resource)) => resource,
        Ok(None) => {
            return super::denied_session(
                &storage.pool,
                &session_id,
                integrations,
                &headers,
                failed,
            )
            .await;
        }
        Err(error) => return failed(error.into(), &headers),
    };
    match bound_thread(&storage.pool, &session_id, &resource, live_thread).await {
        Ok(Some(_)) => {}
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                session_not_started(&session_id),
                &headers,
            );
        }
        Err(error) => return failed(error.into(), &headers),
    }
    match list_threads(&storage.pool).await {
        Ok(threads) => native_json(
            StatusCode::OK,
            json!({"resourceIds": list_resource_ids(&threads)}),
            &headers,
        ),
        Err(error) => failed(error, &headers),
    }
}

async fn list_threads(pool: &PgPool) -> Result<Vec<(String, Value)>, ReadError> {
    let rows = sqlx::query(THREADS_SQL).fetch_all(pool).await?;
    let mut threads = Vec::with_capacity(rows.len());
    for row in rows {
        let resource_id: String = row.try_get("resource_id")?;
        let forked: Option<Value> = row.try_get("forked")?;
        threads.push((resource_id, forked.unwrap_or(Value::Null)));
    }
    Ok(threads)
}

fn list_resource_ids(threads: &[(String, Value)]) -> Vec<String> {
    let mut ids = std::collections::BTreeSet::new();
    for (resource_id, forked) in threads {
        if forked.as_bool() != Some(true) {
            ids.insert(resource_id.clone());
        }
    }
    ids.into_iter().collect()
}

fn failed(error: ReadError, headers: &HeaderMap) -> Response {
    tracing::error!(%error, "controller session resource listing failed");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"error reading controller session resources"}),
        headers,
    )
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{registry, storage};
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::Method;

    const PIN: &[u8] =
        include_bytes!("../../../../rust/parity/rust-controller-resource-view-glm-original.json");

    fn pin() -> Value {
        serde_json::from_slice(PIN).expect("pin parses")
    }

    fn requests() -> Vec<Value> {
        pin()["requests"].as_array().expect("requests").clone()
    }

    fn listed_threads() -> Vec<(String, Value)> {
        pin()["after"]
            .as_array()
            .expect("after")
            .iter()
            .map(|row| {
                (
                    row["resourceId"].as_str().expect("resourceId").to_owned(),
                    row["forkedSubagent"].clone(),
                )
            })
            .collect()
    }

    #[test]
    fn resource_ids_match_the_pinned_listing() {
        let ids = list_resource_ids(&listed_threads());
        let rows = requests();
        let row = rows
            .iter()
            .find(|row| row["name"] == "resources_cold")
            .expect("pinned case");
        let expected = Value::Array(ids.into_iter().map(Value::String).collect());
        assert_eq!(expected, row["body"]["resourceIds"]);
    }

    async fn replay(controller_id: &str, session_id: &str, origin: Option<&str>) -> (u64, Value) {
        let uri = format!(
            "http://127.0.0.1:4127/api/agent-controller/{controller_id}/sessions/{session_id}/resources"
        );
        let mut builder = Request::builder().method(Method::GET).uri(uri.as_str());
        if let Some(origin) = origin {
            builder = builder.header("origin", origin);
        }
        let request = builder.body(Body::empty()).expect("request builds");
        let response = handle(
            &storage(),
            &registry(),
            None,
            controller_id,
            session_id,
            request,
        )
        .await;
        let status = u64::from(response.status().as_u16());
        let bytes = to_bytes(response.into_body(), 1_048_576)
            .await
            .expect("body reads");
        let value = serde_json::from_slice(&bytes).expect("json body");
        (status, value)
    }

    #[tokio::test]
    async fn failures_match_the_pinned_resource_view() {
        let rows = requests();
        let cases = [
            (
                "resources_unknown_controller",
                "unknown",
                "res-view-cold",
                None,
            ),
            (
                "resources_bad_origin",
                "code",
                "res-view-cold",
                Some("http://evil.example"),
            ),
        ];
        for (name, controller_id, session_id, origin) in cases {
            let row = rows
                .iter()
                .find(|row| row["name"] == name)
                .expect("pinned case");
            let (status, value) = replay(controller_id, session_id, origin).await;
            assert_eq!(status, row["status"].as_u64().expect("status"), "{name}");
            assert_eq!(value, row["body"], "{name}");
        }
    }
}
