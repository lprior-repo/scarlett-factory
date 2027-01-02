use super::*;
#[tokio::test]
async fn invalid_controller_thread_switch_does_not_open_a_live_stream() -> TestResult {
    use crate::units::agent_controller::{
        lifecycle,
        test_support::{has_live_stream, registry, storage_at, subscribe_controller_stream},
        thread_switch,
    };
    use axum::routing::post;
    use std::sync::Arc;

    let fx = fixture().await?;
    let session = "mounted-thread-switch-refusal-session";
    let current = session;
    sqlx::query(
        r#"INSERT INTO scarlett_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
           VALUES ($1, 'local', 'Switch refusal current', jsonb_build_object('factorySessionId', $2::text), now() AT TIME ZONE 'UTC', now() AT TIME ZONE 'UTC', now(), now())"#,
    )
    .bind(current)
    .bind(session)
    .execute(&fx.pool)
    .await?;

    let mut storage = storage_at(&fx.url);
    storage.pool = fx.pool.clone();
    let registry = Arc::new(registry());
    let mut startup_headers = HeaderMap::new();
    startup_headers.insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("application/json"),
    );
    let started = lifecycle::handle(
        &registry,
        &storage,
        "code",
        Some(&json!({"sessionId":session,"resourceId":"local","threadId":current})),
        false,
        &startup_headers,
        None,
    )
    .await;
    assert_eq!(started.status(), StatusCode::OK);
    assert!(!has_live_stream(&registry, session).await);

    const PATH: &str =
        "/api/agent-controller/code/sessions/mounted-thread-switch-refusal-session/thread";
    let route_registry = Arc::clone(&registry);
    let route_storage = storage.clone();
    let route_session = session.to_owned();
    let router = Router::new().route(
        PATH,
        post(
            move |headers: HeaderMap, axum::Json(body): axum::Json<Value>| {
                let registry = Arc::clone(&route_registry);
                let storage = route_storage.clone();
                let session = route_session.clone();
                async move {
                    thread_switch::handle(
                        &registry,
                        &storage,
                        "code",
                        &session,
                        Some(&body),
                        &headers,
                        None,
                    )
                    .await
                }
            },
        ),
    );

    let (status, refusal) = send(
        &router,
        Method::POST,
        PATH,
        Some(json!({"threadId":"mounted-thread-switch-missing-target"})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{refusal}");
    assert_eq!(registry.thread_for(session).await.as_deref(), Some(current));
    assert!(
        !has_live_stream(&registry, session).await,
        "refused target must not materialize a live session stream"
    );
    let binding: Option<String> = sqlx::query_scalar(
        "SELECT metadata->>'factorySessionId' FROM scarlett_threads WHERE id = $1",
    )
    .bind(current)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(binding.as_deref(), Some(session));

    let target = "mounted-thread-switch-valid-target";
    sqlx::query(
        r#"INSERT INTO scarlett_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
           VALUES ($1, 'local', 'Switch target', '{}', now() AT TIME ZONE 'UTC', now() AT TIME ZONE 'UTC', now(), now())"#,
    )
    .bind(target)
    .execute(&fx.pool)
    .await?;
    let mut subscription = subscribe_controller_stream(&registry, &storage, session).await?;
    let mut context = std::task::Context::from_waker(std::task::Waker::noop());
    while matches!(
        subscription.poll_frame(std::time::Instant::now(), &mut context),
        std::task::Poll::Ready(Some(_))
    ) {}

    let (status, switched) = send(
        &router,
        Method::POST,
        PATH,
        Some(json!({"threadId":target})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{switched}");
    assert_eq!(registry.thread_for(session).await.as_deref(), Some(target));
    let mut messages = Vec::new();
    while let std::task::Poll::Ready(Some(frame)) =
        subscription.poll_frame(std::time::Instant::now(), &mut context)
    {
        if let Some(data) = frame.as_str().strip_prefix("data: ")
            && let Ok(message) = serde_json::from_str::<Value>(data)
        {
            messages.push(message);
        }
    }
    assert!(messages.contains(&json!({
        "type":"thread_changed",
        "threadId":target,
        "previousThreadId":current
    })));

    Ok(())
}

#[tokio::test]
async fn clone_binding_prepare_failure_rolls_back_before_retry() -> TestResult {
    use crate::units::agent_controller::{
        lifecycle,
        test_support::{registry, storage_at},
        thread_clone::handle,
    };
    use axum::routing::post;
    use std::sync::Arc;

    let fx = fixture().await?;
    let source = "mounted-clone-copy-rollback-source";
    let session = source;
    let source_message = "mounted-clone-copy-rollback-message";
    sqlx::query(
        r#"INSERT INTO scarlett_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
           VALUES ($1, 'local', 'Copy rollback source', jsonb_build_object('factorySessionId', $2::text), now() AT TIME ZONE 'UTC', now() AT TIME ZONE 'UTC', now(), now())"#,
    )
    .bind(source)
    .bind(session)
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO scarlett_messages (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId")
           VALUES ($1, $2, '{"format":2,"parts":[{"type":"text","text":"Keep source"}]}', 'user', 'text', now() AT TIME ZONE 'UTC', now(), 'local')"#,
    )
    .bind(source_message)
    .bind(source)
    .execute(&fx.pool)
    .await?;

    let mut storage = storage_at(&fx.url);
    storage.pool = fx.pool.clone();
    let registry = Arc::new(registry());
    let mut startup_headers = HeaderMap::new();
    startup_headers.insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("application/json"),
    );
    let started = lifecycle::handle(
        &registry,
        &storage,
        "code",
        Some(&json!({"sessionId": session, "resourceId": "local", "threadId": source})),
        false,
        &startup_headers,
        None,
    )
    .await;
    assert_eq!(started.status(), StatusCode::OK);

    let other_resource = "mounted-clone-foreign-resource";
    let foreign_source = "mounted-clone-foreign-source";
    sqlx::query(
        r#"INSERT INTO scarlett_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
           VALUES ($1, $2, 'Foreign source', '{}', now() AT TIME ZONE 'UTC', now() AT TIME ZONE 'UTC', now(), now())"#,
    )
    .bind(foreign_source)
    .bind(other_resource)
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        "CREATE FUNCTION reject_clone_binding_prepare() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.metadata->'clone'->>'sourceThreadId' = 'mounted-clone-copy-rollback-source' THEN NEW.metadata := NEW.metadata || '{\"forkedSubagent\":true}'::jsonb; END IF; RETURN NEW; END; $$",
    )
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        "CREATE TRIGGER reject_clone_binding_prepare BEFORE INSERT ON scarlett_threads FOR EACH ROW EXECUTE FUNCTION reject_clone_binding_prepare()",
    )
    .execute(&fx.pool)
    .await?;

    let route_registry = Arc::clone(&registry);
    let route_storage = storage.clone();
    let route_session = session.to_owned();
    let path =
        "/api/agent-controller/code/sessions/mounted-clone-copy-rollback-source/threads/clone";
    let router = Router::new().route(
        path,
        post(move |headers: HeaderMap, body: Bytes| {
            let registry = Arc::clone(&route_registry);
            let storage = route_storage.clone();
            let session = route_session.clone();
            async move {
                handle(
                    &storage,
                    &registry,
                    "code",
                    &session,
                    Some(&body),
                    &headers,
                    None,
                )
                .await
            }
        }),
    );

    for invalid_source in ["mounted-clone-missing-source", foreign_source] {
        let (status, error) = send(
            &router,
            Method::POST,
            path,
            Some(json!({"sourceThreadId": invalid_source})),
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{error}");
        assert!(error["error"].as_str().is_some());
        assert_eq!(registry.thread_for(session).await.as_deref(), Some(source));
        let source_binding: Option<String> = sqlx::query_scalar(
            "SELECT metadata->>'factorySessionId' FROM scarlett_threads WHERE id = $1",
        )
        .bind(source)
        .fetch_one(&fx.pool)
        .await?;
        assert_eq!(source_binding.as_deref(), Some(session));
        let clone_count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM scarlett_threads WHERE metadata->'clone'->>'sourceThreadId' = $1",
        )
        .bind(source)
        .fetch_one(&fx.pool)
        .await?;
        assert_eq!(clone_count, 0, "invalid source must not create a clone");
    }

    let (status, failed_clone) = send(
        &router,
        Method::POST,
        path,
        Some(json!({"sourceThreadId": source, "title": "Failed title"})),
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{failed_clone}");
    assert_eq!(registry.thread_for(session).await.as_deref(), Some(source));
    let source_binding: Option<String> = sqlx::query_scalar(
        "SELECT metadata->>'factorySessionId' FROM scarlett_threads WHERE id = $1",
    )
    .bind(source)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(source_binding.as_deref(), Some(session));
    let clone_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scarlett_threads WHERE metadata->>'factorySessionId' = $1 AND metadata->'clone'->>'sourceThreadId' = $2",
    )
    .bind(session)
    .bind(source)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(
        clone_count, 0,
        "failed clone write must roll back the inserted clone"
    );
    let messages_after_refusal: i64 = sqlx::query_scalar("SELECT count(*) FROM scarlett_messages")
        .fetch_one(&fx.pool)
        .await?;
    assert_eq!(
        messages_after_refusal, 1,
        "failed transaction must not leave copied messages"
    );

    sqlx::query("DROP TRIGGER reject_clone_binding_prepare ON scarlett_threads")
        .execute(&fx.pool)
        .await?;
    sqlx::query("DROP FUNCTION reject_clone_binding_prepare()")
        .execute(&fx.pool)
        .await?;

    let (status, retried) = send(
        &router,
        Method::POST,
        path,
        Some(json!({"sourceThreadId": source, "title": "Different retry title"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{retried}");
    let clone_id = retried["id"]
        .as_str()
        .ok_or("retry response omitted clone id")?;
    assert_eq!(
        registry.thread_for(session).await.as_deref(),
        Some(clone_id)
    );
    let source_binding: Option<String> = sqlx::query_scalar(
        "SELECT metadata->>'factorySessionId' FROM scarlett_threads WHERE id = $1",
    )
    .bind(source)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(
        source_binding, None,
        "previous thread marker must be cleared"
    );
    let clone_binding: Option<String> = sqlx::query_scalar(
        "SELECT metadata->>'factorySessionId' FROM scarlett_threads WHERE id = $1",
    )
    .bind(clone_id)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(clone_binding.as_deref(), Some(session));
    let clone_title: String =
        sqlx::query_scalar("SELECT title FROM scarlett_threads WHERE id = $1")
            .bind(clone_id)
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(clone_title, "Different retry title");
    assert_eq!(retried["title"], "Different retry title");
    let matching: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scarlett_threads WHERE metadata->>'factorySessionId' = $1 AND metadata->'clone'->>'sourceThreadId' = $2",
    )
    .bind(session)
    .bind(source)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(matching, 1, "retry must leave one committed clone");
    let messages: i64 = sqlx::query_scalar("SELECT count(*) FROM scarlett_messages")
        .fetch_one(&fx.pool)
        .await?;
    assert_eq!(messages, 2, "retry must not copy history twice");
    let preserved: String =
        sqlx::query_scalar("SELECT id FROM scarlett_messages WHERE thread_id = $1")
            .bind(source)
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(preserved, source_message);
    Ok(())
}

#[tokio::test]
async fn workspace_draft_resumes_before_its_first_message() -> TestResult {
    let fx = fixture().await?;
    let project = "00000000-0000-4000-8000-000000000092";
    sqlx::query("INSERT INTO projects (id, org_id, created_by, name, model_scope, created_at, updated_at) VALUES ($1::uuid, 'local', 'local', 'Workspace draft', 'factory', now(), now())")
        .bind(project).execute(&fx.pool).await?;
    let thread = "new-workspace-thread";
    let (status, started) = send(
        &catalog_router(&fx),
        Method::POST,
        "/api/agent-controller/code/sessions",
        Some(json!({"sessionId":project,"threadId":thread})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{started}");
    let (status, resumed) = send(
        &catalog_router(&fx),
        Method::GET,
        &format!("/api/agent-controller/code/sessions/{project}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{resumed}");
    assert_eq!(resumed["threadId"], thread);
    assert_eq!(resumed["resourceId"], project);
    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .uri(format!(
            "/api/agent-controller/code/sessions/{project}/stream"
        ))
        .header("origin", "http://localhost")
        .header(header::HOST, "localhost")
        .body(Body::empty())?;
    let stream = timeout(Duration::from_secs(5), catalog_router(&fx).oneshot(request)).await??;
    assert_eq!(stream.status(), StatusCode::OK);
    assert_eq!(stream.headers()[header::CONTENT_TYPE], "text/event-stream");
    Ok(())
}

#[tokio::test]
async fn explicit_model_choices_are_independent_across_cloned_threads() -> TestResult {
    const PROJECT: &str = "00000000-0000-4000-8000-000000000091";
    let fx = fixture().await?;
    let router = catalog_router(&fx);
    sqlx::query("INSERT INTO projects (id, org_id, created_by, name, model_scope, created_at, updated_at) VALUES ($1::uuid, 'local', 'local', 'Thread selection', 'factory', now(), now())")
        .bind(PROJECT).execute(&fx.pool).await?;
    let path = format!("/api/agent-controller/code/sessions/{PROJECT}");
    let source = "mounted-controllerthreads-model-source";
    let (status, started) = send(
        &router,
        Method::POST,
        "/api/agent-controller/code/sessions",
        Some(json!({"sessionId":PROJECT,"resourceId":PROJECT,"threadId":source})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{started}");
    let selection = |thread: &str, model: &str| {
        json!({
            "resourceId":PROJECT, "sessionId":PROJECT, "threadId":thread,
            "selection":{"kind":"model", "modelId":model, "thinkingLevel":"low"}
        })
    };
    let first = "local-5090/qwen4-35b-a3b";
    let second = "local-3090/qwen4-35b-a3b";
    // A model can only be chosen from a provider that is installed.
    for (index, provider) in ["local-5090", "local-3090"].into_iter().enumerate() {
        sqlx::query("INSERT INTO custom_providers (id,org_id,created_by,provider_id,name,url,auth_scheme,models,created_at,updated_at) VALUES ($1::uuid,'local','local',$2,$2,'http://127.0.0.1:1/v1','bearer','[]'::jsonb,now(),now())")
            .bind(format!("00000000-0000-4000-8000-00000000009{}", index + 2))
            .bind(provider)
            .execute(&fx.pool)
            .await?;
    }
    let (status, saved) = send(
        &router,
        Method::PUT,
        "/web/config/session-model",
        Some(selection(source, first)),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let (status, cloned) = send(
        &router,
        Method::POST,
        &format!("{path}/threads/clone"),
        Some(json!({"sourceThreadId":source})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{cloned}");
    let copy = cloned["id"].as_str().ok_or("clone response omitted id")?;
    let (status, saved) = send(
        &router,
        Method::PUT,
        "/web/config/session-model",
        Some(selection(copy, second)),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let (status, rejected) = send(
        &router,
        Method::PUT,
        "/web/config/session-model",
        Some(selection(source, second)),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{rejected}");
    assert_eq!(rejected["error"], "session_thread_mismatch");
    for (thread, model) in [(source, first), (copy, second)] {
        let (status, switched) = send(
            &router,
            Method::POST,
            &format!("{path}/thread"),
            Some(json!({"threadId":thread})),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{switched}");
        let (status, state) = send(&router, Method::GET, &path, None).await?;
        assert_eq!(status, StatusCode::OK, "{state}");
        assert_eq!(state["threadId"], thread);
        assert_eq!(state["modelId"], model);
    }
    Ok(())
}

#[tokio::test]
async fn controller_thread_clone_owner_delete_and_relist_lifecycle() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let session_id = "mounted-controllerthreads-session";
    let source_id = "mounted-controllerthreads-source";

    let (status, created) = send(
        &router,
        Method::POST,
        "/api/agent-controller/code/sessions",
        Some(json!({
            "sessionId": session_id,
            "resourceId": "local",
            "threadId": source_id
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["threadId"], source_id);

    let source_message_id = "mounted-controllerthreads-source-message";
    let source_message_content =
        json!({"format":2,"parts":[{"type":"text","text":"Question in the source thread"}]});
    sqlx::query(
        r#"INSERT INTO scarlett_messages (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId")
           VALUES ($1, $2, $3, 'user', 'text', now() AT TIME ZONE 'UTC', now(), 'local')"#,
    )
    .bind(source_message_id)
    .bind(source_id)
    .bind(source_message_content.to_string())
    .execute(&fx.pool)
    .await?;

    let (status, cloned) = send(
        &router,
        Method::POST,
        &format!("/api/agent-controller/code/sessions/{session_id}/threads/clone"),
        Some(json!({
            "sourceThreadId": source_id,
            "title": "Mounted conversation copy"
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{cloned}");
    assert_eq!(cloned["title"], "Mounted conversation copy");
    assert_eq!(cloned["resourceId"], "local");
    let clone_id = cloned["id"].as_str().ok_or("clone response omitted id")?;
    assert_ne!(clone_id, source_id);

    let (status, clone_history) = send(
        &router,
        Method::GET,
        &format!("/api/agent-controller/code/sessions/{session_id}/threads/{clone_id}/messages"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{clone_history}");
    assert_eq!(clone_history["total"], 1);
    assert_eq!(clone_history["messages"].as_array().map(Vec::len), Some(1));
    assert_ne!(clone_history["messages"][0]["id"], source_message_id);
    assert_eq!(clone_history["messages"][0]["threadId"], clone_id);
    assert_eq!(clone_history["messages"][0]["resourceId"], "local");
    assert_eq!(clone_history["messages"][0]["role"], "user");
    assert_eq!(
        clone_history["messages"][0]["content"],
        source_message_content
    );

    let (status, listed) = send(
        &router,
        Method::GET,
        &format!("/api/agent-controller/code/sessions/{session_id}/threads"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed["threads"].as_array().map(Vec::len), Some(2));
    let mut thread_ids = listed["threads"]
        .as_array()
        .ok_or("thread list omitted threads")?
        .iter()
        .filter_map(|thread| thread["id"].as_str())
        .collect::<Vec<_>>();
    thread_ids.sort_unstable();
    let mut expected_ids = [source_id, clone_id];
    expected_ids.sort_unstable();
    assert_eq!(thread_ids.as_slice(), expected_ids.as_slice());
    assert!(
        listed["threads"]
            .as_array()
            .and_then(|threads| threads.iter().find(|thread| thread["id"] == clone_id))
            .is_some_and(|thread| thread["title"] == "Mounted conversation copy")
    );

    let (status, owner) = send(
        &router,
        Method::POST,
        &format!("/api/agent-controller/code/sessions/{session_id}/threads/{source_id}/owner"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{owner}");
    assert_eq!(owner, json!({"ok": true, "ownerId": "local"}));
    let stored_metadata: Value =
        sqlx::query_scalar(r#"SELECT metadata FROM scarlett_threads WHERE id = $1"#)
            .bind(source_id)
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(stored_metadata["ownerId"], "local");
    let cloned_metadata: Value =
        sqlx::query_scalar(r#"SELECT metadata FROM scarlett_threads WHERE id = $1"#)
            .bind(clone_id)
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(cloned_metadata["ownerId"], "scarlett-code");
    assert_eq!(cloned_metadata["factorySessionId"], session_id);
    assert_eq!(cloned_metadata["clone"]["sourceThreadId"], source_id);

    let (status, default_clone) = send(
        &router,
        Method::POST,
        &format!("/api/agent-controller/code/sessions/{session_id}/threads/clone"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{default_clone}");
    assert_eq!(default_clone["title"], "Clone of Mounted conversation copy");
    let default_clone_id = default_clone["id"]
        .as_str()
        .ok_or("default clone omitted id")?;
    let default_clone_metadata: Value =
        sqlx::query_scalar(r#"SELECT metadata FROM scarlett_threads WHERE id = $1"#)
            .bind(default_clone_id)
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(default_clone_metadata["clone"]["sourceThreadId"], clone_id);

    let state_rows = r#"SELECT count(*) FROM scarlett_thread_state WHERE "threadId" = $1"#;
    for thread in [source_id, clone_id] {
        sqlx::query(
            r#"INSERT INTO scarlett_thread_state ("threadId", type, value, "createdAt", "updatedAt")
               VALUES ($1, 'task', '[]'::jsonb, now(), now())"#,
        )
        .bind(thread)
        .execute(&fx.pool)
        .await?;
    }
    let (status, deleted_source) = send(
        &router,
        Method::DELETE,
        &format!("/api/agent-controller/code/sessions/{session_id}/threads/{source_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{deleted_source}");
    assert_eq!(deleted_source, json!({"ok": true}));
    for (thread, kept) in [(source_id, 0_i64), (clone_id, 1)] {
        let rows: i64 = sqlx::query_scalar(state_rows)
            .bind(thread)
            .fetch_one(&fx.pool)
            .await?;
        assert_eq!(rows, kept, "{thread}");
    }
    let (status, repeated_delete) = send(
        &router,
        Method::DELETE,
        &format!("/api/agent-controller/code/sessions/{session_id}/threads/{source_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{repeated_delete}");
    assert_eq!(repeated_delete, json!({"error":"Thread not found"}));

    let missing_thread_path = format!(
        "/api/agent-controller/code/sessions/{session_id}/threads/mounted-controllerthreads-missing"
    );
    let (status, missing_delete) =
        send(&router, Method::DELETE, &missing_thread_path, None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing_delete}");
    assert_eq!(missing_delete, json!({"error":"Thread not found"}));

    let foreign_thread_id = "mounted-controllerthreads-foreign";
    sqlx::query(
        r#"INSERT INTO scarlett_threads (id,"resourceId",title,metadata,"createdAt","updatedAt")
           VALUES ($1,'other-resource','Foreign thread','{}'::jsonb,now(),now())"#,
    )
    .bind(foreign_thread_id)
    .execute(&fx.pool)
    .await?;
    let foreign_message_id = "mounted-controllerthreads-foreign-message";
    sqlx::query(
        r#"INSERT INTO scarlett_messages (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId")
           VALUES ($1, $2, '{"parts":[{"type":"text","text":"Foreign child"}]}', 'user', 'text', now() AT TIME ZONE 'UTC', now(), 'other-resource')"#,
    )
    .bind(foreign_message_id)
    .bind(foreign_thread_id)
    .execute(&fx.pool)
    .await?;
    let (status, foreign_delete) = send(
        &router,
        Method::DELETE,
        &format!("/api/agent-controller/code/sessions/{session_id}/threads/{foreign_thread_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{foreign_delete}");
    assert_eq!(foreign_delete, json!({"error":"Thread not found"}));
    let foreign_thread: Option<(String, String)> =
        sqlx::query_as(r#"SELECT "resourceId", title FROM scarlett_threads WHERE id = $1"#)
            .bind(foreign_thread_id)
            .fetch_optional(&fx.pool)
            .await?;
    assert_eq!(
        foreign_thread,
        Some(("other-resource".to_owned(), "Foreign thread".to_owned()))
    );
    let foreign_message: Option<(String, String)> =
        sqlx::query_as(r#"SELECT thread_id, "resourceId" FROM scarlett_messages WHERE id = $1"#)
            .bind(foreign_message_id)
            .fetch_optional(&fx.pool)
            .await?;
    assert_eq!(
        foreign_message,
        Some((foreign_thread_id.to_owned(), "other-resource".to_owned()))
    );

    let (status, missing_session) = send(
        &router,
        Method::DELETE,
        "/api/agent-controller/code/sessions/mounted-controllerthreads-missing-session/threads/mounted-controllerthreads-missing",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing_session}");
    assert_eq!(
        missing_session["error"],
        "No session \"mounted-controllerthreads-missing-session\" has been started. Create it with POST /agent-controller/:controllerId/sessions first."
    );

    let (status, clone_history_after_source_delete) = send(
        &router,
        Method::GET,
        &format!("/api/agent-controller/code/sessions/{session_id}/threads/{clone_id}/messages"),
        None,
    )
    .await?;
    assert_eq!(
        status,
        StatusCode::OK,
        "{clone_history_after_source_delete}"
    );
    assert_eq!(clone_history_after_source_delete["total"], 1);
    assert_eq!(
        clone_history_after_source_delete["messages"][0]["role"],
        "user"
    );
    assert_eq!(
        clone_history_after_source_delete["messages"][0]["content"],
        source_message_content
    );

    let (status, remaining) = send(
        &router,
        Method::GET,
        &format!("/api/agent-controller/code/sessions/{session_id}/threads"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{remaining}");
    assert_eq!(remaining["threads"].as_array().map(Vec::len), Some(2));
    assert!(
        remaining["threads"]
            .as_array()
            .is_some_and(|threads| threads.iter().any(|thread| thread["id"] == clone_id))
    );
    assert!(remaining["threads"].as_array().is_some_and(|threads| {
        threads
            .iter()
            .any(|thread| thread["id"] == default_clone_id)
    }));

    let (status, deleted_clone) = send(
        &router,
        Method::DELETE,
        &format!("/api/agent-controller/code/sessions/{session_id}/threads/{default_clone_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{deleted_clone}");
    assert_eq!(deleted_clone, json!({"ok": true}));
    let (status, remaining_clone) = send(
        &router,
        Method::GET,
        &format!("/api/agent-controller/code/sessions/{session_id}/threads"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{remaining_clone}");
    assert_eq!(remaining_clone["threads"].as_array().map(Vec::len), Some(1));
    assert_eq!(remaining_clone["threads"][0]["id"], clone_id);

    let (status, deleted_active_clone) = send(
        &router,
        Method::DELETE,
        &format!("/api/agent-controller/code/sessions/{session_id}/threads/{clone_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{deleted_active_clone}");
    let (status, empty) = send(
        &router,
        Method::GET,
        &format!("/api/agent-controller/code/sessions/{session_id}/threads"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{empty}");
    assert_eq!(empty["threads"], json!([]));

    Ok(())
}

#[tokio::test]
async fn ma06_op11_clone_copies_messages_and_binds_the_new_thread() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let session = "**redacted**";
    let source = "agent_controller-op11-clone-source";
    let (status, created) = send(
        &router,
        Method::POST,
        "/api/agent-controller/code/sessions",
        Some(json!({"sessionId":session,"resourceId":"local","threadId":source})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    sqlx::query(
        r#"INSERT INTO scarlett_messages (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId")
           VALUES ('agent_controller-op11-message', $1, '{"format":2,"parts":[]}', 'user', 'text', now(), now(), 'local')"#,
    )
    .bind(source)
    .execute(&fx.pool)
    .await?;

    let (status, cloned) = send(
        &router,
        Method::POST,
        &format!("/api/agent-controller/code/sessions/{session}/threads/clone"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{cloned}");
    let clone = cloned["id"].as_str().ok_or("clone omitted id")?;
    assert_ne!(clone, source);
    let (status, overview) = send(
        &router,
        Method::GET,
        &format!("/api/agent-controller/code/sessions/{session}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{overview}");
    assert_eq!(overview["threadId"], clone);
    let copied: i64 =
        sqlx::query_scalar("SELECT count(*) FROM scarlett_messages WHERE thread_id = $1")
            .bind(clone)
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(copied, 1);
    Ok(())
}

#[tokio::test]
async fn ma06_op10_rename_switches_to_a_noncurrent_thread() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let session = "**redacted**";
    let current = "agent_controller-op10-rename-current";
    let other = "agent_controller-op10-rename-other";
    let (status, created) = send(
        &router,
        Method::POST,
        "/api/agent-controller/code/sessions",
        Some(json!({"sessionId":session,"resourceId":"local","threadId":current})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    sqlx::query(
        r#"INSERT INTO scarlett_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt")
           VALUES ($1, 'local', 'Other', '{}', now(), now())"#,
    )
    .bind(other)
    .execute(&fx.pool)
    .await?;

    let (status, renamed) = send(
        &router,
        Method::PUT,
        &format!("/api/agent-controller/code/sessions/{session}/threads/{other}"),
        Some(json!({"title":"Renamed other"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{renamed}");
    assert_eq!(renamed, json!({"ok":true}));
    let (status, overview) = send(
        &router,
        Method::GET,
        &format!("/api/agent-controller/code/sessions/{session}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{overview}");
    assert_eq!(overview["threadId"], other);
    let title: String = sqlx::query_scalar("SELECT title FROM scarlett_threads WHERE id = $1")
        .bind(other)
        .fetch_one(&fx.pool)
        .await?;
    assert_eq!(title, "Renamed other");
    Ok(())
}

#[tokio::test]
async fn ma06_op22_switch_updates_current_thread_and_rejects_missing() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let session = "**redacted**";
    let current = "agent_controller-op22-switch-current";
    let other = "agent_controller-op22-switch-other";
    let (status, created) = send(
        &router,
        Method::POST,
        "/api/agent-controller/code/sessions",
        Some(json!({"sessionId":session,"resourceId":"local","threadId":current})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    sqlx::query(
        r#"INSERT INTO scarlett_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt")
           VALUES ($1, 'local', 'Other', '{}', now(), now())"#,
    )
    .bind(other)
    .execute(&fx.pool)
    .await?;

    let (status, switched) = send(
        &router,
        Method::POST,
        &format!("/api/agent-controller/code/sessions/{session}/thread"),
        Some(json!({"threadId":other})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{switched}");
    assert_eq!(switched, json!({"ok":true}));
    let (status, overview) = send(
        &router,
        Method::GET,
        &format!("/api/agent-controller/code/sessions/{session}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{overview}");
    assert_eq!(overview["threadId"], other);

    let (status, missing) = send(
        &router,
        Method::POST,
        &format!("/api/agent-controller/code/sessions/{session}/thread"),
        Some(json!({"threadId":"agent_controller-op22-missing"})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
    assert_eq!(
        missing,
        json!({"error":"Thread not found: agent_controller-op22-missing"})
    );
    Ok(())
}
