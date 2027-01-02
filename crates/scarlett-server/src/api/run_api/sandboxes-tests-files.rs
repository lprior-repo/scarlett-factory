#[tokio::test]
async fn file_round_trip_put_then_get() {
    let (_directory, runs, sandbox) = file_fixture("docker");
    let state = build_state(runs, sandbox.clone(), empty_inventory());
    let app = routes(state);

    let put_request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method("PUT")
        .uri(format!(
            "/runs/{}/sandbox/file?path=notes.txt",
            test_run_id()
        ))
        .header("content-type", "application/octet-stream")
        .body(Body::from("hello"))
        .expect("request");
    let (mut parts, body) = put_request.into_parts();
    parts.extensions.insert(user_principal());
    parts.extensions.insert(test_scope());
    let put_request = Request::from_parts(parts, body);
    let put_response = app.clone().oneshot(put_request).await.expect("response");
    assert_eq!(put_response.status(), StatusCode::NO_CONTENT);

    let get_request = build_request(
        "GET",
        &format!("/runs/{}/sandbox/file?path=notes.txt", test_run_id()),
        None,
    );
    let get_response = app.oneshot(get_request).await.expect("response");
    assert_eq!(get_response.status(), StatusCode::OK);
    assert_eq!(
        get_response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("application/octet-stream")
    );
    let body = get_response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    assert_eq!(&body[..], b"hello");
}

#[tokio::test]
async fn path_escape_rejected_with_400() {
    let (_directory, runs, sandbox) = file_fixture("docker");
    let state = build_state(runs, sandbox.clone(), empty_inventory());
    let app = routes(state);

    let put_request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method("PUT")
        .uri(format!(
            "/runs/{}/sandbox/file?path=../outside.txt",
            test_run_id()
        ))
        .header("content-type", "application/octet-stream")
        .body(Body::from("x"))
        .expect("request");
    let (mut parts, body) = put_request.into_parts();
    parts.extensions.insert(user_principal());
    parts.extensions.insert(test_scope());
    let put_request = Request::from_parts(parts, body);
    let put_response = app.clone().oneshot(put_request).await.expect("response");
    assert_eq!(put_response.status(), StatusCode::BAD_REQUEST);
    let body = put_response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(
        json["errors"][0]["detail"],
        "Path escapes the sandbox working directory."
    );

    let files = sandbox.files.lock().expect("lock");
    assert!(
        !files
            .keys()
            .any(|path| path.to_string_lossy().contains("outside"))
    );
}

#[tokio::test]
async fn sandbox_file_absolute_path_escape_rejected_by_provider() {
    let (_directory, runs, sandbox) = file_fixture("docker");
    let state = build_state(runs, sandbox.clone(), empty_inventory());
    let app = routes(state);
    let escaped = "/outside/passwd";

    for uri in [
        format!("/runs/{}/sandbox/files?path={escaped}", test_run_id()),
        format!("/runs/{}/sandbox/file?path={escaped}", test_run_id()),
    ] {
        let response = app
            .clone()
            .oneshot(build_request("GET", &uri, None))
            .await
            .expect("response");
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{uri}");
    }

    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method("PUT")
        .uri(format!(
            "/runs/{}/sandbox/file?path={escaped}",
            test_run_id()
        ))
        .header("content-type", "application/octet-stream")
        .body(Body::from("x"))
        .expect("request");
    let (mut parts, body) = request.into_parts();
    parts.extensions.insert(user_principal());
    parts.extensions.insert(test_scope());
    let request = Request::from_parts(parts, body);
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert!(sandbox.files.lock().expect("lock").is_empty());
}

#[tokio::test]
async fn list_files_returns_sorted_entries() {
    let (_directory, runs, sandbox) = file_fixture("docker");
    {
        let mut files = sandbox.files.lock().expect("lock");
        files.insert(
            sandbox.working_dir.join("README.md"),
            b"hello world".to_vec(),
        );
        files.insert(sandbox.working_dir.join("notes.txt"), b"notes".to_vec());
    }
    let state = build_state(runs, sandbox, empty_inventory());
    let app = routes(state);

    let request = build_request(
        "GET",
        &format!("/runs/{}/sandbox/files?path=.", test_run_id()),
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
    assert!(data.len() >= 2);
    let names: Vec<_> = data
        .iter()
        .map(|e| e["name"].as_str().expect("name"))
        .collect();
    assert!(names.contains(&"README.md"));
    assert!(names.contains(&"notes.txt"));
}
