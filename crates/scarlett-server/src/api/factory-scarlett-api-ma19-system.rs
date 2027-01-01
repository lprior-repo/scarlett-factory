use axum::{
    Router,
    http::StatusCode,
    response::Response,
    routing::get,
};
use serde_json::{Value, json};

use super::super::{local_mutation_request, native_json, native_raw_json};
use crate::original::Original;

const API_SCHEMA: &str = include_str!(concat!(
    env!("OUT_DIR"),
    "/factory-scarlett-api-schema.json"
));

#[derive(Clone, Debug, PartialEq)]
pub struct SystemObservability {
    pub enabled: bool,
    pub storage_type: Option<String>,
    pub capabilities: Option<Value>,
}

#[allow(dead_code)]
pub(super) const ROUTES: &[(&str, &str)] = &[
    ("GET", "/api/system/packages"),
    ("GET", "/api/system/api-schema"),
];

pub(super) fn packages_response(observability: &SystemObservability) -> Value {
    let version = env!("CARGO_PKG_VERSION");
    let mut body = json!({
        "isDev": launch_flag("SCARLETT_DEV"),
        "cmsEnabled": false,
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
    if observability.enabled {
        let object = body.as_object_mut().expect("packages body is an object");
        if let Some(storage_type) = &observability.storage_type {
            object.insert(
                "observabilityStorageType".to_owned(),
                json!(storage_type),
            );
        }
        if let Some(capabilities) = &observability.capabilities {
            object.insert(
                "observabilityStorageCapabilities".to_owned(),
                capabilities.clone(),
            );
        }
    }
    body
}

fn launch_flag(name: &str) -> bool {
    crate::launch_environment::var(name)
        .is_some_and(|value| value == "1" || value.eq_ignore_ascii_case("true"))
}

#[allow(dead_code)]
pub(super) async fn packages(
    axum::extract::Extension(observability): axum::extract::Extension<SystemObservability>,
    request: axum::extract::Request,
) -> Response {
    if !local_mutation_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
            request.headers(),
        );
    }
    native_json(
        StatusCode::OK,
        packages_response(&observability),
        request.headers(),
    )
}

#[allow(dead_code)]
pub(super) async fn api_schema(request: axum::extract::Request) -> Response {
    if !local_mutation_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
            request.headers(),
        );
    }
    native_raw_json(StatusCode::OK, API_SCHEMA, request.headers())
}

#[allow(dead_code)]
pub(super) fn router(observability: SystemObservability) -> Router<Original> {
    Router::new()
        .route("/api/system/packages", get(packages))
        .route("/api/system/api-schema", get(api_schema))
        .layer(axum::Extension(observability))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::{Body, to_bytes},
        http::{Method, Request, header},
    };
    use tower::ServiceExt as _;

    async fn send(
        observability: SystemObservability,
        path: &str,
        host: &str,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        let request = Request::builder()
            .method(Method::GET)
            .uri(path)
            .header(header::HOST, host)
            .header(header::ORIGIN, format!("http://{host}"))
            .body(Body::empty())?;
        let response = router(observability)
            .with_state(Original::Disabled)
            .oneshot(request)
            .await?;
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 16 * 1024 * 1024).await?;
        Ok((status, serde_json::from_slice(&bytes)?))
    }

    #[tokio::test]
    async fn packages_route_maps_disabled_observability() -> Result<(), Box<dyn std::error::Error>> {
        let (status, body) = send(
            SystemObservability {
                enabled: false,
                storage_type: None,
                capabilities: None,
            },
            "/api/system/packages",
            "localhost",
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["observabilityEnabled"], json!(false));
        assert!(body.get("observabilityStorageType").is_none());
        assert!(body.get("observabilityStorageCapabilities").is_none());
        assert_eq!(body["storageType"], json!("PostgreSQL"));
        Ok(())
    }

    #[tokio::test]
    async fn packages_route_maps_enabled_observability_snapshot() -> Result<(), Box<dyn std::error::Error>> {
        let capabilities = json!({"logs": true, "feedback": false});
        let (status, body) = send(
            SystemObservability {
                enabled: true,
                storage_type: Some("pg".to_owned()),
                capabilities: Some(capabilities.clone()),
            },
            "/api/system/packages",
            "localhost",
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["observabilityEnabled"], json!(true));
        assert_eq!(body["observabilityStorageType"], json!("pg"));
        assert_eq!(body["observabilityStorageCapabilities"], capabilities);
        assert!(body.get("observabilityRuntimeStrategy").is_none());
        Ok(())
    }

    #[tokio::test]
    async fn system_routes_keep_loopback_gate_and_serve_schema() -> Result<(), Box<dyn std::error::Error>> {
        let disabled = SystemObservability {
            enabled: false,
            storage_type: None,
            capabilities: None,
        };
        for path in ["/api/system/packages", "/api/system/api-schema"] {
            let (status, body) = send(disabled.clone(), path, "attacker.example").await?;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}: {body}");
            assert_eq!(body, json!({"error": "unauthorized"}), "{path}");
        }
        let (status, body) = send(disabled, "/api/system/api-schema", "localhost").await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["version"], json!(1));
        assert!(body["routes"].is_array());
        Ok(())
    }

    #[test]
    fn disabled_observability_omits_optional_storage_fields() {
        let body = packages_response(&SystemObservability {
            enabled: false,
            storage_type: None,
            capabilities: None,
        });
        assert_eq!(body["observabilityEnabled"], json!(false));
        assert_eq!(body["storageType"], json!("PostgreSQL"));
        assert!(body.get("observabilityStorageType").is_none());
        assert!(body.get("observabilityStorageCapabilities").is_none());
        assert!(body.get("observabilityRuntimeStrategy").is_none());
    }

    #[test]
    fn enabled_observability_uses_injected_snapshot() {
        let capabilities = json!({"logs": true, "feedback": true});
        let body = packages_response(&SystemObservability {
            enabled: true,
            storage_type: Some("pg".to_owned()),
            capabilities: Some(capabilities.clone()),
        });
        assert_eq!(body["observabilityEnabled"], json!(true));
        assert_eq!(body["observabilityStorageType"], json!("pg"));
        assert_eq!(body["observabilityStorageCapabilities"], capabilities);
        assert!(body.get("observabilityRuntimeStrategy").is_none());
        assert_eq!(body["runtime"]["language"], json!("Rust"));
        assert_eq!(body["packages"].as_array().map(Vec::len), Some(4));
    }

    #[test]
    fn enabled_observability_without_snapshot_keeps_keys_absent() {
        let body = packages_response(&SystemObservability {
            enabled: true,
            storage_type: None,
            capabilities: None,
        });
        assert_eq!(body["observabilityEnabled"], json!(true));
        assert!(body.get("observabilityStorageType").is_none());
        assert!(body.get("observabilityStorageCapabilities").is_none());
    }

    #[test]
    fn route_metadata_matches_mounted_paths() {
        assert_eq!(
            ROUTES,
            &[
                ("GET", "/api/system/packages"),
                ("GET", "/api/system/api-schema"),
            ]
        );
    }
}
