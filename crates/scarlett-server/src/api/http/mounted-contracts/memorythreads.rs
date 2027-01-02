use super::*;

#[tokio::test]
async fn memory_threads_create_and_list_are_scoped_to_the_requested_resource() -> TestResult {
    let fx = fixture().await?;
    let router = memory_router(&fx).await?;
    let threads = [
        ("mounted-memory-a", "local"),
        ("mounted-memory-b", "mounted-owner-b"),
    ];

    for (id, resource_id) in threads {
        let (status, created) = send(
            &router,
            Method::POST,
            "/api/memory/threads?agentId=code-agent",
            Some(json!({
                "threadId": id,
                "resourceId": resource_id,
                "title": format!("Thread for {resource_id}"),
                "metadata": {"source": "mounted-contract"}
            })),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{created}");
        assert_eq!(created["id"], id);
        assert_eq!(created["resourceId"], resource_id);
        assert_eq!(created["title"], format!("Thread for {resource_id}"));
        assert_eq!(created["metadata"]["source"], "mounted-contract");
    }

    let (status, conflicting_create) = send(
        &router,
        Method::POST,
        "/api/memory/threads?agentId=code-agent",
        Some(json!({
            "threadId": "mounted-memory-a",
            "resourceId": "mounted-owner-b",
            "title": "Foreign overwrite"
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{conflicting_create}");
    let create_one = send(
        &router,
        Method::POST,
        "/api/memory/threads?agentId=code-agent",
        Some(json!({"threadId":"mounted-memory-race","resourceId":"owner-a","title":"owner a"})),
    );
    let create_two = send(
        &router,
        Method::POST,
        "/api/memory/threads?agentId=code-agent",
        Some(json!({"threadId":"mounted-memory-race","resourceId":"owner-b","title":"owner b"})),
    );
    let (first, second) = tokio::join!(create_one, create_two);
    let first = first?;
    let second = second?;
    assert_eq!(
        usize::from(first.0 == StatusCode::OK) + usize::from(second.0 == StatusCode::OK),
        1
    );
    let rejected = if first.0 == StatusCode::OK {
        &second
    } else {
        &first
    };
    assert_eq!(rejected.0, StatusCode::FORBIDDEN);
    let (status, race_owner) = send(
        &router,
        Method::GET,
        "/api/memory/threads/mounted-memory-race",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{race_owner}");
    assert_eq!(
        race_owner["resourceId"],
        if first.0 == StatusCode::OK {
            "owner-a"
        } else {
            "owner-b"
        }
    );
    let (status, original) = send(
        &router,
        Method::GET,
        "/api/memory/threads/mounted-memory-a?resourceId=local",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{original}");
    assert_eq!(original["title"], "Thread for local");

    let (status, all_threads) = send(&router, Method::GET, "/api/memory/threads", None).await?;
    assert_eq!(status, StatusCode::OK, "{all_threads}");
    assert_eq!(all_threads["total"], 3, "{all_threads}");
    assert_eq!(
        all_threads["threads"]
            .as_array()
            .ok_or("missing all threads")?
            .len(),
        3
    );
    assert!(
        all_threads["threads"]
            .as_array()
            .ok_or("missing all threads")?
            .iter()
            .any(|thread| thread["resourceId"] == "mounted-owner-b")
    );
    let (status, local_threads) = send(
        &router,
        Method::GET,
        "/api/memory/threads?resourceId=local",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{local_threads}");
    assert_eq!(local_threads["total"], 1, "{local_threads}");
    assert_eq!(local_threads["threads"][0]["id"], "mounted-memory-a");

    for (id, resource_id) in threads {
        let (status, listing) = send(
            &router,
            Method::GET,
            &format!("/api/memory/threads?resourceId={resource_id}"),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{listing}");
        assert_eq!(listing["total"], 1, "{listing}");
        assert_eq!(
            listing["threads"]
                .as_array()
                .ok_or("missing threads")?
                .len(),
            1
        );
        assert_eq!(listing["threads"][0]["id"], id);
        assert_eq!(listing["threads"][0]["resourceId"], resource_id);

        let (status, detail) = send(
            &router,
            Method::GET,
            &format!("/api/memory/threads/{id}?resourceId={resource_id}"),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{detail}");
        assert_eq!(detail["id"], id);
        assert_eq!(detail["resourceId"], resource_id);

        let (status, mismatch) = send(
            &router,
            Method::GET,
            &format!("/api/memory/threads/{id}?resourceId=unrelated"),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::FORBIDDEN, "{mismatch}");
    }
    Ok(())
}

#[tokio::test]
async fn deleting_a_memory_thread_deletes_its_state() -> TestResult {
    let fx = fixture().await?;
    let router = memory_router(&fx).await?;
    let id = "mounted-memory-state";
    let (status, created) = send(
        &router,
        Method::POST,
        "/api/memory/threads?agentId=code-agent",
        Some(json!({"threadId":id,"resourceId":"local","title":"State"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    sqlx::query(
        r#"INSERT INTO scarlett_thread_state ("threadId", type, value, "createdAt", "updatedAt")
           VALUES ($1, 'task', '[]'::jsonb, now(), now())"#,
    )
    .bind(id)
    .execute(&fx.pool)
    .await?;
    let (status, deleted) = send(
        &router,
        Method::DELETE,
        &format!("/api/memory/threads/{id}?agentId=code-agent&resourceId=local"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    assert_eq!(deleted, json!({"result":"Thread deleted"}));
    let (status, missing) = send(
        &router,
        Method::GET,
        &format!("/api/memory/threads/{id}?agentId=code-agent&resourceId=local"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
    let rows: i64 =
        sqlx::query_scalar(r#"SELECT count(*) FROM scarlett_thread_state WHERE "threadId" = $1"#)
            .bind(id)
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(rows, 0);
    Ok(())
}

#[tokio::test]
async fn memory_thread_detail_and_patch_enforce_resource_ownership() -> TestResult {
    let fx = fixture().await?;
    let router = memory_router(&fx).await?;
    let id = "mounted-memory-owned-thread";
    let (status, created) = send(
        &router,
        Method::POST,
        "/api/memory/threads?agentId=code-agent",
        Some(json!({
            "threadId": id,
            "resourceId": "local",
            "title": "Original title",
            "metadata": {"keep": true}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");

    let (status, detail) = send(
        &router,
        Method::GET,
        &format!("/api/memory/threads/{id}?resourceId=local"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["id"], id);
    assert_eq!(detail["title"], "Original title");

    let (status, denied_detail) = send(
        &router,
        Method::GET,
        &format!("/api/memory/threads/{id}?resourceId=other"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{denied_detail}");

    let (status, default_scope_detail) = send(
        &router,
        Method::GET,
        &format!("/api/memory/threads/{id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{default_scope_detail}");

    let (status, denied_patch) = send(
        &router,
        Method::PATCH,
        &format!("/api/memory/threads/{id}?agentId=code-agent&resourceId=other"),
        Some(json!({"title": "Unauthorized title", "resourceId":"other"})),
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{denied_patch}");
    let mut owner_blocker = fx.pool.begin().await?;
    sqlx::query(r#"SELECT "resourceId" FROM scarlett_threads WHERE id=$1 FOR UPDATE"#)
        .bind(id)
        .execute(&mut *owner_blocker)
        .await?;
    let blocker_pid = sqlx::query_scalar::<_, i32>("SELECT pg_backend_pid()")
        .fetch_one(&mut *owner_blocker)
        .await?;
    let blocked_patch = tokio::spawn({
        let router = router.clone();
        let id = id.to_owned();
        async move {
            let request = Request::builder()
                .extension(crate::connection_metadata::loopback())
                .method(Method::PATCH)
                .uri(format!(
                    "/api/memory/threads/{id}?agentId=code-agent&resourceId=local"
                ))
                .header("host", "localhost")
                .header("origin", "http://localhost")
                .header("x-scarlett-project", V1_PROJECT)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"title":"Race patch","resourceId":"local"}).to_string(),
                ))
                .map_err(|error| error.to_string())?;
            let response = match router.oneshot(request).await {
                Ok(response) => response,
                Err(never) => match never {},
            };
            let status = response.status();
            let bytes = to_bytes(response.into_body(), 65_536)
                .await
                .map_err(|error| error.to_string())?;
            let body =
                serde_json::from_slice::<Value>(&bytes).map_err(|error| error.to_string())?;
            Ok::<_, String>((status, body))
        }
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let blocked: bool = sqlx::query_scalar(
                r#"SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE wait_event_type='Lock' AND query LIKE '%scarlett_threads WHERE id%' AND $1=ANY(pg_blocking_pids(pid)))"#,
            )
            .bind(blocker_pid)
            .fetch_one(&fx.pool)
            .await?;
            if blocked {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        Ok::<_, sqlx::Error>(())
    })
    .await??;
    sqlx::query(r#"UPDATE scarlett_threads SET "resourceId"='other' WHERE id=$1"#)
        .bind(id)
        .execute(&mut *owner_blocker)
        .await?;
    owner_blocker.commit().await?;
    let race_result = blocked_patch.await.map_err(std::io::Error::other)?;
    let (status, race_patch) = race_result.map_err(std::io::Error::other)?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{race_patch}");
    sqlx::query(r#"UPDATE scarlett_threads SET "resourceId"='local' WHERE id=$1"#)
        .bind(id)
        .execute(&fx.pool)
        .await?;

    let (status, denied_body_scope) = send(
        &router,
        Method::PATCH,
        &format!("/api/memory/threads/{id}?agentId=code-agent"),
        Some(json!({"title":"Unauthorized title","resourceId":"other"})),
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{denied_body_scope}");

    let (status, unchanged) = send(
        &router,
        Method::GET,
        &format!("/api/memory/threads/{id}?resourceId=local"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{unchanged}");
    assert_eq!(unchanged["title"], "Original title");
    assert_eq!(unchanged["metadata"], json!({"keep": true}));

    let (status, updated) = send(
        &router,
        Method::PATCH,
        &format!("/api/memory/threads/{id}?agentId=code-agent&resourceId=local"),
        Some(json!({"title": "Authorized title", "metadata": {"updated": true}, "resourceId":"local"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["id"], id);
    assert_eq!(updated["resourceId"], "local");
    assert_eq!(updated["title"], "Authorized title");
    assert_eq!(updated["metadata"], json!({"updated": true}));

    let (status, reloaded) = send(
        &router,
        Method::GET,
        &format!("/api/memory/threads/{id}?resourceId=local"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{reloaded}");
    assert_eq!(reloaded["title"], "Authorized title");
    assert_eq!(reloaded["metadata"], json!({"updated": true}));
    Ok(())
}

#[tokio::test]
async fn memory_working_memory_merge_atomically_persists_deep_updates() -> TestResult {
    let fx = fixture().await?;
    let router = memory_router(&fx).await?;
    let id = "mounted-memory-merge-thread";
    let resource = "mounted-memory-merge-resource";
    let (status, created) = send(
        &router,
        Method::POST,
        "/api/memory/threads?agentId=code-agent",
        Some(json!({"threadId":id,"resourceId":resource,"title":"Merge memory"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let schema = json!({
        "type":"object",
        "properties":{
            "profile":{"type":"object","properties":{"name":{"type":"string"},"city":{"type":"string"}}},
            "tags":{"type":"array"},
            "obsolete":{"type":"string"},
            "active":{"type":"boolean","default":true}
        }
    });
    let memory_config =
        json!({"workingMemory":{"enabled":true,"scope":"resource","schema":schema}});
    let encoded_config = url::form_urlencoded::byte_serialize(memory_config.to_string().as_bytes())
        .collect::<String>();
    let template_path = format!(
        "/api/memory/threads/{id}/working-memory?agentId=code-agent&resourceId={resource}&memoryConfig={encoded_config}"
    );
    let (status, template) = send(&router, Method::GET, &template_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{template}");
    assert_eq!(template["workingMemoryTemplate"]["format"], "json");
    assert_eq!(
        serde_json::from_str::<Value>(
            template["workingMemoryTemplate"]["content"]
                .as_str()
                .ok_or("missing JSON working memory template")?
        )?,
        json!({"active":true,"obsolete":"","profile":{"city":"","name":""},"tags":[]})
    );
    let request_path = format!("/api/memory/threads/{id}/working-memory?agentId=code-agent");
    let (status, first) = send(
        &router,
        Method::POST,
        &request_path,
        Some(json!({
            "workingMemory":r#"{"profile":{"name":"Ada","city":"London"},"tags":["first"],"obsolete":"remove me"}"#,
            "resourceId":resource,
            "memoryConfig":memory_config,
            "mode":"merge"
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{first}");
    let (status, second) = send(
        &router,
        Method::POST,
        &request_path,
        Some(json!({
            "workingMemory":r#"{"profile":{"city":"Paris"},"tags":["second"],"obsolete":null}"#,
            "resourceId":resource,
            "memoryConfig":memory_config,
            "mode":"merge"
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{second}");
    let (left, right) = tokio::join!(
        send(
            &router,
            Method::POST,
            &request_path,
            Some(
                json!({"workingMemory":r#"{"left":"kept"}"#,"resourceId":resource,"memoryConfig":memory_config,"mode":"merge"})
            ),
        ),
        send(
            &router,
            Method::POST,
            &request_path,
            Some(
                json!({"workingMemory":r#"{"right":"kept"}"#,"resourceId":resource,"memoryConfig":memory_config,"mode":"merge"})
            ),
        ),
    );
    let (left_status, left_response) = left?;
    let (right_status, right_response) = right?;
    assert_eq!(left_status, StatusCode::OK, "{left_response}");
    assert_eq!(right_status, StatusCode::OK, "{right_response}");
    let stored = sqlx::query_scalar::<_, Option<String>>(
        r#"SELECT "workingMemory" FROM scarlett_resources WHERE id=$1"#,
    )
    .bind(resource)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(
        stored.and_then(|raw| serde_json::from_str::<Value>(&raw).ok()),
        Some(
            json!({"profile":{"name":"Ada","city":"Paris"},"tags":["second"],"left":"kept","right":"kept"})
        )
    );
    Ok(())
}

#[tokio::test]
async fn resource_working_memory_round_trips_without_resource_id_and_stays_owner_scoped()
-> TestResult {
    let fx = fixture().await?;
    let router = memory_router(&fx).await?;
    let threads = [
        (
            "mounted-memory-wm-owner-a-thread",
            "mounted-memory-wm-owner-a",
            "owner A memory",
        ),
        (
            "mounted-memory-wm-owner-b-thread",
            "mounted-memory-wm-owner-b",
            "owner B memory",
        ),
    ];
    let memory_config = json!({"workingMemory":{"enabled":true,"scope":"resource"}});
    let encoded_config = url::form_urlencoded::byte_serialize(memory_config.to_string().as_bytes())
        .collect::<String>();

    for &(id, resource_id, expected) in &threads {
        let (status, created) = send(
            &router,
            Method::POST,
            "/api/memory/threads?agentId=code-agent",
            Some(json!({"threadId":id,"resourceId":resource_id,"title":"Owner-scoped memory"})),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{created}");

        let (status, updated) = send(
            &router,
            Method::POST,
            &format!("/api/memory/threads/{id}/working-memory?agentId=code-agent"),
            Some(json!({"workingMemory":expected,"memoryConfig":memory_config})),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{updated}");

        let (status, read_back) = send(
            &router,
            Method::GET,
            &format!("/api/memory/threads/{id}/working-memory?agentId=code-agent&memoryConfig={encoded_config}"),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{read_back}");
        assert_eq!(read_back["workingMemory"], expected);
        assert_eq!(read_back["source"], "resource");
        assert_eq!(read_back["threadExists"], true);
    }

    let (thread_id, _, _) = threads[0];
    let (_, other_resource_id, _) = threads[1];
    let (status, cross_owner) = send(
        &router,
        Method::GET,
        &format!("/api/memory/threads/{thread_id}/working-memory?agentId=code-agent&resourceId={other_resource_id}&memoryConfig={encoded_config}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{cross_owner}");
    Ok(())
}

#[tokio::test]
async fn memory_thread_working_memory_is_scoped_and_not_found_is_empty() -> TestResult {
    let fx = fixture().await?;
    let router = memory_router(&fx).await?;
    let id = "mounted-memory-wm-thread";
    let (status, created) = send(
        &router,
        Method::POST,
        "/api/memory/threads?agentId=code-agent",
        Some(json!({"threadId":id,"resourceId":"local","title":"Working memory"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");

    let (status, missing_memory) = send(
        &router,
        Method::GET,
        &format!("/api/memory/threads/{id}/working-memory?agentId=code-agent&resourceId=local&memoryConfig=%7B%22workingMemory%22%3A%7B%22enabled%22%3Atrue%2C%22scope%22%3A%22resource%22%7D%7D"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{missing_memory}");
    assert_eq!(missing_memory["workingMemory"], Value::Null);
    assert_eq!(missing_memory["source"], "resource");
    assert_eq!(missing_memory["threadExists"], true);
    assert_eq!(
        missing_memory["workingMemoryTemplate"]["format"],
        "markdown"
    );
    assert!(
        missing_memory["workingMemoryTemplate"]["content"]
            .as_str()
            .ok_or("missing default working-memory template")?
            .contains("**First Name**")
    );

    let (status, missing_resource) = send(
        &router,
        Method::GET,
        "/api/memory/working-memory?agentId=code-agent&resourceId=local&memoryConfig=%7B%22workingMemory%22%3A%7B%22enabled%22%3Atrue%2C%22scope%22%3A%22resource%22%7D%7D",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{missing_resource}");
    assert_eq!(missing_resource["workingMemory"], Value::Null);
    assert_eq!(missing_resource["source"], "resource");
    assert_eq!(missing_resource["threadExists"], false);

    let (status, config) = send(
        &router,
        Method::GET,
        "/api/memory/config?agentId=code-agent",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{config}");
    assert_eq!(config, json!({"config":null}));

    let (status, disabled_write) = send(
        &router,
        Method::POST,
        &format!("/api/memory/threads/{id}/working-memory?agentId=code-agent"),
        Some(json!({"workingMemory":"must be rejected","resourceId":"local"})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{disabled_write}");

    let (status, updated) = send(
        &router,
        Method::POST,
        &format!("/api/memory/threads/{id}/working-memory?agentId=code-agent"),
        Some(json!({"workingMemory":"thread scoped","resourceId":"local","memoryConfig":{"workingMemory":{"enabled":true,"scope":"thread"}}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{updated}");
    let (status, thread_memory) = send(
        &router,
        Method::GET,
        &format!("/api/memory/threads/{id}/working-memory?agentId=code-agent&resourceId=local&memoryConfig=%7B%22workingMemory%22%3A%7B%22enabled%22%3Atrue%2C%22scope%22%3A%22thread%22%7D%7D"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{thread_memory}");
    assert_eq!(thread_memory["workingMemory"], "thread scoped");
    assert_eq!(thread_memory["source"], "thread");
    assert_eq!(thread_memory["threadExists"], true);

    let (status, denied) = send(
        &router,
        Method::GET,
        &format!("/api/memory/threads/{id}/working-memory?agentId=code-agent&resourceId=other"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{denied}");

    let (status, missing_thread) = send(
        &router,
        Method::GET,
        "/api/memory/threads/mounted-memory-wm-absent/working-memory?agentId=code-agent&resourceId=local",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{missing_thread}");
    assert_eq!(missing_thread["workingMemory"], Value::Null);
    assert_eq!(missing_thread["threadExists"], false);
    Ok(())
}
