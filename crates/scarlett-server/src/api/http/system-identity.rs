use axum::{Router, extract::Request, http::StatusCode, response::Response, routing::get};
use serde_json::{Value, json};

use super::super::{
    ProjectReads, local_mutation_request, native_json, native_raw_json,
    observability::{capabilities_snapshot, local_enabled},
};
use crate::original::Original;

const API_SCHEMA: &str = include_str!(concat!(
    env!("OUT_DIR"),
    "/factory-scarlett-api-schema.json"
));

struct SystemObservability {
    enabled: bool,
    storage_type: Option<String>,
    capabilities: Option<Value>,
}

fn system_observability(request: &Request) -> SystemObservability {
    if !local_enabled(request) {
        return SystemObservability {
            enabled: false,
            storage_type: None,
            capabilities: None,
        };
    }
    let mut info = capabilities_snapshot(request);
    SystemObservability {
        enabled: true,
        storage_type: info["observabilityStorageType"]
            .as_str()
            .map(ToOwned::to_owned),
        capabilities: Some(info["capabilities"].take()),
    }
}

fn packages_response(observability: SystemObservability, cms_enabled: bool) -> Value {
    let version = env!("CARGO_PKG_VERSION");
    let mut body = json!({
        "isDev": launch_flag("SCARLETT_DEV"),
        "cmsEnabled": cms_enabled,
        "liveKitConnectionRouteEnabled": false,
        "observabilityEnabled": observability.enabled,
        "runtime": {
            "name": env!("CARGO_PKG_NAME"),
            "language": "Rust",
            "version": version,
        },
        "packages": [
            {"name": "scarlett-core", "version": version},
            {"name": "scarlett-runtime", "version": version},
            {"name": "scarlett-server", "version": version},
            {"name": "scarlett-web", "version": version},
        ],
        "storageType": "PostgreSQL",
    });
    if let Some(storage_type) = observability.storage_type {
        body["observabilityStorageType"] = json!(storage_type);
    }
    if let Some(capabilities) = observability.capabilities {
        body["observabilityStorageCapabilities"] = capabilities;
    }
    body
}

fn launch_flag(name: &str) -> bool {
    crate::launch_environment::var(name)
        .is_some_and(|value| value == "1" || value.eq_ignore_ascii_case("true"))
}

async fn packages(request: Request) -> Response {
    if !local_mutation_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
            request.headers(),
        );
    }
    native_json(
        StatusCode::OK,
        packages_response(
            system_observability(&request),
            request.extensions().get::<ProjectReads>().is_some(),
        ),
        request.headers(),
    )
}

async fn api_schema(request: Request) -> Response {
    if !local_mutation_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
            request.headers(),
        );
    }
    native_raw_json(StatusCode::OK, API_SCHEMA, request.headers())
}

pub(in crate::units) fn router() -> Router<Original> {
    Router::new()
        .route("/api/system/packages", get(packages))
        .route("/api/system/api-schema", get(api_schema))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::units::{
        agent_controller::test_support::storage_at, observability_store::LocalObservabilityForTest,
        test_app,
    };
    use axum::{
        Extension,
        body::{Body, to_bytes},
        http::{Method, header},
    };
    use tower::ServiceExt as _;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    const SYSTEM_PATHS: [&str; 2] = ["/api/system/packages", "/api/system/api-schema"];

    fn request(
        method: Method,
        path: &str,
        host: &str,
        origin: Option<&str>,
    ) -> TestResult<Request> {
        let mut builder = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(method)
            .uri(path)
            .header(header::HOST, host);
        if let Some(origin) = origin {
            builder = builder.header(header::ORIGIN, origin);
        }
        Ok(builder.body(Body::empty())?)
    }

    async fn answer(app: Router, request: Request) -> TestResult<(StatusCode, Value)> {
        let response = app.oneshot(request).await?;
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 16 * 1024 * 1024).await?;
        Ok((status, serde_json::from_slice(&bytes)?))
    }

    fn inner(observability: bool) -> Router {
        let router = router().with_state(Original::Disabled);
        if observability {
            router.layer(Extension(LocalObservabilityForTest))
        } else {
            router
        }
    }

    fn full_app() -> Router {
        test_app(storage_at("postgres://unused@127.0.0.1:1/unneeded"))
    }

    #[tokio::test]
    async fn packages_route_maps_disabled_observability() -> TestResult {
        let request = request(
            Method::GET,
            "/api/system/packages",
            "localhost",
            Some("http://localhost"),
        )?;
        let (status, body) = answer(inner(false), request).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["observabilityEnabled"], json!(false));
        assert!(body.get("observabilityStorageType").is_none());
        assert!(body.get("observabilityStorageCapabilities").is_none());
        assert_eq!(body["storageType"], json!("PostgreSQL"));
        Ok(())
    }

    #[tokio::test]
    async fn packages_route_maps_cms_to_mounted_project_storage() -> TestResult {
        let unmounted = request(
            Method::GET,
            "/api/system/packages",
            "localhost",
            Some("http://localhost"),
        )?;
        let (status, body) = answer(inner(false), unmounted).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["cmsEnabled"], json!(false));

        let mounted = request(
            Method::GET,
            "/api/system/packages",
            "localhost",
            Some("http://localhost"),
        )?;
        let app = inner(false).layer(Extension(storage_at(
            "postgres://unused@127.0.0.1:1/unneeded",
        )));
        let (status, body) = answer(app, mounted).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["cmsEnabled"], json!(true));
        Ok(())
    }

    #[tokio::test]
    async fn packages_route_maps_enabled_observability_snapshot() -> TestResult {
        let request = request(
            Method::GET,
            "/api/system/packages",
            "localhost",
            Some("http://localhost"),
        )?;
        let (status, body) = answer(inner(true), request).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["observabilityEnabled"], json!(true));
        assert_eq!(body["observabilityStorageType"], json!("pg"));
        let capabilities = &body["observabilityStorageCapabilities"];
        assert_eq!(capabilities["logs"], json!(true));
        assert_eq!(capabilities["discovery"]["entityNames"], json!(true));
        assert!(capabilities.get("capabilities").is_none());
        assert!(body.get("observabilityRuntimeStrategy").is_none());
        Ok(())
    }

    #[tokio::test]
    async fn system_routes_keep_loopback_gate_and_serve_schema() -> TestResult {
        for path in SYSTEM_PATHS {
            for (host, origin) in [
                ("attacker.example", Some("http://attacker.example")),
                ("attacker.example", Some("http://localhost")),
                ("localhost", Some("http://attacker.example")),
                ("localhost", None),
            ] {
                let request = request(Method::GET, path, host, origin)?;
                let (status, body) = answer(inner(false), request).await?;
                assert_eq!(
                    status,
                    StatusCode::UNAUTHORIZED,
                    "{path} {host} {origin:?}: {body}"
                );
                assert_eq!(
                    body,
                    json!({"error": "unauthorized"}),
                    "{path} {host} {origin:?}"
                );
            }
        }
        let request = request(
            Method::GET,
            "/api/system/api-schema",
            "localhost",
            Some("http://localhost"),
        )?;
        let (status, body) = answer(inner(false), request).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["version"], json!(1));
        assert!(body["routes"].is_array());
        Ok(())
    }

    #[test]
    fn disabled_observability_omits_optional_storage_fields() {
        let body = packages_response(
            SystemObservability {
                enabled: false,
                storage_type: None,
                capabilities: None,
            },
            false,
        );
        assert_eq!(body["observabilityEnabled"], json!(false));
        assert_eq!(body["storageType"], json!("PostgreSQL"));
        assert!(body.get("observabilityStorageType").is_none());
        assert!(body.get("observabilityStorageCapabilities").is_none());
        assert!(body.get("observabilityRuntimeStrategy").is_none());
    }

    #[test]
    fn enabled_observability_uses_injected_snapshot() {
        let capabilities = json!({"logs": true, "feedback": true});
        let body = packages_response(
            SystemObservability {
                enabled: true,
                storage_type: Some("pg".to_owned()),
                capabilities: Some(capabilities.clone()),
            },
            true,
        );
        assert_eq!(body["observabilityEnabled"], json!(true));
        assert_eq!(body["observabilityStorageType"], json!("pg"));
        assert_eq!(body["observabilityStorageCapabilities"], capabilities);
        assert!(body.get("observabilityRuntimeStrategy").is_none());
        assert_eq!(body["runtime"]["language"], json!("Rust"));
        assert_eq!(body["packages"].as_array().map(Vec::len), Some(4));
    }

    #[test]
    fn enabled_observability_without_snapshot_keeps_keys_absent() {
        let body = packages_response(
            SystemObservability {
                enabled: true,
                storage_type: None,
                capabilities: None,
            },
            false,
        );
        assert_eq!(body["observabilityEnabled"], json!(true));
        assert!(body.get("observabilityStorageType").is_none());
        assert!(body.get("observabilityStorageCapabilities").is_none());
    }

    #[tokio::test]
    async fn full_router_serves_both_system_routes_for_get_only() -> TestResult {
        let app = full_app();
        for path in SYSTEM_PATHS {
            let origin = Some("http://localhost");
            let get = request(Method::GET, path, "localhost", origin)?;
            let (status, body) = answer(app.clone(), get).await?;
            assert_eq!(status, StatusCode::OK, "{path}");
            assert!(body.is_object(), "{path}");

            for method in [Method::POST, Method::PUT, Method::PATCH, Method::DELETE] {
                let other = request(method.clone(), path, "localhost", origin)?;
                let response = app.clone().oneshot(other).await?;
                assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED, "{method} {path}");
                assert_eq!(response.headers()[axum::http::header::ALLOW], "GET,HEAD");
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn full_router_keeps_every_field_of_the_replaced_packages_handler() -> TestResult {
        let request = request(
            Method::GET,
            "/api/system/packages",
            "localhost",
            Some("http://localhost"),
        )?;
        let (status, body) = answer(full_app(), request).await?;
        assert_eq!(status, StatusCode::OK);
        let version = env!("CARGO_PKG_VERSION");
        assert_eq!(
            body,
            json!({
                "isDev": false,
                "cmsEnabled": true,
                "liveKitConnectionRouteEnabled": false,
                "observabilityEnabled": false,
                "runtime": {
                    "name": "scarlett-server",
                    "language": "Rust",
                    "version": version,
                },
                "packages": [
                    {"name": "scarlett-core", "version": version},
                    {"name": "scarlett-runtime", "version": version},
                    {"name": "scarlett-server", "version": version},
                    {"name": "scarlett-web", "version": version},
                ],
                "storageType": "PostgreSQL",
            })
        );
        Ok(())
    }
}
