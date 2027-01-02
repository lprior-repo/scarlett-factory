#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::body::{Body, to_bytes};
    use axum::http::Request as HttpRequest;
    use axum::http::{Method, header};
    use replay_db_rs::{ReplayDb, ToolPaths};
    use std::error::Error;
    use tower::ServiceExt;

    #[test]
    fn missing_goal_and_effective_budget() {
        assert_eq!(goal_response(None), json!({}));
        assert_eq!(goal_response(Some(json!({})))["goal"]["maxRuns"], 50);
        assert_eq!(
            goal_response(Some(json!({"maxRuns":8})))["goal"]["maxRuns"],
            8
        );
    }

    #[test]
    fn parses_resource_query() {
        let request = HttpRequest::builder()
            .uri("/api/agents/code-agent/threads/t?resourceId=local")
            .body(axum::body::Body::empty())
            .unwrap();
        assert_eq!(
            query_value(&request, "resourceId").as_deref(),
            Some("local")
        );
    }

    #[test]
    fn agent_lookup_uses_registered_registry() {
        assert!(factory_scarlett_api_agents::agent_is_registered(
            "code-agent"
        ));
        assert!(!factory_scarlett_api_agents::agent_is_registered(
            "missing-route-check-agent"
        ));
    }

    #[test]
    fn snapshot_helpers_select_agent_memory_and_suspended_tool() {
        let snapshot = json!({
            "status":"suspended",
            "context":{
                "step-a":{"status":"suspended","suspendPayload":{
                    "__agentId":"code-agent",
                    "toolCallId":"call-1",
                    "toolName":"ask_user",
                    "toolCallSuspended":{"question":"synthetic"},
                    "__streamState":{"messageList":{"memoryInfo":{"threadId":"thread-a","resourceId":"local"}}}
                }},
                "input":{"agentId":"ignored"}
            }
        });
        assert_eq!(snapshot_agent_id(&snapshot), Some("code-agent"));
        assert_eq!(
            snapshot_memory_info(&snapshot)
                .and_then(|v| v.get("threadId"))
                .and_then(Value::as_str),
            Some("thread-a")
        );
        let calls = suspended_tool_calls(&snapshot);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["toolCallId"], "call-1");
        assert_eq!(calls[0]["requiresApproval"], false);
        assert_eq!(calls[0]["suspendPayload"]["question"], "synthetic");
    }

    pub(super) const PROJECT_A: uuid::Uuid = uuid::Uuid::from_u128(0x01);
    pub(super) const PROJECT_B: uuid::Uuid = uuid::Uuid::from_u128(0x02);

    pub(super) async fn reads_fixture(db: &ReplayDb) -> Result<(Router, PgPool), Box<dyn Error>> {
        let storage = crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(
            &db.url(),
        );
        let pool = storage.pool.clone();
        let router = crate::units::test_app(storage);
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
        sqlx::query(
            r#"INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at)
VALUES ($1, 'local', 'local', 'project a', now(), now()),
           ($2, 'local', 'local', 'project b', now(), now())"#,
        )
        .bind(PROJECT_A)
        .bind(PROJECT_B)
        .execute(&pool)
        .await?;
        Ok((router, pool))
    }

    pub(super) async fn get_json(
        router: &Router,
        uri: &str,
    ) -> Result<(StatusCode, Value), Box<dyn Error>> {
        get_json_as(router, uri, PROJECT_A).await
    }

    pub(super) async fn get_json_as(
        router: &Router,
        uri: &str,
        project: uuid::Uuid,
    ) -> Result<(StatusCode, Value), Box<dyn Error>> {
        let mut request = HttpRequest::builder()
            .method(Method::GET)
            .uri(uri)
            .header("origin", "http://localhost")
            .header(header::HOST, "localhost")
            .header("x-scarlett-project", project.to_string())
            .body(Body::empty())?;
        request
            .extensions_mut()
            .insert(crate::units::parity::principal::ApiPrincipal::local(
                vec![PROJECT_A, PROJECT_B],
                None,
            ));
        request
            .extensions_mut()
            .insert(crate::units::parity::project::ProjectScope::new(
                "local", project,
            ));
        let response = router.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 65_536).await?;
        Ok((
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        ))
    }

    pub(super) async fn seed_thread(
        pool: &PgPool,
        id: &str,
        resource_id: &str,
    ) -> Result<(), sqlx::Error> {
        seed_thread_in(pool, id, resource_id, PROJECT_A).await
    }

    pub(super) async fn seed_thread_in(
        pool: &PgPool,
        id: &str,
        resource_id: &str,
        project: uuid::Uuid,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"INSERT INTO scarlett_threads
               (id, "resourceId", title, org_id, project_id, "createdAt", "updatedAt")
VALUES ($1, $2, 'seed thread', 'local', $3, now(), now())"#,
        )
        .bind(id)
        .bind(resource_id)
        .bind(project)
        .execute(pool)
        .await?;
        Ok(())
    }

    pub(super) async fn seed_approval_snapshot(
        pool: &PgPool,
        run_id: &str,
        thread_id: &str,
        resource_id: &str,
        project: uuid::Uuid,
    ) -> Result<(), sqlx::Error> {
        let snapshot = json!({
            "owner": "local",
            "agentId": "code-agent",
            "status": "suspended",
            "orgId": "local",
            "projectId": project.to_string(),
            "input": {"memory": {"thread": {"id": thread_id}}},
            "calls": [{
                "toolCallId": "call-approval",
                "toolName": "ask_user",
                "requiresApproval": true,
                "suspendPayload": {"question": "approve deploy?"}
            }]
        });
        sqlx::query(
            r#"INSERT INTO public.scarlett_workflow_snapshot
               (workflow_name, run_id, "resourceId", snapshot, "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, now(), now())"#,
        )
        .bind(scarlett_runtime::pg::workflow_history_import::NATIVE_AGENT_APPROVAL)
        .bind(run_id)
        .bind(resource_id)
        .bind(sqlx::types::Json(snapshot))
        .execute(pool)
        .await?;
        Ok(())
    }

    pub(super) async fn seed_goal(
        pool: &PgPool,
        thread_id: &str,
        goal: Value,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"INSERT INTO scarlett_thread_state ("threadId", type, value, "createdAt", "updatedAt")
VALUES ($1, 'goal', $2, now(), now())"#,
        )
        .bind(thread_id)
        .bind(sqlx::types::Json(goal))
        .execute(pool)
        .await?;
        Ok(())
    }

    pub(super) async fn seed_journal_run(
        pool: &PgPool,
        workflow: &str,
        run_id: &str,
        resource_id: &str,
        snapshot: Value,
        created_at: DateTime<Utc>,
        updated_at: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        seed_journal_run_in(
            pool,
            workflow,
            run_id,
            resource_id,
            snapshot,
            created_at,
            updated_at,
            PROJECT_A,
        )
        .await
    }

    pub(super) async fn seed_journal_run_in(
        pool: &PgPool,
        workflow: &str,
        run_id: &str,
        resource_id: &str,
        mut snapshot: Value,
        created_at: DateTime<Utc>,
        updated_at: DateTime<Utc>,
        project: uuid::Uuid,
    ) -> Result<(), sqlx::Error> {
        snapshot["orgId"] = json!("local");
        snapshot["projectId"] = json!(project.to_string());
        let thread_id = snapshot_memory_info(&snapshot)
            .and_then(|memory| memory.get("threadId"))
            .and_then(Value::as_str);
        sqlx::query(
            r#"WITH inserted AS (
                INSERT INTO public.scarlett_workflow_runs
                    (workflow_name, run_id, "resourceId", "threadId", status, header, "lastSeq", "startStateSeq",
                     "stateShared", "stateSeq", "statePatchCount", "statePatchBytes", "runToken",
                     "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
                VALUES ($1, $2, $3, $9, $4::jsonb->>'status', $4::jsonb - 'context', 1, 0, false, 0, 0, 0, 'test-token',
                        $5, $6, $7, $8)
                RETURNING workflow_name, run_id
            )
            INSERT INTO public.scarlett_workflow_run_entries
                (workflow_name, run_id, seq, kind, step_id, payload)
            SELECT workflow_name, run_id, step.ord::integer, 'step', step.key, step.value
            FROM inserted CROSS JOIN LATERAL jsonb_each($4->'context') WITH ORDINALITY step(key, value, ord)"#,
        )
        .bind(workflow)
        .bind(run_id)
        .bind(resource_id)
        .bind(sqlx::types::Json(&snapshot))
        .bind(created_at.naive_utc())
        .bind(updated_at.naive_utc())
        .bind(created_at)
        .bind(updated_at)
        .bind(thread_id)
        .execute(pool)
        .await?;
        Ok(())
    }

    pub(super) fn suspended_snapshot(
        agent_id: &str,
        thread_id: &str,
        resource_id: &str,
        tool_call_id: &str,
        tool_name: &str,
        question: &str,
        nested: bool,
    ) -> Value {
        let memory = json!({"threadId": thread_id, "resourceId": resource_id});
        let call = json!({
            "toolCallId": tool_call_id,
            "toolName": tool_name,
            "toolCallSuspended": {"question": question}
        });
        let step_payload = if nested {
            json!({
                "__agentId": agent_id,
                "__workflow_meta": {"foreachOutput": [
                    {"status": "success", "suspendPayload": {
                        "toolCallId": "call-noise", "toolName": "noise_tool",
                        "toolCallSuspended": {"question": "noise"}
                    }},
                    {"status": "suspended", "suspendPayload": call}
                ]},
                "__streamState": {"messageList": {"memoryInfo": memory}}
            })
        } else {
            json!({
                "__agentId": agent_id,
                "toolCallId": tool_call_id,
                "toolName": tool_name,
                "toolCallSuspended": {"question": question},
                "__streamState": {"messageList": {"memoryInfo": memory}}
            })
        };
        json!({
            "status": "suspended",
            "context": {"step-1": {"status": "suspended", "suspendPayload": step_payload}}
        })
    }

    #[tokio::test]
    async fn objective_returns_exact_goal_effective_budget_and_rejects_foreign_resource()
    -> Result<(), Box<dyn Error>> {
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let (router, pool) = reads_fixture(&db).await?;

        seed_thread(&pool, "thread-exact", "local").await?;
        seed_goal(
            &pool,
            "thread-exact",
            json!({"objective": "Ship release", "maxRuns": 7}),
        )
        .await?;
        seed_thread(&pool, "thread-default-budget", "local").await?;
        seed_goal(
            &pool,
            "thread-default-budget",
            json!({"objective": "No explicit budget"}),
        )
        .await?;
        seed_thread(&pool, "thread-no-goal", "local").await?;

        let (status, body) = get_json(
            &router,
            "/api/agents/code-agent/threads/thread-exact/objective",
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body,
            json!({"goal": {"objective": "Ship release", "maxRuns": 7}})
        );

        let (_, body) = get_json(
            &router,
            "/api/agents/code-agent/threads/thread-default-budget/objective",
        )
        .await?;
        assert_eq!(body["goal"]["objective"], json!("No explicit budget"));
        assert_eq!(
            body["goal"]["maxRuns"],
            scarlett_core::contracts::goal::DEFAULT_GOAL_MAX_RUNS
        );

        let (_, body) = get_json(
            &router,
            "/api/agents/code-agent/threads/thread-no-goal/objective",
        )
        .await?;
        assert_eq!(body, json!({}));

        let (status, body) = get_json(
            &router,
            "/api/agents/code-agent/threads/thread-exact/objective?resourceId=other-resource",
        )
        .await?;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(
            body,
            json!({"error": "Access denied: thread belongs to a different resource"})
        );

        let (status, body) = get_json(
            &router,
            "/api/agents/code-agent/threads/missing-thread/objective",
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(body, json!({"error": "Thread not found"}));

        let (status, body) = get_json(
            &router,
            "/api/agents/missing-route-check-agent/threads/thread-exact/objective",
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(body, json!({"error": "Agent not found"}));
        Ok(())
    }

    #[tokio::test]
    async fn suspended_runs_filter_agent_thread_resource_and_count_before_pagination()
    -> Result<(), Box<dyn Error>> {
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let (router, pool) = reads_fixture(&db).await?;
        seed_thread(&pool, "thread-1", "local").await?;
        seed_thread(&pool, "thread-2", "local").await?;

        let created_a = DateTime::parse_from_rfc3339("2026-12-15T10:04:00Z")?.with_timezone(&Utc);
        let updated_a = DateTime::parse_from_rfc3339("2026-12-15T10:05:00Z")?.with_timezone(&Utc);
        let created_b = DateTime::parse_from_rfc3339("2026-12-15T10:01:00Z")?.with_timezone(&Utc);
        let updated_b = DateTime::parse_from_rfc3339("2026-12-15T10:02:00Z")?.with_timezone(&Utc);
        let created_f = DateTime::parse_from_rfc3339("2026-12-15T11:00:00Z")?.with_timezone(&Utc);
        let updated_f = DateTime::parse_from_rfc3339("2026-12-15T11:01:00Z")?.with_timezone(&Utc);

        seed_journal_run(
            &pool,
            "agentic-loop",
            "run-a",
            "local",
            suspended_snapshot(
                "code-agent",
                "thread-1",
                "local",
                "call-1",
                "ask_user",
                "approve deploy?",
                true,
            ),
            created_a,
            updated_a,
        )
        .await?;
        seed_journal_run(
            &pool,
            "durable-agentic-loop",
            "run-b",
            "local",
            suspended_snapshot(
                "code-agent",
                "thread-1",
                "local",
                "call-2",
                "search_web",
                "which repo?",
                false,
            ),
            created_b,
            updated_b,
        )
        .await?;
        seed_journal_run(
            &pool,
            "agentic-loop",
            "run-foreign",
            "local",
            suspended_snapshot(
                "other-agent",
                "thread-1",
                "local",
                "call-f",
                "tool_f",
                "foreign?",
                false,
            ),
            created_f,
            updated_f,
        )
        .await?;
        seed_journal_run(
            &pool,
            "agentic-loop",
            "run-other-thread",
            "local",
            suspended_snapshot(
                "code-agent",
                "thread-2",
                "local",
                "call-3",
                "tool_t",
                "other thread?",
                false,
            ),
            created_b,
            updated_b,
        )
        .await?;
        seed_journal_run(
            &pool,
            "agentic-loop",
            "run-other-resource",
            "foreign-res",
            suspended_snapshot(
                "code-agent",
                "thread-1",
                "foreign-res",
                "call-4",
                "tool_r",
                "other resource?",
                false,
            ),
            created_b,
            updated_b,
        )
        .await?;
        seed_journal_run(
            &pool,
            "agentic-loop",
            "run-success",
            "local",
            json!({"status": "success",
                "context": {"step-1": {"status": "success",
                    "suspendPayload": {"__agentId": "code-agent"}}}}),
            created_b,
            updated_b,
        )
        .await?;

        sqlx::query(
            r#"INSERT INTO public.scarlett_workflow_snapshot
                (workflow_name, run_id, "resourceId", snapshot, "createdAt", "updatedAt")
            VALUES ('agentic-loop', 'legacy-only', 'local', $1, now(), now())"#,
        )
        .bind(suspended_snapshot(
            "code-agent",
            "thread-1",
            "local",
            "legacy-call",
            "ask_user",
            "legacy?",
            false,
        ))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO public.scarlett_workflow_run_entries
                (workflow_name, run_id, seq, kind, step_id, payload)
            VALUES ('agentic-loop', 'run-a', 2, 'step-patch', 'step-1',
                '[{"op":"set","path":["suspendPayload","__workflow_meta","foreachOutput",1,"suspendPayload","toolCallSuspended","question"],"value":"updated question?"}]')"#,
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"UPDATE public.scarlett_workflow_runs SET "lastSeq" = 2
               WHERE workflow_name = 'agentic-loop' AND run_id = 'run-a'"#,
        )
        .execute(&pool)
        .await?;

        let (status, body) = get_json(
            &router,
            "/api/agents/code-agent/suspended-runs?threadId=thread-1&resourceId=local&perPage=1&page=0",
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["total"], json!(2));
        let runs = body["runs"].as_array().ok_or("runs array missing")?;
        assert_eq!(runs.len(), 1);
        let run = &runs[0];
        assert_eq!(run["runId"], json!("run-a"));
        assert_eq!(run["status"], json!("suspended"));
        assert_eq!(run["threadId"], json!("thread-1"));
        assert_eq!(run["resourceId"], json!("local"));
        assert_eq!(
            run["toolCalls"],
            json!([{
                "requiresApproval": false,
                "toolCallId": "call-1",
                "toolName": "ask_user",
                "suspendPayload": {"question": "updated question?"}
            }])
        );
        let suspended_at = run["suspendedAt"].as_str().ok_or("suspendedAt missing")?;
        assert_eq!(
            DateTime::parse_from_rfc3339(suspended_at)?.with_timezone(&Utc),
            updated_a
        );

        let (_, body) = get_json(
            &router,
            "/api/agents/code-agent/suspended-runs?threadId=thread-1&resourceId=local&perPage=1&page=1",
        )
        .await?;
        assert_eq!(body["total"], json!(2));
        assert_eq!(body["runs"][0]["runId"], json!("run-b"));

        let (_, body) = get_json(&router, "/api/agents/code-agent/suspended-runs").await?;
        assert_eq!(body["total"], json!(4));
        let ids: Vec<&str> = body["runs"]
            .as_array()
            .ok_or("runs array missing")?
            .iter()
            .map(|run| run["runId"].as_str().ok_or("runId missing"))
            .collect::<Result<_, _>>()?;
        assert_eq!(
            ids,
            vec!["run-a", "run-other-resource", "run-other-thread", "run-b"]
        );

        let stored = scarlett_runtime::pg::thread_session_store::suspended_runs_for_thread(
            &pool,
            "code-agent",
            None,
            Some("thread-1"),
            Some("local"),
        )
        .await?;
        let ids: Vec<_> = stored.iter().map(|run| run.run_id.as_str()).collect();
        assert_eq!(ids, ["run-a", "run-b"]);
        let canonical_thread: Option<String> = sqlx::query_scalar(
            "SELECT \"threadId\" FROM public.scarlett_workflow_runs \
             WHERE workflow_name = 'agentic-loop' AND run_id = 'run-a'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(canonical_thread.as_deref(), Some("thread-1"));
        assert_eq!(
            stored[0].snapshot.pointer(
                "/context/step-1/suspendPayload/__workflow_meta/foreachOutput/1/suspendPayload/toolCallSuspended/question"
            ),
            Some(&json!("updated question?"))
        );

        let (status, dated) = get_json(
            &router,
            "/api/agents/code-agent/suspended-runs?threadId=thread-1&resourceId=local&fromDate=2026-12-15T10:04:00Z&toDate=2026-12-15T10:04:00Z",
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(dated["total"], 1);
        assert_eq!(dated["runs"][0]["runId"], "run-a");

        let (status, body) = get_json(
            &router,
            "/api/agents/code-agent/suspended-runs?threadId=thread-1&resourceId=foreign-res",
        )
        .await?;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(
            body,
            json!({"error": "Access denied: thread belongs to a different resource"})
        );

        let (status, body) = get_json(
            &router,
            "/api/agents/code-agent/suspended-runs?threadId=missing-thread",
        )
        .await?;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body, json!({"error": "Access denied: thread not found"}));

        let (status, body) =
            get_json(&router, "/api/agents/code-agent/suspended-runs?perPage=0").await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            body,
            json!({"error": "Invalid query parameters",
                "issues": [{"field": "perPage", "message": "Too small: expected number to be >0"}]})
        );

        sqlx::query(
            r#"INSERT INTO public.scarlett_workflow_runs
               (workflow_name, run_id, "resourceId", "threadId", status, header, "lastSeq", "startStateSeq",
                "stateShared", "stateSeq", "statePatchCount", "statePatchBytes", "runToken",
                "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
               SELECT 'agentic-loop', 'extra-' || n, 'local', 'unrelated-thread', 'suspended', '{}', 0, 0,
                      false, 0, 0, 0, 'test-token', now(), now(), now(), now()
               FROM generate_series(1, 501) AS seq(n)"#,
        )
        .execute(&pool)
        .await?;
        let (status, body) = get_json(
            &router,
            "/api/agents/code-agent/suspended-runs?threadId=thread-1&resourceId=local&perPage=1&page=0",
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["total"], 2);
        assert_eq!(body["runs"][0]["runId"], "run-a");

        let stored = scarlett_runtime::pg::thread_session_store::suspended_runs_for_thread(
            &pool,
            "code-agent",
            None,
            Some("thread-1"),
            Some("local"),
        )
        .await?;
        let ids: Vec<_> = stored.iter().map(|run| run.run_id.as_str()).collect();
        assert_eq!(ids, ["run-a", "run-b"]);
        Ok(())
    }
}
