use std::collections::BTreeMap;
use std::path::{Component, Path as FsPath, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

use async_trait::async_trait;

use super::run_api::artifacts::ports::RunId;
use super::run_api_sandboxes::*;
use crate::units::contract::{ApiPrincipal as Principal, ProjectScope};

include!("sandboxes-tests-support.rs");

#[tokio::test]
async fn preview_url_returns_created_with_token() {
    let mut runs = FakeRuns::new();
    runs.insert(
        &test_scope(),
        test_run_id(),
        RunProjection {
            sandbox: Some(make_record("daytona")),
            archived: false,
        },
    );
    let sandbox = Arc::new(FakeSandbox::new("daytona", "/workspace/run_api"));
    let state = build_state(runs, sandbox, empty_inventory());
    let app = routes(state);

    let request = build_request(
        "POST",
        &format!("/runs/{}/preview", test_run_id()),
        Some(serde_json::json!({"port": 3000, "expires_in_secs": 60, "signed": false})),
    );
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::CREATED);
    let body = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(json["url"], "https://preview.example.com/sb-1/3000");
    assert_eq!(json["token"], "preview-token-123");
}

#[tokio::test]
async fn preview_url_rejects_invalid_port() {
    for port in [70000, -1] {
        let mut runs = FakeRuns::new();
        runs.insert(
            &test_scope(),
            test_run_id(),
            RunProjection {
                sandbox: Some(make_record("daytona")),
                archived: false,
            },
        );
        let sandbox = Arc::new(FakeSandbox::new("daytona", "/workspace/run_api"));
        let state = build_state(runs, sandbox, empty_inventory());
        let app = routes(state);

        let request = build_request(
            "POST",
            &format!("/runs/{}/preview", test_run_id()),
            Some(serde_json::json!({"port": port, "expires_in_secs": 60})),
        );
        let response = app.oneshot(request).await.expect("response");
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "port={port}");
        let body = response
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes();
        let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
        assert_eq!(json["errors"][0]["detail"], "Port must fit in a u16.");
        assert_eq!(json["errors"][0]["title"], "Bad Request");
    }
}

#[tokio::test]
async fn preview_url_accepts_port_zero() {
    let mut runs = FakeRuns::new();
    runs.insert(
        &test_scope(),
        test_run_id(),
        RunProjection {
            sandbox: Some(make_record("daytona")),
            archived: false,
        },
    );
    let sandbox = Arc::new(FakeSandbox::new("daytona", "/workspace/run_api"));
    let app = routes(build_state(runs, sandbox, empty_inventory()));
    let request = build_request(
        "POST",
        &format!("/runs/{}/preview", test_run_id()),
        Some(serde_json::json!({"port": 0, "expires_in_secs": 60})),
    );
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::CREATED);
    let body = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(json["url"], "https://preview.example.com/sb-1/0");
}

#[tokio::test]
async fn preview_url_missing_sandbox_returns_404() {
    let mut runs = FakeRuns::new();
    runs.insert(
        &test_scope(),
        other_run_id(),
        RunProjection {
            sandbox: None,
            archived: false,
        },
    );
    let sandbox = Arc::new(FakeSandbox::new("daytona", "/workspace/run_api"));
    let state = build_state(runs, sandbox, empty_inventory());
    let app = routes(state);

    let request = build_request(
        "POST",
        &format!("/runs/{}/preview", other_run_id()),
        Some(serde_json::json!({"port": 8080, "expires_in_secs": 60, "signed": true})),
    );
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let body = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(json["errors"][0]["detail"], "Run sandbox was not created.");
}

#[tokio::test]
async fn ssh_access_returns_command() {
    let mut runs = FakeRuns::new();
    runs.insert(
        &test_scope(),
        test_run_id(),
        RunProjection {
            sandbox: Some(make_record("docker")),
            archived: false,
        },
    );
    let sandbox = Arc::new(FakeSandbox::new("docker", "/workspace/run_api"));
    let state = build_state(runs, sandbox, empty_inventory());
    let app = routes(state);

    let request = build_request(
        "POST",
        &format!("/runs/{}/ssh", test_run_id()),
        Some(serde_json::json!({"ttl_minutes": 60})),
    );
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::CREATED);
    let body = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert!(
        json["command"]
            .as_str()
            .expect("command")
            .contains("docker exec")
    );
}

#[tokio::test]
async fn ssh_access_local_provider_rejected() {
    let mut runs = FakeRuns::new();
    runs.insert(
        &test_scope(),
        test_run_id(),
        RunProjection {
            sandbox: Some(make_record("local")),
            archived: false,
        },
    );
    let sandbox = Arc::new(FakeSandbox::new("local", "/workspace/run_api"));
    let state = build_state(runs, sandbox, empty_inventory());
    let app = routes(state);

    let request = build_request(
        "POST",
        &format!("/runs/{}/ssh", test_run_id()),
        Some(serde_json::json!({"ttl_minutes": 60})),
    );
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let body = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(
        json["errors"][0]["detail"],
        "Sandbox provider does not support access commands."
    );
}

#[tokio::test]
async fn ssh_access_rejects_invalid_ttl_before_provider_access() {
    for ttl in [-1.0, 0.0, 1440.1] {
        let mut runs = FakeRuns::new();
        runs.insert(
            &test_scope(),
            test_run_id(),
            RunProjection {
                sandbox: Some(make_record("docker")),
                archived: false,
            },
        );
        let sandbox = Arc::new(FakeSandbox::new("docker", "/workspace/run_api"));
        let state = Arc::new(SandboxPorts {
            runs: Arc::new(runs),
            providers: Arc::new(FakeProvider {
                sandbox,
                fail_attach: true,
            }),
            inventory: Arc::new(empty_inventory()),
        });
        let app = routes(state);
        let request = build_request(
            "POST",
            &format!("/runs/{}/ssh", test_run_id()),
            Some(serde_json::json!({"ttl_minutes": ttl})),
        );
        let response = app.oneshot(request).await.expect("response");
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "ttl={ttl}");
    }
}

#[test]
fn ssh_access_ttl_accepts_bounds_and_rejects_non_finite_values() {
    assert!(validate_ttl_minutes(1.0).is_ok());
    assert!(validate_ttl_minutes(1440.0).is_ok());
    for ttl in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(
            validate_ttl_minutes(ttl)
                .expect_err("non-finite TTL")
                .status,
            StatusCode::BAD_REQUEST
        );
    }
}

#[tokio::test]
async fn list_sandboxes_returns_inventory() {
    let inventory = FakeInventory {
        response: SandboxListResponse {
            data: vec![SandboxInfo {
                provider: "daytona".to_string(),
                status: SandboxStatus {
                    id: "sb-1".to_string(),
                    state: SandboxState::Running,
                    provider_state: String::new(),
                    name: None,
                    error_reason: None,
                    resources: None,
                    sandbox_kind: None,
                    region: None,
                    image: None,
                    network: None,
                    workspace_ownership: None,
                    snapshot: None,
                    web_url: None,
                    created_at: None,
                    updated_at: None,
                    labels: BTreeMap::new(),
                },
            }],
            meta: SandboxListMeta {
                provider_errors: vec![ProviderError {
                    provider: "docker".to_string(),
                    message: "daemon unreachable".to_string(),
                }],
            },
        },
        lookup: Err(InventoryLookupError::NotFound {
            id: "missing".to_string(),
        }),
    };
    let sandbox = Arc::new(FakeSandbox::new("daytona", "/workspace/run_api"));
    let state = build_state(FakeRuns::new(), sandbox, inventory);
    let app = routes(state);

    let request = build_request("GET", "/sandboxes", None);
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::OK);
    let body = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(json["data"].as_array().expect("data").len(), 1);
    assert_eq!(
        json["meta"]["provider_errors"]
            .as_array()
            .expect("errors")
            .len(),
        1
    );
}

#[tokio::test]
async fn inventory_worker_requires_agent_run_tools() {
    let sandbox = Arc::new(FakeSandbox::new("daytona", "/workspace/run_api"));
    let state = build_state(FakeRuns::new(), sandbox, empty_inventory());
    let app = routes(state);

    let request = |has_agent_run_tools: bool| {
        let request = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method("GET")
            .uri("/sandboxes")
            .body(Body::empty())
            .expect("request");
        let (mut parts, body) = request.into_parts();
        parts
            .extensions
            .insert(worker_principal(has_agent_run_tools));
        parts.extensions.insert(test_scope());
        Request::from_parts(parts, body)
    };
    let response = app.clone().oneshot(request(false)).await.expect("response");
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let response = app.oneshot(request(true)).await.expect("response");
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn retrieve_sandbox_returns_provider_info() {
    let inventory = FakeInventory {
        response: SandboxListResponse {
            data: Vec::new(),
            meta: SandboxListMeta {
                provider_errors: Vec::new(),
            },
        },
        lookup: Ok(SandboxInfo {
            provider: "daytona".to_string(),
            status: SandboxStatus {
                id: "sb-1".to_string(),
                state: SandboxState::Running,
                provider_state: String::new(),
                name: None,
                error_reason: None,
                resources: None,
                sandbox_kind: None,
                region: None,
                image: None,
                network: None,
                workspace_ownership: None,
                snapshot: None,
                web_url: None,
                created_at: None,
                updated_at: None,
                labels: BTreeMap::new(),
            },
        }),
    };
    let sandbox = Arc::new(FakeSandbox::new("daytona", "/workspace/run_api"));
    let state = build_state(FakeRuns::new(), sandbox, inventory);
    let app = routes(state);

    let response = app
        .oneshot(build_request("GET", "/sandboxes/sb-1", None))
        .await
        .expect("response");
    assert_eq!(response.status(), StatusCode::OK);
    let body = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(json["provider"], "daytona");
    assert_eq!(json["status"]["id"], "sb-1");
    assert_eq!(json["status"]["state"], "running");
}

#[tokio::test]
async fn retrieve_sandbox_not_found() {
    let inventory = FakeInventory {
        response: SandboxListResponse {
            data: Vec::new(),
            meta: SandboxListMeta {
                provider_errors: Vec::new(),
            },
        },
        lookup: Err(InventoryLookupError::NotFound {
            id: "missing-id".to_string(),
        }),
    };
    let sandbox = Arc::new(FakeSandbox::new("daytona", "/workspace/run_api"));
    let state = build_state(FakeRuns::new(), sandbox, inventory);
    let app = routes(state);

    let request = build_request("GET", "/sandboxes/missing-id", None);
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let body = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(
        json["errors"][0]["detail"],
        "No provider found a Scarlett-managed sandbox with id 'missing-id'."
    );
}

#[tokio::test]
async fn retrieve_sandbox_duplicate_returns_conflict() {
    let inventory = FakeInventory {
        response: SandboxListResponse {
            data: Vec::new(),
            meta: SandboxListMeta {
                provider_errors: Vec::new(),
            },
        },
        lookup: Err(InventoryLookupError::Conflict {
            id: "sb-1".to_string(),
            providers: vec!["docker".to_string(), "daytona".to_string()],
        }),
    };
    let sandbox = Arc::new(FakeSandbox::new("daytona", "/workspace/run_api"));
    let state = build_state(FakeRuns::new(), sandbox, inventory);
    let app = routes(state);

    let request = build_request("GET", "/sandboxes/sb-1", None);
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let body = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(
        json["errors"][0]["detail"],
        "More than one provider matched sandbox id 'sb-1': docker, daytona."
    );
}

#[tokio::test]
async fn retrieve_sandbox_provider_error_returns_502() {
    let inventory = FakeInventory {
        response: SandboxListResponse {
            data: Vec::new(),
            meta: SandboxListMeta {
                provider_errors: Vec::new(),
            },
        },
        lookup: Err(InventoryLookupError::ProviderUnavailable {
            id: "sb-1".to_string(),
            errors: vec![ProviderError {
                provider: "docker".to_string(),
                message: "connection refused".to_string(),
            }],
        }),
    };
    let sandbox = Arc::new(FakeSandbox::new("daytona", "/workspace/run_api"));
    let state = build_state(FakeRuns::new(), sandbox, inventory);
    let app = routes(state);

    let request = build_request("GET", "/sandboxes/sb-1", None);
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
}

#[tokio::test]
async fn run_port_sandbox_not_created_returns_404() {
    let sandbox = Arc::new(FakeSandbox::new("daytona", "/workspace/run_api"));
    let state = Arc::new(SandboxPorts {
        runs: Arc::new(SandboxNotCreatedRuns),
        providers: Arc::new(FakeProvider {
            sandbox,
            fail_attach: false,
        }),
        inventory: Arc::new(empty_inventory()),
    });
    let app = routes(state);
    let request = build_request("GET", &format!("/runs/{}/sandbox", test_run_id()), None);
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let body = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(json["errors"][0]["detail"], "Run sandbox was not created.");
}

#[tokio::test]
async fn put_file_sandbox_not_created_returns_404() {
    let sandbox = Arc::new(FakeSandbox::new("daytona", "/workspace/run_api"));
    let state = Arc::new(SandboxPorts {
        runs: Arc::new(SandboxNotCreatedRuns),
        providers: Arc::new(FakeProvider {
            sandbox: sandbox.clone(),
            fail_attach: false,
        }),
        inventory: Arc::new(empty_inventory()),
    });
    let app = routes(state);
    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method("PUT")
        .uri(format!(
            "/runs/{}/sandbox/file?path=notes.txt",
            test_run_id()
        ))
        .body(Body::from("hello"))
        .expect("request");
    let (mut parts, body) = request.into_parts();
    parts.extensions.insert(user_principal());
    parts.extensions.insert(test_scope());
    let request = Request::from_parts(parts, body);

    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let body = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(json["errors"][0]["detail"], "Run sandbox was not created.");
    assert!(sandbox.files.lock().expect("lock").is_empty());
}

#[tokio::test]
async fn retrieve_run_sandbox_returns_details() {
    let mut runs = FakeRuns::new();
    runs.insert(
        &test_scope(),
        test_run_id(),
        RunProjection {
            sandbox: Some(make_record("daytona")),
            archived: false,
        },
    );
    let sandbox = Arc::new(FakeSandbox::new("daytona", "/workspace/run_api"));
    let state = build_state(runs, sandbox, empty_inventory());
    let app = routes(state);

    let request = build_request("GET", &format!("/runs/{}/sandbox", test_run_id()), None);
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::OK);
    let body = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(json["sandbox"]["provider"], "daytona");
    assert_eq!(json["status"]["id"], "sb-1");
    assert_eq!(json["status"]["state"], "running");
}

#[tokio::test]
async fn retrieve_run_sandbox_invalid_id_returns_400() {
    let sandbox = Arc::new(FakeSandbox::new("daytona", "/workspace/run_api"));
    let state = build_state(FakeRuns::new(), sandbox, empty_inventory());
    let app = routes(state);

    let request = build_request("GET", "/runs/not-a-ulid/sandbox", None);
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(json["errors"][0]["detail"], "Invalid run ID.");
}

#[tokio::test]
async fn list_services_groups_and_sorts_ports() {
    let mut runs = FakeRuns::new();
    runs.insert(
        &test_scope(),
        test_run_id(),
        RunProjection {
            sandbox: Some(make_record("daytona")),
            archived: false,
        },
    );
    let mut sandbox = FakeSandbox::new("daytona", "/workspace/run_api");
    sandbox.listeners = vec![
        ListeningPort {
            port: 22,
            address: "[::]:22".to_string(),
            process: None,
        },
        ListeningPort {
            port: 3000,
            address: "127.0.0.1:3000".to_string(),
            process: Some("node".to_string()),
        },
        ListeningPort {
            port: 3000,
            address: "[::]:3000".to_string(),
            process: Some("node".to_string()),
        },
    ];
    let state = build_state(runs, Arc::new(sandbox), empty_inventory());
    let app = routes(state);

    let request = build_request(
        "GET",
        &format!("/runs/{}/sandbox/services", test_run_id()),
        None,
    );
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::OK);
    let body = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    let data = json["data"].as_array().expect("data");
    assert_eq!(data.len(), 2);
    assert_eq!(data[0]["port"], 3000);
    assert_eq!(data[0]["preview_supported"], true);
    assert_eq!(data[0]["addresses"].as_array().expect("addresses").len(), 2);
    assert_eq!(data[1]["port"], 22);
    assert_eq!(data[1]["preview_supported"], false);
}

#[tokio::test]
async fn list_services_unsupported_provider_returns_501() {
    let mut runs = FakeRuns::new();
    runs.insert(
        &test_scope(),
        test_run_id(),
        RunProjection {
            sandbox: Some(make_record("local")),
            archived: false,
        },
    );
    let mut sandbox = FakeSandbox::new("local", "/workspace/run_api");
    sandbox.services_supported = false;
    let state = build_state(runs, Arc::new(sandbox), empty_inventory());
    let app = routes(state);

    let request = build_request(
        "GET",
        &format!("/runs/{}/sandbox/services", test_run_id()),
        None,
    );
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);
    let body = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(
        json["errors"][0]["detail"],
        "sandbox provider `local` does not support background services"
    );
}

#[tokio::test]
async fn vnc_preview_returns_shaped_url() {
    let mut runs = FakeRuns::new();
    runs.insert(
        &test_scope(),
        test_run_id(),
        RunProjection {
            sandbox: Some(make_record("daytona")),
            archived: false,
        },
    );
    let sandbox = Arc::new(FakeSandbox::new("daytona", "/workspace/run_api"));
    let state = build_state(runs, sandbox, empty_inventory());
    let app = routes(state);

    let request = build_request(
        "POST",
        &format!("/runs/{}/sandbox/vnc", test_run_id()),
        None,
    );
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::CREATED);
    let body = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(json["provider"], "daytona");
    assert_eq!(json["port"], 6080);
    assert_eq!(json["expires_in_secs"], 3600);
    let url = json["url"].as_str().expect("url");
    assert!(url.contains("/vnc.html"));
    assert!(url.contains("autoconnect=true"));
    assert!(url.contains("resize=scale"));
    assert!(url.contains("token=**redacted**"));
}

#[tokio::test]
async fn vnc_preview_non_daytona_returns_501() {
    let mut runs = FakeRuns::new();
    runs.insert(
        &test_scope(),
        test_run_id(),
        RunProjection {
            sandbox: Some(make_record("docker")),
            archived: false,
        },
    );
    let sandbox = Arc::new(FakeSandbox::new("docker", "/workspace/run_api"));
    let state = build_state(runs, sandbox, empty_inventory());
    let app = routes(state);

    let request = build_request(
        "POST",
        &format!("/runs/{}/sandbox/vnc", test_run_id()),
        None,
    );
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);
    let body = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(
        json["errors"][0]["detail"],
        "Sandbox provider does not support VNC previews."
    );
}

include!("sandboxes-tests-files.rs");

#[tokio::test]
async fn list_files_rejects_zero_depth() {
    let mut runs = FakeRuns::new();
    runs.insert(
        &test_scope(),
        test_run_id(),
        RunProjection {
            sandbox: Some(make_record("docker")),
            archived: false,
        },
    );
    let sandbox = Arc::new(FakeSandbox::new("docker", "/workspace/run_api"));
    let app = routes(build_state(runs, sandbox.clone(), empty_inventory()));

    let request = build_request(
        "GET",
        &format!("/runs/{}/sandbox/files?path=.&depth=0", test_run_id()),
        None,
    );
    let response = app.clone().oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(json["errors"][0]["detail"], "depth must be at least 1.");
    assert_eq!(*sandbox.last_depth.lock().expect("lock"), None);
}

#[tokio::test]
async fn list_files_forwards_depth_without_clamping() {
    let mut runs = FakeRuns::new();
    runs.insert(
        &test_scope(),
        test_run_id(),
        RunProjection {
            sandbox: Some(make_record("docker")),
            archived: false,
        },
    );
    let sandbox = Arc::new(FakeSandbox::new("docker", "/workspace/run_api"));
    let app = routes(build_state(runs, sandbox.clone(), empty_inventory()));
    let request = build_request(
        "GET",
        &format!("/runs/{}/sandbox/files?path=.&depth=17", test_run_id()),
        None,
    );
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(*sandbox.last_depth.lock().expect("lock"), Some(17));
}

#[tokio::test]
async fn list_files_path_escape_rejected() {
    let (_directory, runs, sandbox) = file_fixture("docker");
    let state = build_state(runs, sandbox, empty_inventory());
    let app = routes(state);

    let request = build_request(
        "GET",
        &format!("/runs/{}/sandbox/files?path=../outside", test_run_id()),
        None,
    );
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn get_file_missing_returns_404() {
    let (_directory, runs, sandbox) = file_fixture("docker");
    let state = build_state(runs, sandbox, empty_inventory());
    let app = routes(state);

    let request = build_request(
        "GET",
        &format!("/runs/{}/sandbox/file?path=missing.txt", test_run_id()),
        None,
    );
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn put_file_archived_run_returns_409() {
    let (_directory, mut runs, sandbox) = file_fixture("docker");
    runs.insert(
        &test_scope(),
        test_run_id(),
        RunProjection {
            sandbox: Some(make_record_at(
                "docker",
                &sandbox.working_dir.to_string_lossy(),
            )),
            archived: true,
        },
    );
    let state = build_state(runs, sandbox, empty_inventory());
    let app = routes(state);

    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method("PUT")
        .uri(format!(
            "/runs/{}/sandbox/file?path=notes.txt",
            test_run_id()
        ))
        .header("content-type", "application/octet-stream")
        .body(Body::from("hello"))
        .expect("request");
    let (mut parts, body) = request.into_parts();
    parts.extensions.insert(user_principal());
    parts.extensions.insert(test_scope());
    let request = Request::from_parts(parts, body);
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn project_isolation_foreign_run_returns_404() {
    let mut runs = FakeRuns::new();
    runs.insert(
        &test_scope(),
        test_run_id(),
        RunProjection {
            sandbox: Some(make_record("docker")),
            archived: false,
        },
    );
    let sandbox = Arc::new(FakeSandbox::new("docker", "/workspace/run_api"));
    let state = build_state(runs, sandbox, empty_inventory());
    let app = routes(state);

    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method("GET")
        .uri(format!("/runs/{}/sandbox", test_run_id()))
        .header("x-scarlett-principal", "user")
        .header("x-scarlett-project", "default")
        .header("x-scarlett-org", "local")
        .body(Body::empty())
        .expect("request");
    let (mut parts, body) = request.into_parts();
    parts.extensions.insert(Principal::new(
        "local",
        "user",
        vec![test_project_id(), uuid::Uuid::from_u128(2)],
        Some(test_project_id()),
        crate::units::contract::PrincipalKind::Session {
            credential_id: uuid::Uuid::from_u128(3),
        },
    ));
    parts
        .extensions
        .insert(ProjectScope::new("local", uuid::Uuid::from_u128(2)));
    let request = Request::from_parts(parts, body);
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let body = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(json["errors"][0]["detail"], "Run not found.");
}
include!("sandboxes-tests-access.rs");
