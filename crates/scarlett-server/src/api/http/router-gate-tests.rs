use std::error::Error;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::Value;
use tokio::sync::{Notify, watch};
use tokio::time::timeout;
use tower::ServiceExt as _;

const PROJECT: &str = "00000000-0000-4000-8000-000000000001";
const REQUEST_LIMIT: Duration = Duration::from_secs(10);

struct Fixture {
    _db: ReplayDb,
    router: Router,
}

impl Fixture {
    async fn start() -> Result<Self, Box<dyn Error>> {
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let storage = crate::units::agent_controller::test_support::storage_at(&db.url());
        let pool = storage.pool.clone();
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
        sqlx::query(
            "INSERT INTO public.projects (id,org_id,created_by,name,created_at,updated_at) VALUES ($1::uuid,'local','local','Gate fixture',now(),now()) ON CONFLICT (id) DO NOTHING",
        )
        .bind(PROJECT)
        .execute(&pool)
        .await?;
        crate::server_process::mark_started();
        let runtime = crate::units::DispatchRuntime::new(pool, watch::channel(false).1);
        let router = super::router_with_provider_registry(
            storage,
            Arc::default(),
            Arc::new(Notify::new()),
            crate::original::Original::Disabled,
            runtime,
            super::super::providers::ProviderRegistryConfig::default(),
        );
        Ok(Self { _db: db, router })
    }

    async fn get(&self, path: &str) -> Result<(StatusCode, Value), Box<dyn Error>> {
        let mut request = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(Method::GET)
            .uri(path)
            .header(header::ORIGIN, "http://localhost")
            .header(header::HOST, "localhost")
            .header("x-scarlett-project", PROJECT)
            .body(Body::empty())?;
        request
            .extensions_mut()
            .insert(crate::connection_metadata::ConnectionMetadata::new(
                SocketAddr::from(([127, 0, 0, 1], 12345)),
                SocketAddr::from(([127, 0, 0, 1], 4111)),
            ));
        let response = timeout(REQUEST_LIMIT, self.router.clone().oneshot(request)).await??;
        let status = response.status();
        let bytes = timeout(REQUEST_LIMIT, to_bytes(response.into_body(), 1_048_576)).await??;
        let payload = serde_json::from_slice(&bytes).map_err(|error| {
            format!(
                "{path} returned non-JSON body: {error}: {}",
                String::from_utf8_lossy(&bytes)
            )
        })?;
        Ok((status, payload))
    }
}

#[tokio::test]
async fn mounted_api_requests_reach_handlers_through_the_gate() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::start().await?;

    let (status, runs) = fixture.get("/api/v1/runs").await?;
    assert_eq!(status, StatusCode::OK, "{runs}");
    assert_eq!(runs["data"], serde_json::json!([]), "{runs}");
    assert_eq!(runs["meta"]["total"], 0, "{runs}");
    assert_eq!(runs["meta"]["has_more"], false, "{runs}");

    let (status, info) = fixture.get("/api/v1/system/info").await?;
    assert_eq!(status, StatusCode::OK, "{info}");
    assert_eq!(info["storage_engine"], "postgres", "{info}");
    assert_eq!(info["runs"]["total"], 0, "{info}");
    assert_eq!(info["runs"]["active"], 0, "{info}");
    assert!(
        info["version"]
            .as_str()
            .is_some_and(|version| !version.is_empty()),
        "{info}"
    );

    let (status, workflows) = fixture.get("/api/workflows").await?;
    assert_eq!(status, StatusCode::OK, "{workflows}");
    assert!(workflows.is_object(), "{workflows}");
    Ok(())
}
