use super::{Cursor, IDLE_LIMIT, Journal, MAX_EVENTS, WORKFLOW, status};
use axum::http::{HeaderMap, StatusCode};
use super::super::agent_subscribe::lease;
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::{error::Error, time::Duration};
use tokio::time::Instant;

type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

const OWNER: &str = "lifecycle-owner";
const AGENT: &str = "code-agent";
const PROJECT: uuid::Uuid = uuid::Uuid::nil();

fn tenant() -> scarlett_runtime::pg::memory_api::MemoryScope {
    scarlett_runtime::pg::memory_api::MemoryScope::new("local", PROJECT)
}

fn other_tenant() -> scarlett_runtime::pg::memory_api::MemoryScope {
    scarlett_runtime::pg::memory_api::MemoryScope::new(
        "local",
        uuid::Uuid::from_u128(0x0000_0000_0000_0000_0000_0000_0000_0002),
    )
}

async fn fixture() -> TestResult<(ReplayDb, PgPool)> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let pool = PgPool::connect(&db.url()).await?;
    sqlx::query("CREATE TABLE public.scarlett_threads (id text PRIMARY KEY, org_id text, project_id uuid)")
        .execute(&pool)
        .await?;
    sqlx::query(
        "INSERT INTO public.scarlett_threads (id, org_id, project_id)
         SELECT id, $1, $2 FROM unnest(ARRAY['shared-thread','takeover-thread','leased-thread','abort-thread']) AS threads(id)",
    )
    .bind(tenant().org_id())
    .bind(tenant().project_id())
    .execute(&pool)
    .await?;
    Ok((db, pool))
}

async fn create_schema(pool: &PgPool, snapshot_type: &str) -> TestResult {
    let snapshot_type = match snapshot_type {
        "text" | "jsonb" => snapshot_type,
        _ => return Err("unsupported snapshot test type".into()),
    };
    sqlx::raw_sql(
        r#"
        DROP TABLE IF EXISTS public.scarlett_workflow_run_entries CASCADE;
        DROP TABLE IF EXISTS public.scarlett_workflow_snapshot CASCADE;
        "#,
    )
    .execute(pool)
    .await?;
    sqlx::raw_sql(&format!(
        r#"
        CREATE TABLE public.scarlett_workflow_snapshot (
            workflow_name text NOT NULL,
            run_id text NOT NULL,
            snapshot {snapshot_type} NOT NULL,
            "resourceId" text,
            "createdAt" timestamptz NOT NULL DEFAULT now(),
            "updatedAt" timestamptz NOT NULL DEFAULT now(),
            "updatedAtZ" timestamptz NOT NULL DEFAULT now(),
            PRIMARY KEY (workflow_name, run_id)
        );
        CREATE TABLE public.scarlett_workflow_run_entries (
            workflow_name text NOT NULL,
            run_id text NOT NULL,
            seq integer NOT NULL,
            kind text NOT NULL,
            payload jsonb NOT NULL,
            PRIMARY KEY (workflow_name, run_id, seq)
        );
        "#,
    ))
    .execute(pool)
    .await?;
    sqlx::raw_sql(include_str!(
        "../../../../../migrations/0482-agent-thread-leases.sql"
    ))
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_run(pool: &PgPool, snapshot_type: &str, run_id: &str, state: &str) -> TestResult {
    seed_run_for(pool, snapshot_type, run_id, state, &tenant()).await
}

async fn seed_run_for(
    pool: &PgPool,
    snapshot_type: &str,
    run_id: &str,
    state: &str,
    tenant: &scarlett_runtime::pg::memory_api::MemoryScope,
) -> TestResult {
    let snapshot = json!({
        "agentId": AGENT,
        "owner": OWNER,
        "status": state,
        "count": i32::from(state == "running"),
        "orgId": tenant.org_id(),
        "projectId": tenant.project_id().to_string()
    });
    if snapshot_type == "text" {
        sqlx::query(
            r#"INSERT INTO public.scarlett_workflow_snapshot
            (workflow_name,run_id,snapshot) VALUES ($1,$2,$3::text)"#,
        )
        .bind(WORKFLOW)
        .bind(run_id)
        .bind(snapshot.to_string())
        .execute(pool)
        .await?;
    } else {
        sqlx::query(
            r#"INSERT INTO public.scarlett_workflow_snapshot
            (workflow_name,run_id,snapshot) VALUES ($1,$2,$3::jsonb)"#,
        )
        .bind(WORKFLOW)
        .bind(run_id)
        .bind(sqlx::types::Json(snapshot))
        .execute(pool)
        .await?;
    }
    Ok(())
}

async fn seed_event(pool: &PgPool, run_id: &str) -> TestResult {
    for (seq, event) in [
        (4, json!({"type":"first","index":0})),
        (8, json!({"type":"abort"})),
        (12, json!({"type":"second","index":1})),
    ] {
        sqlx::query(
            r#"INSERT INTO public.scarlett_workflow_run_entries
            (workflow_name,run_id,seq,kind,payload) VALUES ($1,$2,$3,'agent-event',$4)"#,
        )
        .bind(WORKFLOW)
        .bind(run_id)
        .bind(seq)
        .bind(sqlx::types::Json(event))
        .execute(pool)
        .await?;
    }
    Ok(())
}

#[tokio::test]
async fn observing_a_finished_run_streams_committed_events_without_creating_a_run() -> TestResult {
    let (_db, pool) = fixture().await?;
    create_schema(&pool, "jsonb").await?;
    seed_run(&pool, "jsonb", "observed", "finished").await?;
    seed_event(&pool, "observed").await?;
    let response = super::observe(
        &pool, &tenant(), "observed".to_owned(), OWNER, AGENT, 0.25, &HeaderMap::new(),
    );
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[axum::http::header::CONTENT_TYPE], "text/event-stream");
    let body = axum::body::to_bytes(response.into_body(), 16_384).await?;
    let body = std::str::from_utf8(&body)?;
    let events: Vec<Value> = body.split("\n\n").filter(|frame| !frame.is_empty())
        .map(|frame| serde_json::from_str(frame.trim_start_matches("data: ")))
        .collect::<Result<_, _>>()?;
    assert_eq!(events.iter().map(|event| &event["type"]).collect::<Vec<_>>(),
        vec![&json!("second"), &json!("abort")]);
    let runs: i64 = sqlx::query_scalar("SELECT count(*) FROM public.scarlett_workflow_snapshot")
        .fetch_one(&pool).await?;
    assert_eq!(runs, 1);
    Ok(())
}

#[tokio::test]
async fn replay_accepts_negative_and_fractional_event_indices() -> TestResult {
    let (_db, pool) = fixture().await?;
    create_schema(&pool, "jsonb").await?;
    seed_run(&pool, "jsonb", "offsets", "finished").await?;
    seed_event(&pool, "offsets").await?;
    for (offset, expected) in [
        (-1.0, vec!["first", "second", "abort"]),
        (0.25, vec!["second", "abort"]),
        (1.5, vec!["abort"]),
    ] {
        let mut cursor = Cursor {
            pool: pool.clone(),
            tenant: tenant(),
            run_id: "offsets".to_owned(),
            owner: OWNER.to_owned(),
            agent_id: AGENT.to_owned(),
            offset,
            unnumbered_seq: None,
            idle: Instant::now() + Duration::from_secs(1),
            truncation_reported: false,
            closed: false,
        };
        let chunk = cursor.next().await?;
        let actual = chunk.map_or_else(Vec::new, |chunk| {
            chunk
                .split("\n\n")
                .filter(|frame| !frame.is_empty())
                .map(|frame| {
                    serde_json::from_str::<Value>(frame.trim_start_matches("data: "))
                        .expect("valid replay event")["type"]
                        .as_str()
                        .expect("event type")
                        .to_owned()
                })
                .collect()
        });
        assert_eq!(actual, expected, "offset {offset}");
    }
    Ok(())
}

fn cursor(pool: &PgPool, run_id: &str) -> Cursor {
    Cursor {
        pool: pool.clone(),
        tenant: tenant(),
        run_id: run_id.to_owned(),
        owner: OWNER.to_owned(),
        agent_id: AGENT.to_owned(),
        offset: 0.0,
        unnumbered_seq: None,
        idle: Instant::now() + Duration::from_secs(1),
        truncation_reported: false,
        closed: false,
    }
}

async fn seed_events(pool: &PgPool, run_id: &str, events: &[Value]) -> TestResult {
    for (seq, event) in events.iter().enumerate() {
        sqlx::query(
            r#"INSERT INTO public.scarlett_workflow_run_entries
            (workflow_name,run_id,seq,kind,payload) VALUES ($1,$2,$3,'agent-event',$4)"#,
        )
        .bind(WORKFLOW)
        .bind(run_id)
        .bind(i32::try_from(seq)?)
        .bind(sqlx::types::Json(event))
        .execute(pool)
        .await?;
    }
    Ok(())
}

#[tokio::test]
async fn replay_continues_past_suspension_and_error_frames() -> TestResult {
    let (_db, pool) = fixture().await?;
    create_schema(&pool, "jsonb").await?;
    seed_run(&pool, "jsonb", "resumed", "running").await?;
    seed_events(
        &pool,
        "resumed",
        &[
            json!({"type":"finish","index":0,"payload":{"finishReason":"suspended"}}),
            json!({"type":"error","index":1,"payload":{"error":"retryable"}}),
            json!({"type":"finish","index":2,"payload":{"finishReason":"stop"}}),
            json!({"type":"after","index":3}),
        ],
    )
    .await?;
    let mut resumed = cursor(&pool, "resumed");
    let chunk = resumed.next().await?.ok_or("missing resumed events")?;
    assert!(chunk.contains("suspended"));
    assert!(chunk.contains("retryable"));
    assert!(chunk.contains("stop"));
    assert!(!chunk.contains("after"));
    assert!(resumed.closed);

    seed_run(&pool, "jsonb", "suspended", "suspended").await?;
    seed_events(
        &pool,
        "suspended",
        &[
            json!({"type":"tool-call-approval","index":0}),
            json!({"type":"finish","index":1,"payload":{"finishReason":"suspended"}}),
        ],
    )
    .await?;
    let mut suspended = cursor(&pool, "suspended");
    let chunk = suspended.next().await?.ok_or("missing suspended events")?;
    assert!(chunk.contains("tool-call-approval"));
    assert!(chunk.contains("suspended"));
    assert!(suspended.closed);
    assert_eq!(suspended.next().await?, None);

    seed_run(&pool, "jsonb", "failed", "failed").await?;
    seed_events(
        &pool,
        "failed",
        &[json!({"type":"error","index":0,"payload":{"error":"failed"}})],
    )
    .await?;
    let mut failed = cursor(&pool, "failed");
    let chunk = failed.next().await?.ok_or("missing failed event")?;
    assert!(chunk.contains("failed"));
    assert!(failed.closed);
    assert_eq!(failed.next().await?, None);
    Ok(())
}

#[tokio::test]
async fn overflow_persists_prefix_and_replay_reports_failure() -> TestResult {
    let (_db, pool) = fixture().await?;
    create_schema(&pool, "jsonb").await?;
    seed_run(&pool, "jsonb", "overflow", "suspended").await?;
    sqlx::query(
        "UPDATE public.scarlett_workflow_snapshot SET snapshot=jsonb_set(jsonb_set(jsonb_set(snapshot,'{count}',to_jsonb($2::int)),'{bytes}','0'::jsonb),'{threadId}','null'::jsonb) WHERE workflow_name=$1 AND run_id=$3",
    )
    .bind(WORKFLOW)
    .bind(MAX_EVENTS - 1)
    .bind("overflow")
    .execute(&pool)
    .await?;
    let mut journal = Journal::open(
        true,
        &pool,
        AGENT,
        "overflow",
        OWNER,
        None,
        &tenant(),
        &Default::default(),
    )
    .await
    .map_err(|_| "could not resume journal")?;
    let mut chunk = String::from("data: {\"type\":\"first\"}\n\ndata: {\"type\":\"second\"}\n\n");
    assert!(journal.append(&mut chunk, "running").await.is_err());
    assert!(chunk.contains("first"));
    assert!(!chunk.contains("second"));
    assert_eq!(
        status(&pool, AGENT, "overflow", OWNER, &tenant()).await?,
        Some(false)
    );
    let (count, truncated): (i32, bool) = sqlx::query_as(
        "SELECT (snapshot->>'count')::int, snapshot->>'replayTruncated'='true' FROM public.scarlett_workflow_snapshot WHERE workflow_name=$1 AND run_id=$2",
    )
    .bind(WORKFLOW)
    .bind("overflow")
    .fetch_one(&pool)
    .await?;
    assert_eq!(count, MAX_EVENTS);
    assert!(truncated);
    let mut cursor = Cursor {
        pool: pool.clone(),
        tenant: tenant(),
        run_id: "overflow".to_owned(),
        owner: OWNER.to_owned(),
        agent_id: AGENT.to_owned(),
        offset: f64::from(MAX_EVENTS - 1),
        unnumbered_seq: None,
        idle: Instant::now() + Duration::from_secs(1),
        truncation_reported: false,
        closed: false,
    };
    let first = cursor.next().await?.ok_or("missing accepted event")?;
    assert!(first.contains("\"type\":\"first\""));
    assert!(first.contains("\"index\":65535"));
    let terminal = cursor
        .next()
        .await?
        .ok_or("missing replay truncation event")?;
    assert!(terminal.contains("Agent event journal limit exceeded"));
    assert_eq!(cursor.next().await?, None);
    Ok(())
}

#[tokio::test]
async fn status_and_replay_support_text_and_jsonb_snapshots() -> TestResult {
    let (_db, pool) = fixture().await?;
    for snapshot_type in ["text", "jsonb"] {
        create_schema(&pool, snapshot_type).await?;
        seed_run(&pool, snapshot_type, "running", "running").await?;
        seed_event(&pool, "running").await?;
        seed_run(&pool, snapshot_type, "finished", "finished").await?;
        seed_event(&pool, "finished").await?;

        assert_eq!(
            status(&pool, AGENT, "running", OWNER, &tenant()).await?,
            Some(true)
        );
        assert_eq!(
            status(&pool, AGENT, "finished", OWNER, &tenant()).await?,
            Some(false)
        );
        assert_eq!(
            status(&pool, AGENT, "missing", OWNER, &tenant()).await?,
            None
        );
        assert_eq!(
            status(&pool, "another-agent", "running", OWNER, &tenant()).await?,
            None
        );
        assert_eq!(
            status(&pool, AGENT, "running", "another-owner", &tenant()).await?,
            None
        );
        assert_eq!(
            status(&pool, AGENT, "running", OWNER, &other_tenant()).await?,
            None
        );
        let mut foreign_owner = Cursor {
            pool: pool.clone(),
            tenant: tenant(),
            run_id: "running".to_owned(),
            owner: "another-owner".to_owned(),
            agent_id: AGENT.to_owned(),
            offset: 0.0,
            unnumbered_seq: None,
            idle: Instant::now() + Duration::from_secs(1),
            truncation_reported: false,
            closed: false,
        };
        assert!(matches!(
            foreign_owner.next().await,
            Err(sqlx::Error::RowNotFound)
        ));
        let mut foreign_agent = Cursor {
            pool: pool.clone(),
            tenant: tenant(),
            run_id: "running".to_owned(),
            owner: OWNER.to_owned(),
            agent_id: "another-agent".to_owned(),
            offset: 0.0,
            unnumbered_seq: None,
            idle: Instant::now() + Duration::from_secs(1),
            truncation_reported: false,
            closed: false,
        };
        assert!(matches!(
            foreign_agent.next().await,
            Err(sqlx::Error::RowNotFound)
        ));

        let mut running = Cursor {
            pool: pool.clone(),
            tenant: tenant(),
            run_id: "running".to_owned(),
            owner: OWNER.to_owned(),
            agent_id: AGENT.to_owned(),
            offset: 0.0,
            unnumbered_seq: None,
            idle: Instant::now() + IDLE_LIMIT,
            truncation_reported: false,
            closed: false,
        };
        assert_eq!(
            running.next().await?,
            Some("data: {\"type\":\"first\",\"index\":0}\n\ndata: {\"type\":\"second\",\"index\":1}\n\ndata: {\"type\":\"abort\"}\n\n".to_owned())
        );

        let mut finished = Cursor {
            pool: pool.clone(),
            tenant: tenant(),
            run_id: "finished".to_owned(),
            owner: OWNER.to_owned(),
            agent_id: AGENT.to_owned(),
            offset: 0.0,
            unnumbered_seq: None,
            idle: Instant::now() + Duration::from_secs(1),
            truncation_reported: false,
            closed: false,
        };
        assert_eq!(
            finished.next().await?,
            Some("data: {\"type\":\"first\",\"index\":0}\n\ndata: {\"type\":\"second\",\"index\":1}\n\ndata: {\"type\":\"abort\"}\n\n".to_owned())
        );
        assert_eq!(finished.next().await?, None);
    }
    Ok(())
}

#[tokio::test]
async fn foreign_run_ids_conflict_on_create_and_answer_not_found_on_access() -> TestResult {
    let (_db, pool) = fixture().await?;
    create_schema(&pool, "jsonb").await?;
    seed_run(&pool, "jsonb", "shared-id", "suspended").await?;
    seed_event(&pool, "shared-id").await?;

    let created = Journal::open(
        false,
        &pool,
        AGENT,
        "shared-id",
        OWNER,
        None,
        &other_tenant(),
        &Default::default(),
    )
    .await;
    let response = created
        .err()
        .ok_or("foreign create unexpectedly succeeded")?;
    assert_eq!(response.status(), axum::http::StatusCode::CONFLICT);
    let body = axum::body::to_bytes(response.into_body(), 4096).await?;
    let body: Value = serde_json::from_slice(&body)?;
    assert_eq!(body, json!({"error":"Run id can't be used"}));

    let same_project = Journal::open(
        false,
        &pool,
        AGENT,
        "shared-id",
        OWNER,
        None,
        &tenant(),
        &Default::default(),
    )
    .await;
    let response = same_project
        .err()
        .ok_or("duplicate create unexpectedly succeeded")?;
    assert_eq!(response.status(), axum::http::StatusCode::CONFLICT);
    let body = axum::body::to_bytes(response.into_body(), 4096).await?;
    let body: Value = serde_json::from_slice(&body)?;
    assert_eq!(body, json!({"error":"Agent run already exists"}));

    let resumed = Journal::open(
        true,
        &pool,
        AGENT,
        "shared-id",
        OWNER,
        None,
        &other_tenant(),
        &Default::default(),
    )
    .await;
    let response = resumed
        .err()
        .ok_or("foreign resume unexpectedly succeeded")?;
    assert_eq!(response.status(), axum::http::StatusCode::NOT_FOUND);

    assert_eq!(
        status(&pool, AGENT, "shared-id", OWNER, &other_tenant()).await?,
        None
    );
    let mut foreign = Cursor {
        pool: pool.clone(),
        tenant: other_tenant(),
        run_id: "shared-id".to_owned(),
        owner: OWNER.to_owned(),
        agent_id: AGENT.to_owned(),
        offset: 0.0,
        unnumbered_seq: None,
        idle: Instant::now() + Duration::from_secs(1),
        truncation_reported: false,
        closed: false,
    };
    assert!(matches!(
        foreign.next().await,
        Err(sqlx::Error::RowNotFound)
    ));

    let saved: String = sqlx::query_scalar(
        "SELECT snapshot::text FROM public.scarlett_workflow_snapshot WHERE workflow_name=$1 AND run_id=$2",
    )
    .bind(WORKFLOW)
    .bind("shared-id")
    .fetch_one(&pool)
    .await?;
    let saved: Value = serde_json::from_str(&saved)?;
    assert_eq!(saved["status"], json!("suspended"));
    assert_eq!(saved["orgId"], json!(tenant().org_id()));
    assert_eq!(saved["projectId"], json!(tenant().project_id().to_string()));
    Ok(())
}

async fn seed_scoped_run(
    pool: &PgPool,
    tenant: &scarlett_runtime::pg::memory_api::MemoryScope,
    thread_id: &str,
    run_id: &str,
) -> TestResult {
    let snapshot = json!({
        "agentId": AGENT,
        "owner": OWNER,
        "status": "suspended",
        "threadId": thread_id,
        "resourceId": "local",
        "count": 0,
        "bytes": 0,
        "epoch": 0,
        "orgId": tenant.org_id(),
        "projectId": tenant.project_id().to_string()
    });
    sqlx::query(
        r#"INSERT INTO public.scarlett_workflow_snapshot
        (workflow_name,run_id,"resourceId",snapshot) VALUES ($1,$2,'local',$3)"#,
    )
    .bind(WORKFLOW)
    .bind(run_id)
    .bind(sqlx::types::Json(snapshot))
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn scoped_journals_isolate_identical_threads_across_projects() -> TestResult {
    let (_db, pool) = fixture().await?;
    create_schema(&pool, "jsonb").await?;
    let first_tenant = tenant();
    let second_tenant = other_tenant();
    seed_scoped_run(&pool, &first_tenant, "shared-thread", "first-run").await?;
    seed_scoped_run(&pool, &second_tenant, "shared-thread", "second-run").await?;
    let mut first = Journal::open(
        true,
        &pool,
        AGENT,
        "first-run",
        OWNER,
        Some(("local", "shared-thread")),
        &first_tenant,
        &Default::default(),
    )
    .await
    .map_err(|_| "first project resume failed")?;
    let mut second = Journal::open(
        true,
        &pool,
        AGENT,
        "second-run",
        OWNER,
        Some(("local", "shared-thread")),
        &second_tenant,
        &Default::default(),
    )
    .await
    .map_err(|_| "second project resume was blocked by first project")?;
    super::lease::request_abort_scoped(
        &pool,
        (first_tenant.org_id(), first_tenant.project_id()),
        AGENT,
        Some("local"),
        "shared-thread",
        Some("first-run"),
    )
    .await?;
    let mut first_chunk = String::from("data: {\"type\":\"first\"}\n\n");
    assert!(first.append(&mut first_chunk, "running").await.is_err());
    let mut second_chunk = String::from("data: {\"type\":\"second\"}\n\n");
    second.append(&mut second_chunk, "running").await?;
    let statuses: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT run_id,snapshot->>'status' FROM public.scarlett_workflow_snapshot
        WHERE workflow_name=$1 AND run_id IN ('first-run','second-run') ORDER BY run_id"#,
    )
    .bind(WORKFLOW)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        statuses,
        vec![
            ("first-run".to_owned(), "running".to_owned()),
            ("second-run".to_owned(), "running".to_owned())
        ]
    );
    drop(first);
    let third = Journal::open(
        false,
        &pool,
        AGENT,
        "second-run-contender",
        OWNER,
        Some(("local", "shared-thread")),
        &second_tenant,
        &Default::default(),
    )
    .await;
    assert_eq!(third.err().map(|response| response.status()), Some(axum::http::StatusCode::CONFLICT));
    drop(second);
    let mut released = false;
    for _ in 0..50 {
        let remaining: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM public.scarlett_agent_thread_leases WHERE run_id='first-run'",
        )
        .fetch_one(&pool)
        .await?;
        if remaining == 0 {
            released = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(released);
    let third = Journal::open(
        false,
        &pool,
        AGENT,
        "first-run-restarted",
        OWNER,
        Some(("local", "shared-thread")),
        &first_tenant,
        &Default::default(),
    )
    .await;
    assert!(third.is_ok());
    Ok(())
}

#[tokio::test]
async fn foreign_scoped_resume_leaves_snapshot_and_lease_untouched() -> TestResult {
    let (_db, pool) = fixture().await?;
    create_schema(&pool, "jsonb").await?;
    seed_scoped_run(&pool, &tenant(), "foreign-thread", "foreign-run").await?;
    let response = Journal::open(
        true,
        &pool,
        AGENT,
        "foreign-run",
        OWNER,
        Some(("local", "foreign-thread")),
        &other_tenant(),
        &Default::default(),
    )
    .await
    .err()
    .ok_or("foreign resume unexpectedly succeeded")?;
    assert_eq!(response.status(), axum::http::StatusCode::NOT_FOUND);
    let saved: Value = sqlx::query_scalar(
        "SELECT snapshot FROM public.scarlett_workflow_snapshot WHERE workflow_name=$1 AND run_id=$2",
    )
    .bind(WORKFLOW)
    .bind("foreign-run")
    .fetch_one(&pool)
    .await?;
    assert_eq!(saved["status"], json!("suspended"));
    let leases: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM public.scarlett_agent_thread_leases WHERE run_id='foreign-run'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(leases, 0);
    Ok(())
}

#[tokio::test]
async fn foreign_thread_lease_rejects_second_server_journal() -> TestResult {
    let (_db, pool) = fixture().await?;
    create_schema(&pool, "jsonb").await?;
    lease::acquire_foreign(&pool, AGENT, Some("local"), "shared-thread", "foreign-run")
        .await
        .map_err(|_| "foreign lease acquisition failed")?;
    let response = Journal::open(
        false,
        &pool,
        AGENT,
        "local-run",
        OWNER,
        Some(("local", "shared-thread")),
        &tenant(),
        &HeaderMap::new(),
    )
    .await;
    let response = match response {
        Ok(_) => return Err("second server acquired a live thread lease".into()),
        Err(response) => response,
    };
    assert_eq!(response.status(), StatusCode::CONFLICT);
    Ok(())
}

#[tokio::test]
async fn stale_journal_cannot_append_after_foreign_takeover() -> TestResult {
    let (_db, pool) = fixture().await?;
    create_schema(&pool, "jsonb").await?;
    let mut stale = Journal::open(
        false,
        &pool,
        AGENT,
        "stale-run",
        OWNER,
        Some(("local", "takeover-thread")),
        &tenant(),
        &HeaderMap::new(),
    )
    .await
    .map_err(|_| "could not open stale journal")?;
    sqlx::query(
        r#"UPDATE public.scarlett_agent_thread_leases SET expires_at=now()-interval '1 second'
           WHERE agent_id=$1 AND thread_id=$2"#,
    )
    .bind(AGENT)
    .bind("takeover-thread")
    .execute(&pool)
    .await?;
    lease::acquire_foreign(&pool, AGENT, Some("local"), "takeover-thread", "foreign-run")
        .await
        .map_err(|_| "foreign takeover failed")?;
    let mut chunk = String::from("data: {\"type\":\"stale\"}\n\n");
    assert!(stale.append(&mut chunk, "running").await.is_err());
    let events: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM public.scarlett_workflow_run_entries WHERE workflow_name=$1 AND run_id=$2",
    )
    .bind(WORKFLOW)
    .bind("stale-run")
    .fetch_one(&pool)
    .await?;
    assert_eq!(events, 0);
    Ok(())
}

#[tokio::test]
async fn crash_recovery_aborts_only_unleased_running_journals() -> TestResult {
    let (_db, pool) = fixture().await?;
    create_schema(&pool, "jsonb").await?;
    for (run_id, thread, age) in [
        ("orphaned-run", "orphan-thread", "1 hour"),
        ("leased-run", "leased-thread", "1 hour"),
        ("fresh-run", "fresh-thread", "0 seconds"),
    ] {
        sqlx::query(&format!(
            r#"INSERT INTO public.scarlett_workflow_snapshot
               (workflow_name,run_id,"resourceId",snapshot,"createdAt","updatedAt","updatedAtZ")
               VALUES ($1,$2,'local',$3,now()-interval '{age}',now()-interval '{age}',now()-interval '{age}')"#
        ))
        .bind(WORKFLOW)
        .bind(run_id)
        .bind(sqlx::types::Json(json!({
            "agentId": AGENT,
            "owner": OWNER,
            "status": "running",
            "threadId": thread,
            "resourceId": "local",
            "count": 0,
            "orgId": tenant().org_id(),
            "projectId": tenant().project_id().to_string()
        })))
        .execute(&pool)
        .await?;
    }
    let live = lease::acquire(&pool, AGENT, Some("local"), "leased-thread", "leased-run")
        .await
        .map_err(|_| "could not acquire live lease")?;
    let held = lease::HeldLease::track(live, None);
    lease::close_orphaned(&pool, WORKFLOW).await?;
    assert_eq!(status(&pool, AGENT, "orphaned-run", OWNER, &tenant()).await?, Some(false));
    assert_eq!(status(&pool, AGENT, "leased-run", OWNER, &tenant()).await?, Some(true));
    assert_eq!(status(&pool, AGENT, "fresh-run", OWNER, &tenant()).await?, Some(true));
    drop(held);
    Ok(())
}

#[tokio::test]
async fn abort_request_fences_renewal_and_append() -> TestResult {
    let (_db, pool) = fixture().await?;
    create_schema(&pool, "jsonb").await?;
    let mut journal = Journal::open(
        false,
        &pool,
        AGENT,
        "abort-run",
        OWNER,
        Some(("local", "abort-thread")),
        &tenant(),
        &HeaderMap::new(),
    )
    .await
    .map_err(|_| "could not open journal")?;
    assert!(
        lease::request_abort(&pool, AGENT, Some("local"), "abort-thread", Some("abort-run"))
            .await?
    );
    let mut chunk = String::from("data: {\"type\":\"after-abort\"}\n\n");
    assert!(journal.append(&mut chunk, "running").await.is_err());
    let events: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM public.scarlett_workflow_run_entries WHERE workflow_name=$1 AND run_id=$2",
    )
    .bind(WORKFLOW)
    .bind("abort-run")
    .fetch_one(&pool)
    .await?;
    assert_eq!(events, 0);
    Ok(())
}

#[tokio::test]
async fn replay_strips_internal_journaled_at_stamp() -> TestResult {
    let (_db, pool) = fixture().await?;
    create_schema(&pool, "jsonb").await?;
    seed_run(&pool, "jsonb", "stamped", "finished").await?;
    seed_event(&pool, "stamped").await?;
    sqlx::query(
        r#"UPDATE public.scarlett_workflow_run_entries
           SET payload=payload || jsonb_build_object('journaledAt', 1700000000000::bigint)
           WHERE workflow_name=$1 AND run_id=$2"#,
    )
    .bind(WORKFLOW)
    .bind("stamped")
    .execute(&pool)
    .await?;
    let mut cursor = Cursor {
        pool: pool.clone(),
        tenant: tenant(),
        run_id: "stamped".to_owned(),
        owner: OWNER.to_owned(),
        agent_id: AGENT.to_owned(),
        offset: 0.0,
        unnumbered_seq: None,
        idle: Instant::now() + Duration::from_secs(1),
        truncation_reported: false,
        closed: false,
    };
    let chunk = cursor.next().await?.ok_or("missing replay events")?;
    assert!(!chunk.contains("journaledAt"));
    assert!(chunk.contains("\"type\":\"first\""));
    Ok(())
}
