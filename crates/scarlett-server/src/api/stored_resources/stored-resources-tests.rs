use crate::units::observability_traces::delta_tests::{Fixture, fixture, router_for};
use axum::{
    body::Body,
    http::{Method, Request, StatusCode, header},
};
use serde_json::{Value, json};
use std::{error::Error, time::Duration};
use tower::ServiceExt as _;

const PROMPTS: &str = "/api/stored/prompt-blocks";
const SCORERS: &str = "/api/stored/scorers";

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

async fn mounted(fixture: &Fixture) -> TestResult<axum::Router> {
    Ok(super::test_support::mount(&fixture.pool, router_for(fixture).await?).await?)
}

async fn send(
    router: &axum::Router,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> TestResult<(StatusCode, Value)> {
    let mut builder = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(path)
        .header("origin", "http://localhost")
        .header(header::HOST, "localhost")
        .header("x-scarlett-project", super::test_support::PROJECT);
    let body = match body {
        Some(value) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(serde_json::to_vec(&value)?)
        }
        None => Body::empty(),
    };
    let response = router.clone().oneshot(builder.body(body)?).await?;
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024).await?;
    let payload = serde_json::from_slice(&bytes)?;
    Ok((status, payload))
}

async fn create(router: &axum::Router, path: &str, body: Value) -> TestResult<Value> {
    let (status, created) = send(router, Method::POST, path, Some(body)).await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    Ok(created)
}

async fn version_ids(router: &axum::Router, path: &str) -> TestResult<Vec<String>> {
    let (status, payload) = send(router, Method::GET, path, None).await?;
    assert_eq!(status, StatusCode::OK, "{payload}");
    Ok(payload["versions"]
        .as_array()
        .ok_or("versions array missing")?
        .iter()
        .filter_map(|version| version["id"].as_str().map(str::to_owned))
        .collect())
}

async fn version_snapshots(router: &axum::Router, path: &str) -> TestResult<Vec<Value>> {
    let (status, payload) = send(router, Method::GET, path, None).await?;
    assert_eq!(status, StatusCode::OK, "{payload}");
    Ok(payload["versions"]
        .as_array()
        .ok_or("versions array missing")?
        .clone())
}

#[tokio::test]
async fn stored_resource_lists_validate_filters_and_pagination() -> TestResult {
    let fixture = fixture().await?;
    let router = mounted(&fixture).await?;
    for (id, author_id, metadata) in [
        (
            "filter-scorer-a",
            Some("reviewer"),
            json!({"team":"red","rank":1}),
        ),
        (
            "filter-scorer-b",
            Some("reviewer"),
            json!({"team":"blue","rank":2}),
        ),
        ("filter-scorer-c", None, json!({"team":"red","rank":3})),
    ] {
        let mut body = json!({"id":id,"name":id,"type":"faithfulness","metadata":metadata});
        if let Some(author_id) = author_id {
            body["authorId"] = json!(author_id);
        }
        create(&router, SCORERS, body).await?;
    }
    let (status, page) = send(
        &router,
        Method::GET,
        "/api/stored/scorers?status=draft&authorId=reviewer&page=0&perPage=1",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(page["total"], 2);
    assert_eq!(page["page"], 0);
    assert_eq!(page["perPage"], 1);
    assert_eq!(page["hasMore"], true);
    assert_eq!(page["scorerDefinitions"].as_array().map(Vec::len), Some(1));
    let first_page_id = page["scorerDefinitions"][0]["id"]
        .as_str()
        .ok_or("first scorer page id missing")?;
    let (status, filtered) = send(
        &router,
        Method::GET,
        "/api/stored/scorers?status=draft&authorId=reviewer&metadata=%7B%22team%22%3A%22red%22%7D",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{filtered}");
    let (status, second_page) = send(
        &router,
        Method::GET,
        "/api/stored/scorers?status=draft&authorId=reviewer&page=1&perPage=1",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{second_page}");
    assert_eq!(second_page["total"], 2);
    assert_eq!(second_page["page"], 1);
    assert_eq!(second_page["perPage"], 1);
    assert_eq!(second_page["hasMore"], false);
    assert_eq!(
        second_page["scorerDefinitions"].as_array().map(Vec::len),
        Some(1)
    );
    let second_page_id = second_page["scorerDefinitions"][0]["id"]
        .as_str()
        .ok_or("second scorer page id missing")?;
    assert_ne!(first_page_id, second_page_id);
    let (status, filtered_second_page) = send(&router, Method::GET, "/api/stored/scorers?status=draft&authorId=reviewer&metadata=%7B%22team%22%3A%22red%22%7D&page=1&perPage=1", None).await?;
    assert_eq!(status, StatusCode::OK, "{filtered_second_page}");
    assert_eq!(filtered_second_page["total"], 1);
    assert_eq!(filtered_second_page["page"], 1);
    assert_eq!(filtered_second_page["hasMore"], false);
    assert_eq!(
        filtered_second_page["scorerDefinitions"]
            .as_array()
            .map(Vec::len),
        Some(0)
    );
    assert_eq!(filtered["total"], 1);
    assert_eq!(filtered["scorerDefinitions"][0]["id"], "filter-scorer-a");
    for path in [
        "/api/stored/scorers?page=nope",
        "/api/stored/scorers?orderBy=%7B%22field%22%3A%22invalid%22%7D",
        "/api/stored/scorers?page=0&page=1",
        "/api/stored/scorers?metadata=not-json",
    ] {
        let (status, _) = send(&router, Method::GET, path, None).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}");
    }
    let (status, empty_page) = send(
        &router,
        Method::GET,
        "/api/stored/scorers?status=draft&perPage=0",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{empty_page}");
    assert_eq!(
        empty_page,
        json!({"total":3,"page":0,"perPage":0,"hasMore":true,"scorerDefinitions":[]})
    );
    let (status, invalid_type) = send(
        &router,
        Method::POST,
        SCORERS,
        Some(json!({"id":"invalid-type-scorer","name":"Invalid","type":"impossible"})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid_type}");
    let (status, invalid_patch) = send(
        &router,
        Method::PATCH,
        "/api/stored/scorers/filter-scorer-a",
        Some(json!({"type":"impossible"})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid_patch}");
    Ok(())
}

#[tokio::test]
async fn mounted_reads_do_not_create_missing_stored_resource_schema() -> TestResult {
    let fixture = fixture().await?;
    let router = mounted(&fixture).await?;
    sqlx::query("DROP TABLE scarlett_prompt_block_versions, scarlett_prompt_blocks, scarlett_scorer_definition_versions, scarlett_scorer_definitions, scarlett_agent_versions, scarlett_agents, scarlett_favorites, scarlett_mcp_client_versions, scarlett_mcp_clients, scarlett_workspace_versions, scarlett_workspaces, scarlett_skill_versions, scarlett_skills, scarlett_workflow_definitions, scarlett_skill_blobs CASCADE")
        .execute(&fixture.pool)
        .await?;
    let missing_stored_schema: bool = sqlx::query_scalar(
        "SELECT to_regclass('public.scarlett_agents') IS NULL AND to_regclass('public.scarlett_agent_versions') IS NULL AND to_regclass('public.scarlett_mcp_clients') IS NULL AND to_regclass('public.scarlett_workflow_definitions') IS NULL",
    )
    .fetch_one(&fixture.pool)
    .await?;
    assert!(missing_stored_schema);

    let (status, _) = send(&router, Method::GET, "/api/stored/workflows", None).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    let stored_schema_exists: bool = sqlx::query_scalar(
        "SELECT to_regclass('public.scarlett_agents') IS NOT NULL OR to_regclass('public.scarlett_agent_versions') IS NOT NULL OR to_regclass('public.scarlett_mcp_clients') IS NOT NULL OR to_regclass('public.scarlett_workflow_definitions') IS NOT NULL",
    )
    .fetch_one(&fixture.pool)
    .await?;
    assert!(!stored_schema_exists);
    Ok(())
}

#[tokio::test]
async fn startup_schema_is_idempotent_and_preserves_stored_data_for_mounted_routes() -> TestResult {
    let fixture = fixture().await?;
    let resource_scope = "startup-schema-scope";
    let router = mounted(&fixture).await?.layer(axum::Extension(
        super::super::conversations::ConversationScope(resource_scope.to_owned()),
    ));
    sqlx::query("DROP TABLE scarlett_prompt_block_versions, scarlett_prompt_blocks, scarlett_scorer_definition_versions, scarlett_scorer_definitions, scarlett_agent_versions, scarlett_agents, scarlett_favorites, scarlett_mcp_client_versions, scarlett_mcp_clients, scarlett_workspace_versions, scarlett_workspaces, scarlett_skill_versions, scarlett_skills, scarlett_workflow_definitions, scarlett_skill_blobs CASCADE")
        .execute(&fixture.pool)
        .await?;

    crate::boot::initialize(&fixture.pool)
        .await
        .map_err(std::io::Error::other)?;
    let required_tables: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_tables WHERE schemaname='public' AND tablename = ANY($1)",
    )
    .bind(vec![
        "scarlett_prompt_blocks",
        "scarlett_prompt_block_versions",
        "scarlett_scorer_definitions",
        "scarlett_scorer_definition_versions",
        "scarlett_agents",
        "scarlett_agent_versions",
        "scarlett_favorites",
        "scarlett_mcp_clients",
        "scarlett_mcp_client_versions",
        "scarlett_workspaces",
        "scarlett_workspace_versions",
        "scarlett_skills",
        "scarlett_skill_versions",
        "scarlett_workflow_definitions",
        "scarlett_skill_blobs",
    ])
    .fetch_one(&fixture.pool)
    .await?;
    assert_eq!(required_tables, 15);

    sqlx::query("INSERT INTO scarlett_prompt_blocks (id,status,metadata,\"organizationId\",\"projectId\",\"createdAt\",\"updatedAt\") VALUES ($1,'published',$2,'local',$3,now(),now())")
        .bind("startup-schema-preserved")
        .bind(serde_json::json!({"scarlett.resourceId":resource_scope}))
        .bind(super::test_support::PROJECT)
        .execute(&fixture.pool)
        .await?;
    crate::boot::initialize(&fixture.pool)
        .await
        .map_err(std::io::Error::other)?;
    let preserved: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM scarlett_prompt_blocks WHERE id=$1 AND status='published' AND metadata -> 'scarlett.resourceId' = to_jsonb($2::text))",
    )
        .bind("startup-schema-preserved")
        .bind(resource_scope)
        .fetch_one(&fixture.pool)
        .await?;
    assert!(preserved);

    let (status, response) = send(
        &router,
        Method::GET,
        "/api/stored/prompt-blocks/startup-schema-preserved",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["id"], "startup-schema-preserved");
    Ok(())
}

#[tokio::test]
async fn prompt_patch_replay_keeps_the_version_and_moves_the_parent_timestamp() -> TestResult {
    let fixture = fixture().await?;
    let router = mounted(&fixture).await?;
    let item = format!("{PROMPTS}/version-replay-prompt");
    let content_patch = json!({
        "name":"Prompt","content":"new",
        "rules":{"operator":"AND","conditions":[{"field":"scope","operator":"equals","value":"original"}]}
    });
    let created = create(
        &router,
        PROMPTS,
        json!({"id":"version-replay-prompt","name":"Prompt","content":"old","rules":{"operator":"AND","conditions":[{"field":"scope","operator":"equals","value":"original"}]}}),
    )
    .await?;
    sqlx::query("UPDATE scarlett_prompt_blocks SET \"updatedAt\"=TIMESTAMP '2000-01-01 00:00:00',\"updatedAtZ\"=TIMESTAMPTZ '2000-01-01 00:00:00+00' WHERE id=$1")
        .bind("version-replay-prompt")
        .execute(&fixture.pool)
        .await?;
    let (status, past) = send(&router, Method::GET, &item, None).await?;
    assert_eq!(status, StatusCode::OK, "{past}");
    assert!(past["updatedAt"].as_str() < created["updatedAt"].as_str());
    let original_versions = version_ids(&router, &format!("{item}/versions")).await?;

    let (status, patched) =
        send(&router, Method::PATCH, &item, Some(content_patch.clone())).await?;
    assert_eq!(status, StatusCode::OK, "{patched}");
    let changed_at = patched["updatedAt"].clone();
    let changed_version = patched["resolvedVersionId"].clone();
    assert!(changed_at.as_str() > past["updatedAt"].as_str());
    assert_ne!(changed_version, created["resolvedVersionId"]);
    let updated_versions = version_ids(&router, &format!("{item}/versions")).await?;
    let updated_snapshots = version_snapshots(&router, &format!("{item}/versions")).await?;
    assert_eq!(updated_versions.len(), original_versions.len() + 1);

    let (status, replayed) =
        send(&router, Method::PATCH, &item, Some(content_patch.clone())).await?;
    assert_eq!(status, StatusCode::OK, "{replayed}");
    assert_eq!(replayed["resolvedVersionId"], changed_version);
    assert!(replayed["updatedAt"].as_str() >= changed_at.as_str());
    assert_eq!(
        version_ids(&router, &format!("{item}/versions")).await?,
        updated_versions
    );
    assert_eq!(
        version_snapshots(&router, &format!("{item}/versions")).await?,
        updated_snapshots
    );

    let (status, metadata_only) = send(
        &router,
        Method::PATCH,
        &item,
        Some(json!({"metadata":{"reviewed":true}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{metadata_only}");
    assert_eq!(metadata_only["resolvedVersionId"], changed_version);
    assert_eq!(metadata_only["metadata"]["reviewed"], true);
    assert_eq!(
        version_ids(&router, &format!("{item}/versions")).await?,
        updated_versions
    );
    let (status, metadata_replay) = send(
        &router,
        Method::PATCH,
        &item,
        Some(json!({"metadata":{"reviewed":true}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{metadata_replay}");
    assert!(metadata_replay["updatedAt"].as_str() >= metadata_only["updatedAt"].as_str());
    assert_eq!(
        version_snapshots(&router, &format!("{item}/versions")).await?,
        updated_snapshots
    );
    Ok(())
}

#[tokio::test]
async fn scorer_patch_replay_keeps_the_version_and_moves_the_parent_timestamp() -> TestResult {
    let fixture = fixture().await?;
    let router = mounted(&fixture).await?;
    let item = format!("{SCORERS}/version-replay-scorer");
    let instructions_patch = json!({"name":"Scorer","type":"llm-judge","instructions":"new"});
    let created = create(
        &router,
        SCORERS,
        json!({
            "id":"version-replay-scorer",
            "name":"Scorer",
            "type":"llm-judge",
            "instructions":"old"
        }),
    )
    .await?;
    sqlx::query("UPDATE scarlett_scorer_definitions SET \"updatedAt\"=TIMESTAMP '2000-01-01 00:00:00',\"updatedAtZ\"=TIMESTAMPTZ '2000-01-01 00:00:00+00' WHERE id=$1")
        .bind("version-replay-scorer")
        .execute(&fixture.pool)
        .await?;
    let (status, past) = send(&router, Method::GET, &item, None).await?;
    assert_eq!(status, StatusCode::OK, "{past}");
    assert!(past["updatedAt"].as_str() < created["updatedAt"].as_str());
    let original_versions = version_ids(&router, &format!("{item}/versions")).await?;

    let (status, patched) = send(
        &router,
        Method::PATCH,
        &item,
        Some(instructions_patch.clone()),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{patched}");
    let changed_at = patched["updatedAt"].clone();
    let changed_version = patched["resolvedVersionId"].clone();
    assert!(changed_at.as_str() > past["updatedAt"].as_str());
    assert_ne!(changed_version, created["resolvedVersionId"]);
    let updated_versions = version_ids(&router, &format!("{item}/versions")).await?;
    let updated_snapshots = version_snapshots(&router, &format!("{item}/versions")).await?;
    assert_eq!(updated_versions.len(), original_versions.len() + 1);

    let (status, replayed) = send(
        &router,
        Method::PATCH,
        &item,
        Some(instructions_patch.clone()),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{replayed}");
    assert_eq!(replayed["resolvedVersionId"], changed_version);
    assert!(replayed["updatedAt"].as_str() >= changed_at.as_str());
    assert_eq!(
        version_ids(&router, &format!("{item}/versions")).await?,
        updated_versions
    );
    assert_eq!(
        version_snapshots(&router, &format!("{item}/versions")).await?,
        updated_snapshots
    );

    let (status, metadata) = send(
        &router,
        Method::PATCH,
        &item,
        Some(json!({"metadata":{"reviewed":true}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{metadata}");
    sqlx::query("UPDATE scarlett_scorer_definitions SET \"updatedAt\"=TIMESTAMP '2000-01-01 00:00:00',\"updatedAtZ\"=TIMESTAMPTZ '2000-01-01 00:00:00+00' WHERE id=$1")
        .bind("version-replay-scorer")
        .execute(&fixture.pool)
        .await?;
    let (status, before_replay) = send(&router, Method::GET, &item, None).await?;
    assert_eq!(status, StatusCode::OK, "{before_replay}");
    let metadata_timestamp = before_replay["updatedAt"].clone();
    let snapshots_before_replay = version_snapshots(&router, &format!("{item}/versions")).await?;
    assert_eq!(snapshots_before_replay, updated_snapshots);
    let (status, replayed_metadata) = send(
        &router,
        Method::PATCH,
        &item,
        Some(json!({"metadata":{"reviewed":true}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{replayed_metadata}");
    assert_eq!(replayed_metadata["updatedAt"], metadata_timestamp);
    assert_eq!(
        version_snapshots(&router, &format!("{item}/versions")).await?,
        snapshots_before_replay
    );
    let (status, model_set) = send(
        &router,
        Method::PATCH,
        &item,
        Some(json!({"model":{"provider":"test","name":"judge-v1"}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{model_set}");
    let model_set_snapshots = version_snapshots(&router, &format!("{item}/versions")).await?;
    assert_eq!(model_set_snapshots.len(), updated_snapshots.len() + 1);
    for invalid_model in [Value::Null, json!({"provider":"test"})] {
        let (status, rejected) = send(
            &router,
            Method::PATCH,
            &item,
            Some(json!({"model":invalid_model})),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{rejected}");
    }
    let (status, unchanged) = send(&router, Method::GET, &item, None).await?;
    assert_eq!(status, StatusCode::OK, "{unchanged}");
    assert_eq!(unchanged["model"], model_set["model"]);
    assert_eq!(
        unchanged["resolvedVersionId"],
        model_set["resolvedVersionId"]
    );
    assert_eq!(unchanged["updatedAt"], model_set["updatedAt"]);
    assert_eq!(
        version_snapshots(&router, &format!("{item}/versions")).await?,
        model_set_snapshots
    );
    let (status, author_update) = send(
        &router,
        Method::PATCH,
        &item,
        Some(json!({"authorId":"reviewer"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{author_update}");
    let author_timestamp = author_update["updatedAt"].clone();
    let (status, author_replay) = send(
        &router,
        Method::PATCH,
        &item,
        Some(json!({"authorId":"reviewer"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{author_replay}");
    assert!(author_replay["updatedAt"].as_str() >= author_timestamp.as_str());
    assert_eq!(
        version_snapshots(&router, &format!("{item}/versions")).await?,
        model_set_snapshots
    );
    Ok(())
}

#[tokio::test]
async fn prompt_delete_is_limited_to_the_active_resource_scope() -> TestResult<()> {
    let fixture = fixture().await?;
    let scoped_base = mounted(&fixture).await?;
    let scoped = scoped_base.clone().layer(axum::Extension(
        super::super::conversations::ConversationScope("scope-a".to_owned()),
    ));
    let foreign_scope = scoped_base.layer(axum::Extension(
        super::super::conversations::ConversationScope("scope-b".to_owned()),
    ));
    let prompt_id = "version-replay-scoped-prompt";
    let created = create(
        &scoped,
        PROMPTS,
        json!({"id":prompt_id,"name":"Scoped prompt","content":"keep"}),
    )
    .await?;
    let other_scope_id = "version-replay-other-scope-prompt";
    let other_scope_item = format!("{PROMPTS}/{other_scope_id}");
    create(
        &foreign_scope,
        PROMPTS,
        json!({"id":other_scope_id,"name":"Other scope prompt","content":"keep"}),
    )
    .await?;

    let (status, hidden) = send(
        &foreign_scope,
        Method::DELETE,
        &format!("{PROMPTS}/{prompt_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{hidden}");
    let versions_path = format!("{PROMPTS}/{prompt_id}/versions");
    let version_id = created["resolvedVersionId"]
        .as_str()
        .ok_or("created version id missing")?;
    let listed_versions = version_ids(&scoped, &versions_path).await?;
    assert_eq!(listed_versions, [version_id]);
    let (status, retained_version) = send(
        &scoped,
        Method::GET,
        &format!("{versions_path}/{version_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{retained_version}");
    assert_eq!(retained_version["blockId"], prompt_id);

    let (status, deleted) = send(
        &scoped,
        Method::DELETE,
        &format!("{PROMPTS}/{prompt_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    let (status, missing) = send(
        &scoped,
        Method::GET,
        &format!("{PROMPTS}/{prompt_id}?status=draft"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
    let (status, missing_versions) = send(&scoped, Method::GET, &versions_path, None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing_versions}");
    let remaining: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM scarlett_prompt_block_versions WHERE "blockId"=$1"#,
    )
    .bind(prompt_id)
    .fetch_one(&fixture.pool)
    .await?;
    assert_eq!(remaining, 0);
    let (status, other_scope) = send(
        &foreign_scope,
        Method::GET,
        &format!("{other_scope_item}?status=draft"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{other_scope}");
    assert_eq!(other_scope["content"], "keep");
    assert_eq!(
        version_ids(&foreign_scope, &format!("{other_scope_item}/versions"))
            .await?
            .len(),
        1
    );
    Ok(())
}

async fn wait_for_scorer_parent_lock(pool: &sqlx::PgPool, blocker_pid: i32) -> TestResult {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let blocked: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE $1=ANY(pg_blocking_pids(pid)) AND query LIKE '%scarlett_scorer_definitions%')",
            )
            .bind(blocker_pid)
            .fetch_one(pool)
            .await?;
            if blocked {
                break Ok::<(), sqlx::Error>(());
            }
            tokio::task::yield_now().await;
        }
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn scorer_patch_rolls_back_parent_when_version_insert_fails() -> TestResult {
    let fixture = fixture().await?;
    let router = mounted(&fixture).await?;
    let id = "version-replay-rollback-scorer";
    let item = format!("{SCORERS}/{id}");
    create(
        &router,
        SCORERS,
        json!({"id":id,"name":"Rollback","type":"llm-judge","instructions":"old"}),
    )
    .await?;
    sqlx::query(
        "ALTER TABLE scarlett_scorer_definition_versions ADD CONSTRAINT version_replay_reject_instructions CHECK (instructions <> 'force-version-error')",
    )
    .execute(&fixture.pool)
    .await?;

    let response = send(
        &router,
        Method::PATCH,
        &item,
        Some(json!({"instructions":"force-version-error"})),
    )
    .await;
    let cleanup = sqlx::query("ALTER TABLE scarlett_scorer_definition_versions DROP CONSTRAINT version_replay_reject_instructions")
        .execute(&fixture.pool)
        .await;
    let (status, response) = response?;
    cleanup?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{response}");

    let (status, stored) =
        send(&router, Method::GET, &format!("{item}?status=draft"), None).await?;
    assert_eq!(status, StatusCode::OK, "{stored}");
    assert_eq!(stored["instructions"], "old");
    assert_eq!(
        version_ids(&router, &format!("{item}/versions"))
            .await?
            .len(),
        1
    );
    Ok(())
}

#[tokio::test]
async fn scorer_patch_waits_for_delete_rollback_or_committed_removal() -> TestResult {
    let fixture = fixture().await?;
    let router = mounted(&fixture).await?;
    let id = "version-replay-interleaved-scorer";
    let item = format!("{SCORERS}/{id}");
    create(
        &router,
        SCORERS,
        json!({"id":id,"name":"Interleaved","type":"llm-judge","instructions":"old"}),
    )
    .await?;

    let mut rollback_tx = fixture.pool.begin().await?;
    let blocker_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *rollback_tx)
        .await?;
    sqlx::query("DELETE FROM scarlett_scorer_definitions WHERE id=$1")
        .bind(id)
        .execute(&mut *rollback_tx)
        .await?;
    let patch_router = router.clone();
    let patch_path = item.clone();
    let patch_after_rollback = tokio::spawn(async move {
        let request = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(Method::PATCH)
            .uri(patch_path)
            .header("origin", "http://localhost")
            .header(header::HOST, "localhost")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(r#"{"instructions":"after rollback"}"#));
        match request {
            Ok(request) => match patch_router.oneshot(request).await {
                Ok(response) => response.status(),
                Err(never) => match never {},
            },
            Err(_) => StatusCode::BAD_REQUEST,
        }
    });
    wait_for_scorer_parent_lock(&fixture.pool, blocker_pid).await?;
    rollback_tx.rollback().await?;
    assert_eq!(patch_after_rollback.await?, StatusCode::OK);
    let versions_after_patch: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM scarlett_scorer_definition_versions WHERE "scorerDefinitionId"=$1"#,
    )
    .bind(id)
    .fetch_one(&fixture.pool)
    .await?;
    assert_eq!(versions_after_patch, 2);

    let mut delete_tx = fixture.pool.begin().await?;
    let blocker_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *delete_tx)
        .await?;
    sqlx::query("DELETE FROM scarlett_scorer_definitions WHERE id=$1")
        .bind(id)
        .execute(&mut *delete_tx)
        .await?;
    sqlx::query(r#"DELETE FROM scarlett_scorer_definition_versions WHERE "scorerDefinitionId"=$1"#)
        .bind(id)
        .execute(&mut *delete_tx)
        .await?;
    let patch_router = router.clone();
    let patch_path = item.clone();
    let patch_after_delete = tokio::spawn(async move {
        let request = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(Method::PATCH)
            .uri(patch_path)
            .header("origin", "http://localhost")
            .header(header::HOST, "localhost")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(r#"{"instructions":"after delete"}"#));
        match request {
            Ok(request) => match patch_router.oneshot(request).await {
                Ok(response) => response.status(),
                Err(never) => match never {},
            },
            Err(_) => StatusCode::BAD_REQUEST,
        }
    });
    wait_for_scorer_parent_lock(&fixture.pool, blocker_pid).await?;
    delete_tx.commit().await?;
    assert_eq!(patch_after_delete.await?, StatusCode::NOT_FOUND);
    let remaining_versions: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM scarlett_scorer_definition_versions WHERE "scorerDefinitionId"=$1"#,
    )
    .bind(id)
    .fetch_one(&fixture.pool)
    .await?;
    assert_eq!(remaining_versions, 0);
    Ok(())
}

#[tokio::test]
async fn scorer_delete_removes_its_versions_and_leaves_other_scorer_intact() -> TestResult {
    let fixture = fixture().await?;
    let router = mounted(&fixture).await?;
    let first = "version-replay-delete-scorer-a";
    let second = "version-replay-delete-scorer-b";
    create(
        &router,
        SCORERS,
        json!({"id":first,"name":"Scorer A","type":"llm-judge","instructions":"a"}),
    )
    .await?;
    create(
        &router,
        SCORERS,
        json!({"id":second,"name":"Scorer B","type":"llm-judge","instructions":"b"}),
    )
    .await?;

    sqlx::query(
        r#"UPDATE scarlett_scorer_definitions SET "organizationId"='foreign-org' WHERE id=$1"#,
    )
    .bind(first)
    .execute(&fixture.pool)
    .await?;
    let (status, hidden) =
        send(&router, Method::DELETE, &format!("{SCORERS}/{first}"), None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{hidden}");
    let remaining: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM scarlett_scorer_definition_versions WHERE "scorerDefinitionId"=$1"#,
    )
    .bind(first)
    .fetch_one(&fixture.pool)
    .await?;
    assert_eq!(remaining, 1);
    sqlx::query(r#"UPDATE scarlett_scorer_definitions SET "organizationId"='local' WHERE id=$1"#)
        .bind(first)
        .execute(&fixture.pool)
        .await?;
    let (status, deleted) =
        send(&router, Method::DELETE, &format!("{SCORERS}/{first}"), None).await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    let remaining: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM scarlett_scorer_definition_versions WHERE "scorerDefinitionId"=$1"#,
    )
    .bind(first)
    .fetch_one(&fixture.pool)
    .await?;
    assert_eq!(remaining, 0);
    let (status, removed) = send(
        &router,
        Method::GET,
        &format!("{SCORERS}/{first}?status=draft"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{removed}");
    let (status, removed_versions) = send(
        &router,
        Method::GET,
        &format!("{SCORERS}/{first}/versions"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{removed_versions}");
    assert_eq!(
        version_ids(&router, &format!("{SCORERS}/{second}/versions"))
            .await?
            .len(),
        1
    );
    let (status, survivor) = send(
        &router,
        Method::GET,
        &format!("{SCORERS}/{second}?status=draft"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{survivor}");
    Ok(())
}

#[tokio::test]
async fn encoded_scorer_and_version_segments_round_trip_exactly_once() -> TestResult {
    let fixture = fixture().await?;
    let router = mounted(&fixture).await?;
    let id = "my-scorer space % ✓";
    let encoded_id = "my-scorer%20space%20%25%20%E2%9C%93";
    let item = format!("{SCORERS}/{encoded_id}");
    create(
        &router,
        SCORERS,
        json!({"id":id,"name":"Encoded","type":"llm-judge","instructions":"old"}),
    )
    .await?;

    let (status, loaded) =
        send(&router, Method::GET, &format!("{item}?status=draft"), None).await?;
    assert_eq!(status, StatusCode::OK, "{loaded}");
    assert_eq!(loaded["id"], id);
    let (status, patched) = send(
        &router,
        Method::PATCH,
        &item,
        Some(json!({"instructions":"new"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{patched}");
    let versions = version_ids(&router, &format!("{item}/versions")).await?;
    assert_eq!(versions.len(), 2);
    let version_id = patched["resolvedVersionId"]
        .as_str()
        .ok_or("resolved version id missing")?;
    let encoded_version = version_id.replace('%', "%25").replace(' ', "%20");
    let version_path = format!("{item}/versions/{encoded_version}");
    let (status, version) = send(&router, Method::GET, &version_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{version}");
    assert_eq!(version["id"], version_id);
    let (status, activated) = send(
        &router,
        Method::POST,
        &format!("{version_path}/activate"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{activated}");
    assert_eq!(activated["activeVersionId"], version_id);

    let (status, malformed) = send(&router, Method::GET, &format!("{SCORERS}/bad%2"), None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{malformed}");
    let (status, deleted) = send(&router, Method::DELETE, &item, None).await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    Ok(())
}

#[tokio::test]
async fn scorer_detail_without_version_returns_ok_not_500() -> TestResult {
    let fixture = fixture().await?;
    let router = mounted(&fixture).await?;
    create(&router, SCORERS, json!({"id":"null-parent-scorer","name":"NullParent","type":"faithfulness","instructions":"x"})).await?;
    sqlx::query("DELETE FROM scarlett_scorer_definition_versions WHERE \"scorerDefinitionId\"=$1")
        .bind("null-parent-scorer")
        .execute(&fixture.pool)
        .await?;
    let (status, detail) = send(
        &router,
        Method::GET,
        "/api/stored/scorers/null-parent-scorer",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["id"], "null-parent-scorer");
    Ok(())
}
