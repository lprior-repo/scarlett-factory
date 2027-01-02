#[tokio::test]
async fn missing_auth_returns_401_before_payload_validation() {
    let sandbox = Arc::new(FakeSandbox::new("daytona", "/workspace/run_api"));
    let state = build_state(FakeRuns::new(), sandbox, empty_inventory());
    let app = routes(state);
    let id = test_run_id();
    let requests = [
        Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method("GET")
            .uri(format!("/runs/{id}/sandbox"))
            .body(Body::empty())
            .expect("request"),
        Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method("POST")
            .uri(format!("/runs/{id}/preview"))
            .header("content-type", "application/json")
            .body(Body::from("not json"))
            .expect("request"),
        Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method("GET")
            .uri(format!("/runs/{id}/sandbox/files"))
            .body(Body::empty())
            .expect("request"),
        Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method("GET")
            .uri(format!(
                "/runs/{id}/sandbox/files?depth=not-a-number&path=."
            ))
            .body(Body::empty())
            .expect("request"),
    ];

    for request in requests {
        let response = app.clone().oneshot(request).await.expect("response");
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let body = response
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes();
        let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
        assert_eq!(json["errors"][0]["detail"], "Authentication required.");
    }
}

#[tokio::test]
async fn worker_principal_refused_on_every_run_scoped_route() {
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
    let id = test_run_id();
    let requests = [
        (
            "POST",
            format!("/runs/{id}/preview"),
            Some(serde_json::json!({"port": 3000, "expires_in_secs": 60})),
        ),
        (
            "POST",
            format!("/runs/{id}/ssh"),
            Some(serde_json::json!({"ttl_minutes": 60})),
        ),
        ("GET", format!("/runs/{id}/sandbox"), None),
        ("GET", format!("/runs/{id}/sandbox/services"), None),
        ("POST", format!("/runs/{id}/sandbox/vnc"), None),
        ("GET", format!("/runs/{id}/sandbox/files?path=."), None),
        (
            "GET",
            format!("/runs/{id}/sandbox/file?path=notes.txt"),
            None,
        ),
        (
            "PUT",
            format!("/runs/{id}/sandbox/file?path=notes.txt"),
            None,
        ),
    ];

    for (method, uri, body) in requests {
        let request = build_request(method, &uri, body);
        let (mut parts, body) = request.into_parts();
        parts.extensions.insert(worker_principal(true));
        let request = Request::from_parts(parts, body);
        let response = app.clone().oneshot(request).await.expect("response");
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{method} {uri}");
    }
}

#[tokio::test]
async fn error_envelope_has_request_id() {
    let sandbox = Arc::new(FakeSandbox::new("daytona", "/workspace/run_api"));
    let state = build_state(FakeRuns::new(), sandbox, empty_inventory());
    let app = routes(state);

    let request = build_request("GET", "/runs/not-a-ulid/sandbox", None);
    let response = app.oneshot(request).await.expect("response");
    assert!(response.headers().contains_key("x-request-id"));
    let body = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert!(json["request_id"].is_string());
    assert!(json["errors"][0]["request_id"].is_string());
    assert_eq!(json["errors"][0]["status"], "400");
    assert_eq!(json["errors"][0]["title"], "Bad Request");
}

#[test]
fn ulid_round_trip() {
    let id = RunId::parse("01HY0000000000000000000000").expect("parse");
    assert_eq!(id.to_string(), "01HY0000000000000000000000");
}

#[test]
fn ulid_rejects_invalid() {
    assert!(RunId::parse("not-a-ulid").is_err());
    assert!(RunId::parse("01HY000000000000000000000").is_err());
    assert!(RunId::parse("01HY00000000000000000000000").is_err());
    assert!(RunId::parse("ZZHY0000000000000000000000").is_err());
    assert!(RunId::parse("80000000000000000000000000").is_err());
    assert!(RunId::parse("7ZZZZZZZZZZZZZZZZZZZZZZZZZ").is_ok());
    for alias in ["I", "i", "L", "l", "O", "o"] {
        let candidate = format!("01HY00000000000000000000{alias}0");
        assert!(RunId::parse(&candidate).is_err(), "{candidate}");
    }
    assert!(RunId::parse("01hy0000000000000000000000").is_ok());
}

#[test]
fn sandbox_status_serializes_nullable_and_additional_fields() {
    let mut status = FakeSandbox::new("docker", "/workspace/run_api").status;
    status.resources = Some(SandboxResources {
        cpu_cores: Some(2),
        memory_mb: None,
        disk_mb: Some(4096),
        gpus: None,
    });
    status.sandbox_kind = Some(SandboxKind::Container);
    status.network = Some(SandboxNetworkPolicy::Named(
        SandboxNetworkNamedPolicy::ProviderDefault,
    ));
    status.workspace_ownership = Some(SandboxWorkspaceOwnership::Managed);
    let json = serde_json::to_value(status).expect("json");
    assert_eq!(json["name"], serde_json::Value::Null);
    assert_eq!(json["resources"]["cpu_cores"], 2);
    assert_eq!(json["resources"]["memory_mb"], serde_json::Value::Null);
    assert_eq!(json["sandbox_kind"], "container");
    assert_eq!(json["network"], "provider_default");
    assert_eq!(json["workspace_ownership"], "managed");
}

#[test]
fn provider_path_resolution_preserves_remote_namespace() {
    let base = FsPath::new("/remote/workspace");
    assert!(resolve_fake_path(base, "../outside").is_err());
    assert!(resolve_fake_path(base, "foo/../../outside").is_err());
    assert!(resolve_fake_path(base, "/etc/passwd").is_err());
    assert_eq!(
        resolve_fake_path(base, "notes.txt").expect("ok"),
        base.join("notes.txt")
    );
    assert_eq!(
        resolve_fake_path(base, "./src/main.rs").expect("ok"),
        base.join("src/main.rs")
    );
    assert_eq!(
        resolve_fake_path(base, "sub/../notes.txt").expect("ok"),
        base.join("notes.txt")
    );
    assert_eq!(
        resolve_fake_path(base, "new.txt").expect("new upload"),
        base.join("new.txt")
    );
}

#[test]
fn vnc_url_shaping_idempotent() {
    let url = "https://preview.example.com/sb-1/6080?token=**redacted**&autoconnect=false&resize=fit&other=1";
    let result = vnc_viewer_url(url).expect("ok");
    assert!(result.contains("/vnc.html"));
    assert!(result.contains("autoconnect=true"));
    assert!(result.contains("resize=scale"));
    assert!(result.contains("token=**redacted**"));
    assert!(result.contains("other=1"));
    assert!(!result.contains("autoconnect=false"));
    assert!(!result.contains("resize=fit"));

    let result2 = vnc_viewer_url(&result).expect("ok");
    assert_eq!(result, result2);
}
