use super::*;
use axum::http::HeaderMap;
use replay_db_rs::{ReplayDb, ToolPaths};
use scarlett_runtime::{
    pg::workflow_schema,
    workflow::{journal, replay},
};
use serde_json::{Value, json};

pub(super) const PROJECT: &str = "11111111-1111-1111-1111-111111111111";

pub(super) fn workflow(id: &str, metadata: Value, graph: Value) -> Value {
    json!({
        "id": id,
        "description": "native integration fixture",
        "metadata": metadata,
        "inputSchema": {},
        "outputSchema": {},
        "stateSchema": null,
        "requestContextSchema": null,
        "graph": graph,
        "schedule": null,
        "status": "active",
        "source": "test",
        "authorId": null,
        "createdAt": "2026-01-01T00:00:00",
        "updatedAt": "2026-01-01T00:00:00"
    })
}

pub(super) async fn fixture_definition(
    id: &str,
    definition: Value,
) -> (ReplayDb, ProjectReads, Value) {
    let db = ReplayDb::start(ToolPaths::from_path().expect("tool paths"))
        .await
        .expect("tool database");
    let storage =
        crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(&db.url());
    workflow_schema::initialize_public_workflow_schema(&storage.pool)
        .await
        .expect("workflow schema");
    sqlx::query("CREATE TABLE IF NOT EXISTS public.scarlett_workflow_definitions (id TEXT PRIMARY KEY, description TEXT, metadata JSONB, \"inputSchema\" JSONB NOT NULL, \"outputSchema\" JSONB NOT NULL, \"stateSchema\" JSONB, \"requestContextSchema\" JSONB, graph JSONB NOT NULL, schedule JSONB, status TEXT NOT NULL, source TEXT NOT NULL, \"authorId\" TEXT, \"createdAt\" TIMESTAMP NOT NULL, \"updatedAt\" TIMESTAMP NOT NULL)").execute(&storage.pool).await.expect("definition schema");
    sqlx::query("INSERT INTO public.scarlett_workflow_definitions (id, description, metadata, \"inputSchema\", \"outputSchema\", \"stateSchema\", \"requestContextSchema\", graph, schedule, status, source, \"authorId\", \"createdAt\", \"updatedAt\") VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,CURRENT_TIMESTAMP,CURRENT_TIMESTAMP)").bind(id).bind("native integration fixture").bind(&definition["metadata"]).bind(&definition["inputSchema"]).bind(&definition["outputSchema"]).bind(&definition["stateSchema"]).bind(&definition["requestContextSchema"]).bind(&definition["graph"]).bind(&definition["schedule"]).bind("active").bind("test").bind(Option::<String>::None).execute(&storage.pool).await.expect("definition");
    (db, storage, definition)
}

pub(super) async fn fixture(
    id: &str,
    definition: Value,
    run: &str,
) -> (ReplayDb, ProjectReads, Value) {
    let (db, storage, definition) = fixture_definition(id, definition).await;
    crate::units::factory_scarlett_api_workflows::persist_prepared_run(
        MountedRun {
            pool: &storage.pool,
            workflow_id: id,
            workflow: &definition,
            run_id: run,
            project_id: Some(PROJECT),
        },
        None,
    )
    .await
    .expect("prepared run");
    (db, storage, definition)
}

#[tokio::test]
#[ignore]
async fn native_start_writes_output_path_storage_and_replay() {
    let id = "native-dynamic-integration";
    let run_id = "native-run";
    let graph = json!([
        {"id":"waits","type":"parallel","steps":[
            {"id":"left","type":"sleep","duration":0},
            {"id":"right","type":"sleep","duration":0}
        ]},
        {"id":"result","type":"mapping","mapConfig":"{\"value\":{\"value\":\"done\"}}"}
    ]);
    let (db, storage, definition) = fixture(
        id,
        workflow(id, json!({"scarlettEngine":"scarlett-v1"}), graph),
        run_id,
    )
    .await;
    let run = MountedRun {
        pool: &storage.pool,
        workflow_id: id,
        workflow: &definition,
        run_id,
        project_id: Some(PROJECT),
    };
    let headers = HeaderMap::new();
    let extensions = axum::http::Extensions::new();
    let services = Services {
        storage: &storage,
        extensions: &extensions,
        headers: &headers,
    };
    let result = start(&services, run, &json!({"inputData":{}}), false)
        .await
        .expect("start");
    assert_eq!(result["status"], "success");
    assert_eq!(result["result"], json!({"value":"done"}));
    assert_eq!(
        result["stepExecutionPath"],
        json!(["waits", "left", "right", "result"])
    );
    let stored: Value = sqlx::query_scalar(
        "SELECT header FROM public.scarlett_workflow_runs WHERE workflow_name=$1 AND run_id=$2",
    )
    .bind(id)
    .bind(run_id)
    .fetch_one(&storage.pool)
    .await
    .expect("stored run");
    assert_eq!(stored["result"], json!({"value":"done"}));
    let stored_project: Option<String> = sqlx::query_scalar(
        "SELECT project_id FROM public.scarlett_workflow_runs WHERE workflow_name=$1 AND run_id=$2",
    )
    .bind(id)
    .bind(run_id)
    .fetch_one(&storage.pool)
    .await
    .expect("stored project");
    assert_eq!(stored_project.as_deref(), Some(PROJECT));
    let digest = scarlett_core::workflows::engine::fingerprint(&definition).expect("fingerprint");
    let records = journal::read(
        &storage.pool,
        journal::RunKey {
            workflow: id,
            run: run_id,
            digest: &digest,
        },
    )
    .await
    .expect("journal");
    assert_eq!(
        replay::inspect(&records).expect("replay")["status"],
        "success"
    );
    drop(db);
}

#[tokio::test]
#[ignore]
async fn native_start_rejects_a_missing_project_scope() {
    let id = "native-missing-project";
    let run_id = "native-missing-project-run";
    let graph = json!([{ "id":"result", "type":"mapping", "mapConfig":"{\"value\":{\"value\":\"done\"}}" }]);
    let (db, storage, definition) = fixture_definition(
        id,
        workflow(id, json!({"scarlettEngine":"scarlett-v1"}), graph),
    )
    .await;
    let run = MountedRun {
        pool: &storage.pool,
        workflow_id: id,
        workflow: &definition,
        run_id,
        project_id: None,
    };
    let headers = HeaderMap::new();
    let extensions = axum::http::Extensions::new();
    let services = Services {
        storage: &storage,
        extensions: &extensions,
        headers: &headers,
    };
    assert!(
        start(&services, run, &json!({"inputData":{}}), false)
            .await
            .is_err()
    );
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.scarlett_workflow_runs WHERE workflow_name=$1 AND run_id=$2",
    )
    .bind(id)
    .bind(run_id)
    .fetch_one(&storage.pool)
    .await
    .expect("run count");
    assert_eq!(count, 0);
    drop(db);
}

#[tokio::test]
#[ignore]
async fn unmarked_workflow_requires_a_pinned_run_and_journals_the_result() {
    let id = "unmarked-dynamic-integration";
    let run_id = "pinned-run";
    let graph = json!([{ "id":"result", "type":"mapping", "mapConfig":"{\"value\":{\"value\":\"pinned\"}}" }]);
    let (db, storage, definition) = fixture(id, workflow(id, json!({}), graph), run_id).await;
    let run = MountedRun {
        pool: &storage.pool,
        workflow_id: id,
        workflow: &definition,
        run_id,
        project_id: Some(PROJECT),
    };
    let headers = HeaderMap::new();
    let extensions = axum::http::Extensions::new();
    let services = Services {
        storage: &storage,
        extensions: &extensions,
        headers: &headers,
    };
    let result = start(&services, run, &json!({"inputData":{}}), false)
        .await
        .expect("start");
    assert_eq!(result["result"], json!({"value":"pinned"}));
    let digest = engine::fingerprint(&definition).expect("digest");
    let records = journal::read(
        &storage.pool,
        journal::RunKey {
            workflow: id,
            run: run_id,
            digest: &digest,
        },
    )
    .await
    .expect("journal");
    let replayed = replay::inspect(&records).expect("replay");
    assert_eq!(replayed["status"], "success");
    assert_eq!(replayed["result"], result["result"]);
    let other = MountedRun {
        run_id: "missing-pin",
        ..run
    };
    super::super::persist_prepared_run(other, None)
        .await
        .expect("prepare");
    sqlx::query("UPDATE public.scarlett_workflow_runs SET header = header - 'scarlettEngine' - 'scarlettDigest' WHERE run_id=$1")
        .bind(other.run_id).execute(&storage.pool).await.expect("remove pin");
    let rejected = start(&services, other, &json!({}), true)
        .await
        .expect_err("unpinned");
    assert_eq!(rejected.status(), StatusCode::CONFLICT);
    let stored: String =
        sqlx::query_scalar("SELECT status FROM public.scarlett_workflow_runs WHERE run_id=$1")
            .bind(other.run_id)
            .fetch_one(&storage.pool)
            .await
            .expect("pending");
    assert_eq!(stored, "pending");
    assert!(
        journal::read(
            &storage.pool,
            journal::RunKey {
                workflow: id,
                run: other.run_id,
                digest: &digest
            }
        )
        .await
        .expect("journal")
        .is_empty()
    );
    drop(db);
}

#[tokio::test]
#[ignore]
async fn malformed_engine_is_rejected_before_run() {
    let definition = workflow(
        "malformed-engine",
        json!({"scarlettEngine":"scarlett-v1"}),
        json!([{ "id":"bad", "type":"unsupported" }]),
    );
    let error = scarlett_core::workflows::engine::admit(&definition).expect_err("malformed engine");
    assert!(!error.is_empty());
    let (db, storage, definition) = fixture_definition("malformed-engine", definition).await;
    let run = MountedRun {
        pool: &storage.pool,
        workflow_id: "malformed-engine",
        workflow: &definition,
        run_id: "malformed-run",
        project_id: Some(PROJECT),
    };
    let headers = HeaderMap::new();
    let extensions = axum::http::Extensions::new();
    let services = Services {
        storage: &storage,
        extensions: &extensions,
        headers: &headers,
    };
    assert!(
        start(&services, run, &json!({"inputData":{}}), false)
            .await
            .is_err()
    );
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.scarlett_workflow_runs WHERE workflow_name=$1 AND run_id=$2",
    )
    .bind("malformed-engine")
    .bind("malformed-run")
    .fetch_one(&storage.pool)
    .await
    .expect("run count");
    assert_eq!(count, 0);
    drop(db);
}

#[tokio::test]
#[ignore]
async fn failure_input_and_unknown_capability_are_rejected() {
    let definition = workflow(
        "invalid-engine",
        json!({"scarlettEngine":"scarlett-v1"}),
        json!([{ "id":"bad", "type":"agent" }]),
    );
    assert!(scarlett_core::workflows::engine::admit(&definition).is_err());
    let unknown = workflow(
        "unknown-engine",
        json!({"scarlettEngine":"native-v2"}),
        json!([]),
    );
    assert!(scarlett_core::workflows::engine::admit(&unknown).is_err());
}

#[tokio::test]
#[ignore]
async fn pinned_definition_change_keeps_pending_run() {
    let id = "pinned-definition-integration";
    let run_id = "pinned-run";
    let original = workflow(
        id,
        json!({"scarlettEngine":"scarlett-v1"}),
        json!([{ "id":"result", "type":"mapping", "mapConfig":"{\"value\":{\"value\":\"one\"}}" }]),
    );
    let (db, storage, _definition) = fixture(id, original, run_id).await;
    let changed = workflow(
        id,
        json!({"scarlettEngine":"scarlett-v1"}),
        json!([{ "id":"result", "type":"mapping", "mapConfig":"{\"value\":{\"value\":\"two\"}}" }]),
    );
    let run = MountedRun {
        pool: &storage.pool,
        workflow_id: id,
        workflow: &changed,
        run_id,
        project_id: Some(PROJECT),
    };
    let headers = HeaderMap::new();
    let extensions = axum::http::Extensions::new();
    let services = Services {
        storage: &storage,
        extensions: &extensions,
        headers: &headers,
    };
    assert!(
        start(&services, run, &json!({"inputData":{}}), true)
            .await
            .is_err()
    );
    let status: String = sqlx::query_scalar(
        "SELECT status FROM public.scarlett_workflow_runs WHERE workflow_name=$1 AND run_id=$2",
    )
    .bind(id)
    .bind(run_id)
    .fetch_one(&storage.pool)
    .await
    .expect("status");
    assert_eq!(status, "pending");
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM public.scarlett_workflow_engine_events WHERE workflow_name=$1 AND run_id=$2").bind(id).bind(run_id).fetch_one(&storage.pool).await.expect("events");
    assert_eq!(count, 0);
    drop(db);
}

#[tokio::test]
#[ignore]
async fn output_schema_mismatch_persists_failed_result_and_journal() {
    let id = "output-schema-integration";
    let run_id = "output-schema-run";
    let mut definition = workflow(
        id,
        json!({"scarlettEngine":"scarlett-v1"}),
        json!([{ "id":"result", "type":"mapping", "mapConfig":"{\"value\":{\"value\":\"object\"}}" }]),
    );
    definition["outputSchema"] = json!({"type":"string"});
    let (db, storage, definition) = fixture(id, definition, run_id).await;
    let run = MountedRun {
        pool: &storage.pool,
        workflow_id: id,
        workflow: &definition,
        run_id,
        project_id: Some(PROJECT),
    };
    let headers = HeaderMap::new();
    let extensions = axum::http::Extensions::new();
    let services = Services {
        storage: &storage,
        extensions: &extensions,
        headers: &headers,
    };
    let result = start(&services, run, &json!({"inputData":{}}), false)
        .await
        .expect("start");
    assert_eq!(result["status"], "failed");
    assert!(result["error"]["message"].as_str().is_some());
    let digest = scarlett_core::workflows::engine::fingerprint(&definition).expect("fingerprint");
    let records = journal::read(
        &storage.pool,
        journal::RunKey {
            workflow: id,
            run: run_id,
            digest: &digest,
        },
    )
    .await
    .expect("journal");
    let inspected = replay::inspect(&records).expect("replay");
    assert_eq!(inspected["status"], "failed");
    assert!(inspected["error"].is_object());
    drop(db);
}
