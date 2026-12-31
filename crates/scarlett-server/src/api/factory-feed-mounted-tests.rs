use std::error::Error;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, BodyDataStream, Bytes, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use axum::response::Response;
use futures_util::StreamExt as _;
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use tokio::time::timeout;
use tower::ServiceExt as _;

const REQUEST_LIMIT: Duration = Duration::from_secs(5);
const DELIVERY_LIMIT: Duration = Duration::from_secs(2);
const ISOLATION_WINDOW: Duration = Duration::from_millis(120);

async fn request(
    router: &Router,
    method: Method,
    path: &str,
    json_body: Option<Value>,
) -> Result<Response, Box<dyn Error>> {
    let builder = Request::builder()
        .method(method)
        .uri(path)
        .header("origin", "http://localhost")
        .header(header::HOST, "localhost");
    let request = if let Some(value) = json_body {
        builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(value.to_string()))?
    } else {
        builder.body(Body::empty())?
    };
    Ok(timeout(REQUEST_LIMIT, router.clone().oneshot(request)).await??)
}

async fn response_json(response: Response, expected: StatusCode) -> Result<Value, Box<dyn Error>> {
    let status = response.status();
    let bytes = timeout(REQUEST_LIMIT, to_bytes(response.into_body(), 64 * 1024)).await??;
    assert_eq!(status, expected, "{}", String::from_utf8_lossy(&bytes));
    Ok(serde_json::from_slice(&bytes)?)
}

async fn project(router: &Router, name: &str) -> Result<String, Box<dyn Error>> {
    let response = request(
        router,
        Method::POST,
        "/web/factory/projects",
        Some(json!({"name": name})),
    )
    .await?;
    let payload = response_json(response, StatusCode::CREATED).await?;
    Ok(payload["project"]["id"]
        .as_str()
        .ok_or("project ID missing")?
        .to_owned())
}

async fn subscribe(router: &Router, project: &str) -> Result<BodyDataStream, Box<dyn Error>> {
    let path = format!("/web/factory/projects/{project}/feed-events");
    let response = request(router, Method::GET, &path, None).await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "text/event-stream"
    );
    let mut stream = response.into_body().into_data_stream();
    let first = timeout(REQUEST_LIMIT, stream.next())
        .await?
        .ok_or("feed closed before ping")??;
    assert_eq!(first, Bytes::from_static(b": ping\n\n"));
    Ok(stream)
}

struct TransitionFixture {
    _db: ReplayDb,
    router: Router,
    pool: sqlx::PgPool,
    path: String,
    card: String,
    project: String,
    turns: std::sync::Arc<crate::units::factory_scarlett_api_agent_controller::TurnRuntime>,
}

impl TransitionFixture {
    async fn start(next: Option<Value>) -> Result<Self, Box<dyn Error>> {
        Self::start_with_phases(next, None).await
    }

    async fn start_with_phases(
        next: Option<Value>,
        phases: Option<Value>,
    ) -> Result<Self, Box<dyn Error>> {
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let mut storage =
            crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(
                &db.url(),
            );
        storage.native_features = true;
        let pool = storage.pool.clone();
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
        let runtime = crate::units::factory_dispatch_runtime::Runtime::new(
            pool.clone(),
            tokio::sync::watch::channel(false).1,
        );
        let turns = runtime.turns.clone();
        let router = crate::units::router(
            storage,
            Default::default(),
            Default::default(),
            crate::units::Original::Disabled,
            runtime,
        );
        let project = project(&router, "Compiled transition edges").await?;
        let root = format!("/web/factory/projects/{project}");
        let mut queued = json!({"key":"queued","name":"Queued","kind":"resting"});
        if let Some(next) = next {
            queued["nextPhases"] = next;
        }
        let phases = phases.unwrap_or_else(|| {
            json!([queued,
                {"key":"held","name":"Held","kind":"resting"},
                {"key":"busy","name":"Busy","kind":"working","nextPhases":["held"]},
                {"key":"done","name":"Done","kind":"terminal","nextPhases":["queued"]}
            ])
        });
        let response = request(
            &router,
            Method::POST,
            &format!("{root}/boards"),
            Some(json!({"key":"move-test","name":"Move Test","phases":phases})),
        )
        .await?;
        response_json(response, StatusCode::CREATED).await?;
        let items = format!("{root}/work-items");
        let response = request(
            &router,
            Method::POST,
            &items,
            Some(json!({
                "board":"move-test","title":"Test card"
            })),
        )
        .await?;
        let card = response_json(response, StatusCode::OK).await?["workItem"]["id"]
            .as_str()
            .ok_or("work item ID missing")?
            .to_owned();
        let path = format!("{items}/{card}/transition");
        Ok(Self {
            _db: db,
            router,
            pool,
            path,
            card,
            project,
            turns,
        })
    }

    async fn placement(&self) -> Result<(Value, Value, i32), sqlx::Error> {
        sqlx::query_as(
            "SELECT stages, stage_history, revision FROM factory_board_items WHERE id = $1::uuid",
        )
        .bind(&self.card)
        .fetch_one(&self.pool)
        .await
    }

    async fn board_version(&self) -> Result<String, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT version FROM factory_board_versions WHERE org_id = 'local' AND factory_project_id = $1",
        )
        .bind(&self.project)
        .fetch_one(&self.pool)
        .await
    }

    async fn effects(&self, id: uuid::Uuid) -> Result<(i64, i64, i64), sqlx::Error> {
        sqlx::query_as(
            "SELECT count(i.id), count(e.id), count(d.id) FROM factory_rule_ingress i
            LEFT JOIN factory_rule_evaluations e ON e.ingress_id = i.id::text
            LEFT JOIN factory_deferred_decisions d ON d.evaluation_id = e.id::text
            WHERE i.org_id = 'local' AND i.factory_project_id = $1 AND i.identity = $2",
        )
        .bind(&self.project)
        .bind(format!("human:local:{id}"))
        .fetch_one(&self.pool)
        .await
    }

    async fn move_to(
        &self,
        stage: &str,
        revision: i32,
        id: uuid::Uuid,
        status: StatusCode,
    ) -> Result<Value, Box<dyn Error>> {
        self.move_at(&self.path, stage, revision, id, status).await
    }

    async fn move_at(
        &self,
        path: &str,
        stage: &str,
        revision: i32,
        id: uuid::Uuid,
        status: StatusCode,
    ) -> Result<Value, Box<dyn Error>> {
        let response = self.post_move(path, stage, revision, id).await?;
        Ok(response_json(response, status).await?["result"].clone())
    }

    async fn post_move(
        &self,
        path: &str,
        stage: &str,
        revision: i32,
        id: uuid::Uuid,
    ) -> Result<Response, Box<dyn Error>> {
        post_move(
            &self.router,
            path,
            stage,
            revision,
            id,
            "Move from mounted fixture",
        )
        .await
    }
}

async fn post_move(
    router: &Router,
    path: &str,
    stage: &str,
    revision: i32,
    id: uuid::Uuid,
    cause: &str,
) -> Result<Response, Box<dyn Error>> {
    request(router, Method::POST, path, Some(json!({
        "board":"move-test","stage":stage,"expectedRevision":revision,"requestId":id.to_string(),"cause":cause
    }))).await
}

const OLDER_WORK_ITEMS_DDL: &str = "CREATE TABLE IF NOT EXISTS work_items (
    id uuid NOT NULL PRIMARY KEY,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    board text,
    external_source jsonb,
    source_key text,
    claim_key text,
    parent_work_item_id text,
    title text NOT NULL,
    description text,
    stages jsonb NOT NULL,
    stage_history jsonb NOT NULL,
    sessions jsonb NOT NULL,
    metadata jsonb,
    triage_type text,
    autonomy_armed_at timestamp with time zone,
    plans_preapproved_at timestamp with time zone,
    accepted_at timestamp with time zone,
    comment_count integer DEFAULT 0 NOT NULL,
    feed_activity_at timestamp with time zone,
    revision integer DEFAULT 1 NOT NULL,
    created_by text NOT NULL,
    created_at timestamp with time zone NOT NULL,
    updated_by text NOT NULL,
    updated_at timestamp with time zone NOT NULL
)";

#[tokio::test]
async fn mounted_work_item_reads_do_not_touch_the_import_table() -> Result<(), Box<dyn Error>> {
    let f = TransitionFixture::start(None).await?;
    let items = format!("/web/factory/projects/{}/work-items", f.project);
    sqlx::query(
        "WITH shifted AS (
            UPDATE factory_board_phases SET position = position + 1
            WHERE org_id = 'local' AND factory_project_id = $1 AND board_key = 'work'
              AND position >= 1
         )
         INSERT INTO factory_board_phases
            (id, org_id, factory_project_id, board_key, phase_key, position, name, kind, runner)
         VALUES (gen_random_uuid(), 'local', $1, 'work', 'triage', 1, 'Triage',
                 'working', '{\"skill\":\"factory-triage\",\"context\":\"triage\"}')",
    )
    .bind(&f.project)
    .execute(&f.pool)
    .await?;
    sqlx::raw_sql(OLDER_WORK_ITEMS_DDL).execute(&f.pool).await?;
    let older_id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO work_items (id, org_id, factory_project_id, board, title, stages,
             stage_history, sessions, created_by, created_at, updated_by, updated_at)
         VALUES ($1::uuid, 'local', $2, 'work', 'Unimported card', '[]', '[]', '{}',
             'local', now(), 'local', now())",
    )
    .bind(&older_id)
    .bind(&f.project)
    .execute(&f.pool)
    .await?;
    let mut guard = f.pool.begin().await?;
    sqlx::query("LOCK TABLE work_items IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *guard)
        .await?;
    let created = response_json(
        request(
            &f.router,
            Method::POST,
            &items,
            Some(json!({"board":"work","title":"Unstarted native card"})),
        )
        .await?,
        StatusCode::OK,
    )
    .await?;
    let id = created["workItem"]["id"]
        .as_str()
        .ok_or("missing card id")?;
    let filtered = response_json(
        request(
            &f.router,
            Method::GET,
            &format!("{items}?workItemId={id}&workItemId={older_id}"),
            None,
        )
        .await?,
        StatusCode::OK,
    )
    .await?;
    let cards = filtered["workItems"].as_array().ok_or("missing cards")?;
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0]["id"], id);
    assert_eq!(cards[0]["workItem"]["title"], "Unstarted native card");
    assert!(cards[0]["version"].is_string());
    assert!(filtered.get("total").is_none());
    let full = response_json(
        request(&f.router, Method::GET, &items, None).await?,
        StatusCode::OK,
    )
    .await?;
    let full_cards = full["workItems"].as_array().ok_or("missing full cards")?;
    assert_eq!(full_cards.len(), 2);
    assert!(full_cards.iter().any(|card| card["id"] == f.card));
    assert!(full_cards.iter().any(|card| card["id"] == id));
    let activity = response_json(
        request(
            &f.router,
            Method::GET,
            &format!("{items}/activity?since=2020-01-01T00:00:00Z"),
            None,
        )
        .await?,
        StatusCode::OK,
    )
    .await?;
    let dates = activity["createdAt"]
        .as_array()
        .ok_or("missing creation activity")?;
    assert_eq!(activity["total"], 2);
    assert_eq!(dates.len(), 2);
    assert!(dates.contains(&cards[0]["createdAt"]));
    assert_eq!(activity["doneAt"], json!([]));
    let starters = response_json(
        request(&f.router, Method::GET, &format!("{items}/starters"), None).await?,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(starters["untriaged"], 1);
    assert_eq!(starters["undecided"], 0);
    guard.rollback().await?;
    Ok(())
}

#[tokio::test]
async fn mounted_transition_waits_for_owned_running_seat_and_only_one_move_wins()
-> Result<(), Box<dyn Error>> {
    busy_move(BusyMove::Race).await
}

#[tokio::test]
async fn mounted_transition_after_stop_timeout_explains_the_refusal_and_allows_retry()
-> Result<(), Box<dyn Error>> {
    busy_move(BusyMove::Timeout).await
}

#[tokio::test]
async fn mounted_transition_disconnect_keeps_the_move_alive_without_blocking_other_cards()
-> Result<(), Box<dyn Error>> {
    busy_move(BusyMove::Disconnect).await
}

#[tokio::test]
async fn mounted_transition_revoked_terminal_run_still_blocks_working_entry()
-> Result<(), Box<dyn Error>> {
    busy_move(BusyMove::Terminal).await
}

#[derive(Clone, Copy)]
enum BusyMove {
    Race,
    Timeout,
    Disconnect,
    Terminal,
}

async fn busy_move(case: BusyMove) -> Result<(), Box<dyn Error>> {
    use crate::units::factory_work_item_transition_store::{
        Allowance, ManualMove, Move, Outcome, interruptible_manual,
    };
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let f = TransitionFixture::start_with_phases(
        None,
        Some(json!([
            {"key":"draft","name":"Draft","kind":"resting","nextPhases":["working"]},
            {"key":"working","name":"Working","kind":"working","nextPhases":["handoff","done"],
             "exitTool":{"id":"submit_plan","autoApprove":false}},
            {"key":"handoff","name":"Handoff","kind":"working","nextPhases":["done"],
             "runner":{"skill":"factory-plan","context":"work"}},
            {"key":"done","name":"Done","kind":"terminal","nextPhases":["handoff"]}
        ])),
    )
    .await?;
    sqlx::query("UPDATE factory_projects SET default_model_id='fixture-model' WHERE id=$1::uuid")
        .bind(&f.project)
        .execute(&f.pool)
        .await?;
    let moved = f
        .move_to("working", 1, uuid::Uuid::new_v4(), StatusCode::OK)
        .await?;
    assert_eq!(moved["status"], "accepted");
    let (_, _, revision) = f.placement().await?;
    let binding = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "WITH b AS (
             INSERT INTO factory_run_bindings (id, org_id, factory_project_id, work_item_id,
                 role, session_id, thread_id, resource_id, branch, status, created_at)
             VALUES ($1::uuid,'local',$2,$3,'work','seat','seat',$2,'branch','active',now())
             RETURNING id
         ), queued AS (
             INSERT INTO factory_pending_starts (id, org_id, factory_project_id, binding_id,
                 kickoff_key, message, status, attempts, available_at, created_at, updated_at)
             SELECT gen_random_uuid(),'local',$2,id::text,'another-old-start','start','pending',0,now(),now(),now() FROM b
         ), open_run AS (
             INSERT INTO factory_open_runs (kickoff_id,binding_id,role,started_by,org_id,
                 factory_project_id,work_item_id,session_id,thread_id,branch,created_at)
             SELECT 'old-run',id::text,'work','local','local',$2,$3,'seat','seat','branch',now() FROM b
         )
         UPDATE factory_board_items SET sessions='{\"work\":{\"sessionId\":\"seat\"}}' WHERE id=$3::uuid",
    ).bind(&binding).bind(&f.project).bind(&f.card).execute(&f.pool).await?;
    let cancel = Arc::new(AtomicBool::new(false));
    let registration = f.turns.register_cancellation(
        "seat".to_owned(),
        cancel.clone(),
        Arc::default(),
        "seat".to_owned(),
        "old-run".to_owned(),
    );
    let refused = f
        .move_to(
            "draft",
            revision,
            uuid::Uuid::new_v4(),
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await?;
    assert_eq!(refused["code"], "invalid_transition");
    assert!(!cancel.load(Ordering::Relaxed));

    let wait_for_abort = async {
        timeout(Duration::from_secs(2), async {
            while !cancel.load(Ordering::Relaxed) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
    };
    let finish = async {
        wait_for_abort.await?;
        assert_eq!(f.placement().await?.0, json!(["working"]));
        let queued: String = sqlx::query_scalar(
            "SELECT status FROM factory_pending_starts WHERE kickoff_key='another-old-start'",
        )
        .fetch_one(&f.pool)
        .await?;
        assert_eq!(queued, "pending");
        sqlx::query("UPDATE factory_open_runs SET closed_at=1 WHERE kickoff_id='old-run'")
            .execute(&f.pool)
            .await?;
        drop(registration);
        Ok::<_, Box<dyn Error>>(())
    };
    let race = async {
        tokio::join!(
            f.post_move(&f.path, "handoff", revision, uuid::Uuid::new_v4()),
            f.post_move(&f.path, "handoff", revision, uuid::Uuid::new_v4()),
        )
    };
    let moving = if matches!(case, BusyMove::Timeout) {
        let (board, board_revision): (String, i32) = sqlx::query_as(
            "SELECT id::text, revision FROM factory_boards WHERE factory_project_id=$1 AND board_key='move-test'",
        ).bind(&f.project).fetch_one(&f.pool).await?;
        let runner = json!({"skill":"factory-plan","context":"work"});
        let request = Move {
            org: "local",
            project: &f.project,
            actor: "local",
            card: &f.card,
            board: "move-test",
            board_id: &board,
            board_revision,
            stage: "handoff",
            expected: i64::from(revision),
            ingress: "human:timeout",
            cause: "move",
            reenter: false,
            runner: Some(&runner),
            headers: None,
        };
        let result = interruptible_manual(
            &f.pool,
            &request,
            ManualMove::Working,
            &f.turns,
            Duration::ZERO,
            |_| Some(Allowance::Allowed),
        )
        .await?;
        let Outcome::Evaluated {
            result,
            changed: false,
            ..
        } = result
        else {
            return Err("running move should time out without moving".into());
        };
        assert_eq!(result["code"], "card_busy");
        assert_eq!(
            result["reason"],
            "The running work was asked to stop, but it did not end in time. The card did not move. Try again after the run ends."
        );
        finish.await?;
        race.await
    } else if matches!(case, BusyMove::Disconnect) {
        let router = f.router.clone();
        let path = f.path.clone();
        let id = uuid::Uuid::new_v4();
        sqlx::query("UPDATE factory_run_bindings SET stop_requested_at=now() WHERE id=$1::uuid")
            .bind(&binding)
            .execute(&f.pool)
            .await?;
        let client = tokio::spawn(async move {
            let _ = post_move(&router, &path, "handoff", revision, id, "run_start").await;
        });
        timeout(Duration::from_secs(2), async {
            while !cancel.load(Ordering::Relaxed) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        client.abort();
        assert!(client.await.unwrap_err().is_cancelled());

        let sibling = request(
            &f.router,
            Method::POST,
            &format!("/web/factory/projects/{}/work-items", f.project),
            Some(json!({"board":"move-test","title":"Unrelated card"})),
        )
        .await?;
        let sibling = response_json(sibling, StatusCode::OK).await?;
        let path = format!(
            "/web/factory/projects/{}/work-items/{}/transition",
            f.project,
            sibling["workItem"]["id"].as_str().ok_or("sibling ID")?
        );
        let cheap = timeout(
            Duration::from_secs(2),
            f.move_at(&path, "working", 1, uuid::Uuid::new_v4(), StatusCode::OK),
        )
        .await??;
        assert_eq!(cheap["status"], "accepted");
        let same_phase = timeout(
            Duration::from_secs(2),
            f.move_to("working", revision, uuid::Uuid::new_v4(), StatusCode::OK),
        )
        .await??;
        assert_eq!(same_phase["decisions"], json!([]));
        finish.await?;
        timeout(Duration::from_secs(2), async {
            loop {
                if f.placement().await?.0 == json!(["handoff"]) {
                    return Ok::<_, sqlx::Error>(());
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await??;
        let replay = post_move(&f.router, &f.path, "handoff", revision, id, "run_start").await;
        let stale = f
            .post_move(&f.path, "handoff", revision, uuid::Uuid::new_v4())
            .await;
        (replay, stale)
    } else if matches!(case, BusyMove::Terminal) {
        let terminal = f
            .move_to("done", revision, uuid::Uuid::new_v4(), StatusCode::OK)
            .await?;
        assert_eq!(terminal["status"], "accepted");
        assert!(cancel.load(Ordering::Relaxed));
        let blocked = post_move(
            &f.router,
            &f.path,
            "handoff",
            revision + 1,
            uuid::Uuid::new_v4(),
            "run_start",
        )
        .await?;
        assert_eq!(
            response_json(blocked, StatusCode::UNPROCESSABLE_ENTITY).await?["result"]["code"],
            "card_busy"
        );
        assert_eq!(f.placement().await?.0, json!(["done"]));
        sqlx::query("UPDATE factory_open_runs SET closed_at=1 WHERE kickoff_id='old-run'")
            .execute(&f.pool)
            .await?;
        drop(finish);
        let resumed = post_move(
            &f.router,
            &f.path,
            "handoff",
            revision + 1,
            uuid::Uuid::new_v4(),
            "run_start",
        )
        .await?;
        let resumed = response_json(resumed, StatusCode::OK).await?;
        assert_eq!(
            resumed["result"]["decisions"][0]["skillName"],
            "factory-plan"
        );
        assert_eq!(f.placement().await?.0, json!(["handoff"]));
        return Ok(());
    } else {
        let (moving, finished) = tokio::join!(race, finish);
        finished?;
        moving
    };
    let (first, second) = (moving.0?, moving.1?);
    let (accepted, stale) = if first.status() == StatusCode::OK {
        (first, second)
    } else {
        (second, first)
    };
    let accepted = response_json(accepted, StatusCode::OK).await?;
    assert_eq!(accepted["result"]["status"], "accepted");
    let audits: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_events WHERE factory_project_id=$1
           AND action='factory.work_item.stage_moved' AND metadata->>'transitionId'=$2",
    )
    .bind(&f.project)
    .bind(accepted["result"]["transitionId"].as_str())
    .fetch_one(&f.pool)
    .await?;
    assert_eq!(audits, 1);
    assert_eq!(
        response_json(stale, StatusCode::CONFLICT).await?["result"]["code"],
        "stale"
    );
    let (stage, history, final_revision) = f.placement().await?;
    assert_eq!((stage, final_revision), (json!(["handoff"]), revision + 1));
    assert_eq!(
        history
            .as_array()
            .and_then(|entries| entries.last())
            .and_then(|entry| entry["stage"].as_str()),
        Some("handoff")
    );
    let (binding_status, queued, new_starts): (String, String, i64) = sqlx::query_as(
        "SELECT b.status, p.status, (SELECT count(*) FROM factory_deferred_decisions
             WHERE org_id='local' AND factory_project_id=$2 AND work_item_id=$3 AND decision->>'skillName'='factory-plan')
         FROM factory_run_bindings b JOIN factory_pending_starts p ON p.binding_id=b.id::text
         WHERE b.id=$1::uuid AND p.kickoff_key='another-old-start'",
    ).bind(binding).bind(&f.project).bind(&f.card).fetch_one(&f.pool).await?;
    assert_eq!(
        (binding_status.as_str(), queued.as_str(), new_starts),
        ("revoked", "failed", 1)
    );
    let decision: String = sqlx::query_scalar(
        "UPDATE factory_deferred_decisions SET status='proposed'
         WHERE factory_project_id=$1 AND work_item_id=$2 AND decision->>'skillName'='factory-plan'
           AND status='pending' RETURNING id::text",
    )
    .bind(&f.project)
    .bind(&f.card)
    .fetch_one(&f.pool)
    .await?;
    let approval = request(
        &f.router,
        Method::POST,
        &format!(
            "/web/factory/projects/{}/decisions/{decision}/approve",
            f.project
        ),
        Some(json!({})),
    )
    .await?;
    let approved = response_json(approval, StatusCode::OK).await?;
    assert_eq!(approved["decision"]["status"], "pending");
    Ok(())
}

#[tokio::test]
async fn mounted_transition_missing_item_is_not_found_on_exact_replay() -> Result<(), Box<dyn Error>>
{
    let f = TransitionFixture::start(None).await?;
    let card = uuid::Uuid::new_v4();
    let path = format!(
        "/web/factory/projects/{}/work-items/{card}/transition",
        f.project
    );
    let id = uuid::Uuid::new_v4();
    let body = json!({
        "board":"move-test",
        "stage":"done",
        "expectedRevision":1,
        "requestId":id.to_string(),
        "cause":"Move from mounted fixture"
    });
    let before: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM factory_board_items WHERE org_id = 'local' AND factory_project_id = $1),
                (SELECT count(*) FROM factory_work_items WHERE org_id = 'local' AND factory_project_id = $1)",
    )
    .bind(&f.project)
    .fetch_one(&f.pool)
    .await?;
    for _ in 0..2 {
        let response = request(&f.router, Method::POST, &path, Some(body.clone())).await?;
        let payload = response_json(response, StatusCode::NOT_FOUND).await?;
        assert_eq!(payload["error"], "Work item not found");
    }
    let after: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM factory_board_items WHERE org_id = 'local' AND factory_project_id = $1),
                (SELECT count(*) FROM factory_work_items WHERE org_id = 'local' AND factory_project_id = $1)",
    )
    .bind(&f.project)
    .fetch_one(&f.pool)
    .await?;
    assert_eq!(after, before);
    Ok(())
}
#[tokio::test]
async fn mounted_transition_only_changes_cards_normalized_at_boot() -> Result<(), Box<dyn Error>> {
    let f = TransitionFixture::start(None).await?;
    let older_id = uuid::Uuid::new_v4();
    let id = uuid::Uuid::new_v4();
    sqlx::raw_sql(OLDER_WORK_ITEMS_DDL).execute(&f.pool).await?;
    sqlx::query(
        "INSERT INTO work_items (id, org_id, factory_project_id, board, title, stages,
             stage_history, sessions, revision, created_by, created_at, updated_by, updated_at)
         VALUES ($1::uuid, 'local', $2, 'move-test', 'Legacy card', '[\"queued\"]'::jsonb,
             '[]'::jsonb, '{}'::jsonb, 1, 'local', now(), 'local', now())",
    )
    .bind(older_id.to_string())
    .bind(&f.project)
    .execute(&f.pool)
    .await?;
    let path = format!(
        "/web/factory/projects/{}/work-items/{}/transition",
        f.project, older_id
    );
    let response = request(
        &f.router,
        Method::POST,
        &path,
        Some(json!({
            "board":"move-test",
            "stage":"held",
            "expectedRevision":1,
            "requestId":uuid::Uuid::new_v4().to_string(),
            "cause":"Move from mounted fixture"
        })),
    )
    .await?;
    let payload = response_json(response, StatusCode::NOT_FOUND).await?;
    assert_eq!(payload["error"], "Work item not found");
    assert_eq!(
        crate::units::complete_older_split(&f.pool, &crate::units::SplitWindow::default()).await?,
        1
    );
    let mut guard = f.pool.begin().await?;
    sqlx::query("LOCK TABLE work_items IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *guard)
        .await?;
    let moved = f.move_at(&path, "held", 1, id, StatusCode::OK).await?;
    assert_eq!(moved["status"], json!("accepted"));
    assert_eq!(moved["stage"], json!("held"));
    assert_eq!(moved["revision"], json!(2));
    assert_eq!(moved["itemId"], json!(older_id.to_string()));
    let card: (Value, i32) =
        sqlx::query_as("SELECT stages, revision FROM factory_board_items WHERE id = $1::uuid")
            .bind(older_id.to_string())
            .fetch_one(&f.pool)
            .await?;
    assert_eq!(card.0, json!(["held"]));
    assert_eq!(card.1, 2);
    guard.rollback().await?;
    let older_data: (Value, i32) =
        sqlx::query_as("SELECT stages, revision FROM work_items WHERE id = $1::uuid")
            .bind(older_id.to_string())
            .fetch_one(&f.pool)
            .await?;
    assert_eq!(older_data.0, json!(["queued"]));
    assert_eq!(older_data.1, 1);
    let mirrored: (String, i32) = sqlx::query_as(
        "SELECT w.id::text, w.revision FROM factory_work_items w
         JOIN factory_board_items b ON b.work_item_id = w.id::text
         WHERE b.id = $1::uuid",
    )
    .bind(older_id.to_string())
    .fetch_one(&f.pool)
    .await?;
    assert_eq!(mirrored.1, 1);
    let board_link: String = sqlx::query_scalar(
        "SELECT work_item_id::text FROM factory_board_items WHERE id = $1::uuid",
    )
    .bind(older_id.to_string())
    .fetch_one(&f.pool)
    .await?;
    assert_eq!(board_link, mirrored.0);
    assert_eq!(f.effects(id).await?, (1, 1, 1));
    Ok(())
}

#[tokio::test]
async fn mounted_transition_rejects_unknown_destination_and_replays_its_receipt()
-> Result<(), Box<dyn Error>> {
    let f = TransitionFixture::start(None).await?;
    let before = f.placement().await?;
    assert_eq!(before.0, json!(["queued"]));
    let id = uuid::Uuid::new_v4();
    let stale = f
        .move_to("not-a-phase", before.2 + 1, id, StatusCode::CONFLICT)
        .await?;
    assert_eq!(stale["code"], "stale");
    assert_eq!(
        stale["reason"],
        format!(
            "The card changed (now revision {}, in queued). Retry with expectedRevision {} if the move still applies.",
            before.2, before.2
        )
    );
    assert_eq!(f.effects(id).await?, (1, 0, 0));
    let stale_replay = f
        .move_to("not-a-phase", before.2 + 1, id, StatusCode::CONFLICT)
        .await?;
    assert_eq!(stale_replay, stale);
    assert_eq!(f.effects(id).await?, (1, 0, 0));
    let audits: Vec<(String, Value)> = sqlx::query_as(
        "SELECT actor_type, metadata FROM audit_events WHERE factory_project_id=$1
           AND action='factory.work_item.transition_rejected' AND metadata->>'transitionId'=$2",
    )
    .bind(&f.project)
    .bind(stale["transitionId"].as_str())
    .fetch_all(&f.pool)
    .await?;
    assert_eq!(audits.len(), 1);
    assert_eq!(audits[0].0, "human");
    assert_eq!(audits[0].1["code"], "stale");
    assert_eq!(audits[0].1["from"], "queued");
    assert_eq!(audits[0].1["to"], "not-a-phase");
    assert_eq!(audits[0].1["revision"], before.2);
    let changed_revision = request(
        &f.router,
        Method::POST,
        &f.path,
        Some(
            json!({"board":"move-test","stage":"not-a-phase","expectedRevision":before.2,
            "requestId":id.to_string(),"cause":"Move from mounted fixture"}),
        ),
    )
    .await?;
    let changed_revision_status = changed_revision.status();
    let changed_revision_body = timeout(
        REQUEST_LIMIT,
        to_bytes(changed_revision.into_body(), 64 * 1024),
    )
    .await??;
    assert_eq!(changed_revision_status, StatusCode::CONFLICT);
    assert_eq!(
        serde_json::from_slice::<Value>(&changed_revision_body)?["error"],
        "request_id_conflict"
    );
    let invalid_id = uuid::Uuid::new_v4();
    let invalid = f
        .move_to(
            "not-a-phase",
            before.2,
            invalid_id,
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await?;
    assert_eq!(invalid["code"], "invalid_transition");
    assert_eq!(invalid["itemId"], f.card);
    assert_eq!(
        invalid["reason"],
        "The Move Test board does not allow moving from queued to not-a-phase. Next stages declared from queued: held, busy, done."
    );
    let replay = f
        .move_to(
            "not-a-phase",
            before.2,
            invalid_id,
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await?;
    assert_eq!(replay, invalid);
    assert_eq!(f.placement().await?, before);
    assert_eq!(f.effects(invalid_id).await?, (1, 1, 0));
    let version = f.board_version().await?;
    let conflict = request(
        &f.router,
        Method::POST,
        &f.path,
        Some(
            json!({"board":"move-test","stage":"done","expectedRevision":before.2,
            "requestId":id.to_string(),"cause":"Move from mounted fixture"}),
        ),
    )
    .await?;
    let conflict_status = conflict.status();
    let conflict_body = timeout(REQUEST_LIMIT, to_bytes(conflict.into_body(), 64 * 1024)).await??;
    assert_eq!(conflict_status, StatusCode::CONFLICT);
    assert_eq!(
        serde_json::from_slice::<Value>(&conflict_body)?["error"],
        "request_id_conflict"
    );
    assert_eq!(f.placement().await?, before);
    assert_eq!(f.effects(id).await?, (1, 0, 0));
    assert_eq!(f.effects(invalid_id).await?, (1, 1, 0));
    let mut feed = subscribe(&f.router, &f.project).await?;
    let accepted = f
        .move_to("held", before.2, uuid::Uuid::new_v4(), StatusCode::OK)
        .await?;
    assert_eq!(accepted["stage"], "held");
    assert_eq!(accepted["revision"], before.2 + 1);
    let (stage, history, revision) = f.placement().await?;
    assert_eq!(stage, json!(["held"]));
    assert_eq!(
        history
            .as_array()
            .and_then(|entries| entries.last())
            .and_then(|entry| entry.get("stage")),
        Some(&json!("held"))
    );
    assert_eq!(revision, before.2 + 1);
    assert_ne!(f.board_version().await?, version);
    assert_eq!(
        timeout(DELIVERY_LIMIT, feed.next())
            .await?
            .ok_or("feed closed after move")??,
        Bytes::from_static(b"event: feed\ndata: {}\n\n")
    );
    Ok(())
}

#[tokio::test]
async fn mounted_transition_retries_same_request_id_after_board_version_failure()
-> Result<(), Box<dyn Error>> {
    let f = TransitionFixture::start(None).await?;
    let before = f.placement().await?;
    let initial_version = f.board_version().await?;
    let id = uuid::Uuid::new_v4();
    sqlx::raw_sql(
        "CREATE FUNCTION public.reject_mounted_transition_board_version() RETURNS trigger
         LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'reject transition board version'; END $$;
         CREATE TRIGGER reject_mounted_transition_board_version
         BEFORE INSERT OR UPDATE ON public.factory_board_versions
         FOR EACH ROW EXECUTE FUNCTION public.reject_mounted_transition_board_version();",
    )
    .execute(&f.pool)
    .await?;
    let failed = request(
        &f.router,
        Method::POST,
        &f.path,
        Some(
            json!({"board":"move-test","stage":"held","expectedRevision":before.2,
            "requestId":id.to_string(),"cause":"Move from mounted fixture"}),
        ),
    )
    .await?;
    assert_eq!(failed.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(f.placement().await?, before);
    assert_eq!(f.effects(id).await?, (0, 0, 0));
    assert_eq!(f.board_version().await?, initial_version);
    sqlx::raw_sql(
        "DROP TRIGGER reject_mounted_transition_board_version ON public.factory_board_versions;
         DROP FUNCTION public.reject_mounted_transition_board_version();",
    )
    .execute(&f.pool)
    .await?;
    let retry = f.move_to("held", before.2, id, StatusCode::OK).await?;
    assert_eq!(retry["status"], "accepted");
    assert_eq!(retry["revision"], before.2 + 1);
    assert_eq!(f.effects(id).await?, (1, 1, 1));
    let after = f.placement().await?;
    assert_eq!(after.0, json!(["held"]));
    assert_eq!(after.2, before.2 + 1);
    assert_ne!(f.board_version().await?, initial_version);
    Ok(())
}
#[tokio::test]
async fn concurrent_retries_share_a_receipt_and_other_stale_moves_report_the_terminal_stage()
-> Result<(), Box<dyn Error>> {
    let f = TransitionFixture::start(None).await?;
    let (_, _, revision) = f.placement().await?;
    let id = uuid::Uuid::new_v4();
    let mut gate = f.pool.begin().await?;
    sqlx::query("SELECT id FROM factory_board_items WHERE id = $1::uuid FOR UPDATE")
        .bind(&f.card)
        .fetch_one(&mut *gate)
        .await?;
    let release = async {
        timeout(DELIVERY_LIMIT, async {
            loop {
                let waiting: i64 = sqlx::query_scalar(
                    "SELECT count(*) FROM pg_stat_activity
                     WHERE datname = current_database() AND wait_event_type = 'Lock' AND state = 'active'",
                )
                .fetch_one(&f.pool)
                .await?;
                if waiting >= 2 {
                    return Ok::<_, sqlx::Error>(());
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await??;
        gate.rollback().await?;
        Ok::<_, Box<dyn Error>>(())
    };
    let (first, retry, ()) = tokio::try_join!(
        f.move_to("done", revision, id, StatusCode::OK),
        f.move_to("done", revision, id, StatusCode::OK),
        release,
    )?;
    assert_eq!(first["status"], "accepted");
    assert_eq!(first["revision"], revision + 1);
    assert_eq!(first, retry);
    assert_eq!(f.effects(id).await?, (1, 1, 1));
    let other = uuid::Uuid::new_v4();
    let stale = f
        .move_to("held", revision, other, StatusCode::CONFLICT)
        .await?;
    assert_eq!(stale["code"], "stale");
    assert!(
        stale["reason"]
            .as_str()
            .is_some_and(|text| text.contains("in done"))
    );
    assert_eq!(f.effects(other).await?, (1, 0, 0));
    let (stages, _, current) = f.placement().await?;
    assert_eq!(stages, json!(["done"]));
    assert_eq!(current, revision + 1);
    Ok(())
}

#[tokio::test]
async fn mounted_transition_preserves_explicit_empty_edges_and_same_phase_revision()
-> Result<(), Box<dyn Error>> {
    let f = TransitionFixture::start(Some(json!([]))).await?;
    let before = f.placement().await?;
    let invalid = f
        .move_to(
            "held",
            before.2,
            uuid::Uuid::new_v4(),
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await?;
    assert_eq!(invalid["code"], "invalid_transition");
    assert_eq!(
        invalid["reason"],
        "The Move Test board does not allow moving from queued to held. No next stage is declared from queued."
    );
    let same = f
        .move_to("queued", before.2, uuid::Uuid::new_v4(), StatusCode::OK)
        .await?;
    assert_eq!(same["stage"], "queued");
    assert_eq!(same["revision"], before.2);
    assert_eq!(f.placement().await?, before);
    Ok(())
}

#[tokio::test]
async fn mounted_transition_preserves_explicit_edges_and_enables_declared_terminal_reopens()
-> Result<(), Box<dyn Error>> {
    let f = TransitionFixture::start(Some(json!(["done"]))).await?;
    let before = f.placement().await?;
    let invalid = f
        .move_to(
            "held",
            before.2,
            uuid::Uuid::new_v4(),
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await?;
    assert_eq!(invalid["code"], "invalid_transition");
    let accepted = f
        .move_to("done", before.2, uuid::Uuid::new_v4(), StatusCode::OK)
        .await?;
    assert_eq!(accepted["stage"], "done");
    let after = f.placement().await?;
    assert_eq!(after.0, json!(["done"]));
    let undeclared = f
        .move_to(
            "held",
            after.2,
            uuid::Uuid::new_v4(),
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await?;
    assert_eq!(
        undeclared["reason"],
        "The Move Test board does not allow moving from done to held. Next stages declared from done: queued."
    );
    assert_eq!(f.placement().await?, after);
    let id = uuid::Uuid::new_v4();
    let reopened = f.move_to("queued", after.2, id, StatusCode::OK).await?;
    assert_eq!(reopened["stage"], "queued");
    let placement = f.placement().await?;
    assert_eq!(placement.0, json!(["queued"]));
    assert_eq!(placement.2, after.2 + 1);
    assert_eq!(f.effects(id).await?, (1, 1, 1));
    Ok(())
}

#[tokio::test]
async fn mounted_transition_allows_null_edges_and_declared_working_exits()
-> Result<(), Box<dyn Error>> {
    let f = TransitionFixture::start(Some(Value::Null)).await?;
    let (_, _, revision) = f.placement().await?;
    let moved = f
        .move_to("held", revision, uuid::Uuid::new_v4(), StatusCode::OK)
        .await?;
    assert_eq!(moved["stage"], "held");
    let current = f.placement().await?;
    let entered = f
        .move_to("busy", current.2, uuid::Uuid::new_v4(), StatusCode::OK)
        .await?;
    assert_eq!(entered["stage"], "busy");
    let before = f.placement().await?;
    assert_eq!(before.0, json!(["busy"]));
    let id = uuid::Uuid::new_v4();
    let undeclared = f
        .move_to(
            "done",
            before.2,
            uuid::Uuid::new_v4(),
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await?;
    assert_eq!(undeclared["code"], "invalid_transition");
    assert_eq!(f.placement().await?, before);
    let exited = f.move_to("held", before.2, id, StatusCode::OK).await?;
    assert_eq!(exited["stage"], "held");
    let after = f.placement().await?;
    assert_eq!(after.0, json!(["held"]));
    assert_eq!(after.2, before.2 + 1);
    assert_eq!(f.effects(id).await?, (1, 1, 1));
    Ok(())
}

struct WorkCard {
    f: TransitionFixture,
    id: String,
    path: String,
}

impl WorkCard {
    async fn planning() -> Result<Self, Box<dyn Error>> {
        let f = TransitionFixture::start(None).await?;
        let items = format!("/web/factory/projects/{}/work-items", f.project);
        let created = request(
            &f.router,
            Method::POST,
            &items,
            Some(json!({"board":"work","title":"Take over"})),
        )
        .await?;
        let id = response_json(created, StatusCode::OK).await?["workItem"]["id"]
            .as_str()
            .ok_or("work card ID missing")?
            .to_owned();
        let path = format!("{items}/{id}/transition");
        let card = Self { f, id, path };
        card.place("planning").await?;
        Ok(card)
    }

    async fn place(&self, stage: &str) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE factory_board_items SET stages = $2 WHERE id = $1::uuid")
            .bind(&self.id)
            .bind(json!([stage]))
            .execute(&self.f.pool)
            .await?;
        Ok(())
    }

    async fn row(&self) -> Result<Value, sqlx::Error> {
        sqlx::query_scalar("SELECT to_jsonb(b) FROM factory_board_items b WHERE id = $1::uuid")
            .bind(&self.id)
            .fetch_one(&self.f.pool)
            .await
    }

    async fn move_to(
        &self,
        stage: &str,
        id: uuid::Uuid,
        expected: StatusCode,
    ) -> Result<Value, Box<dyn Error>> {
        self.move_from(stage, 1, id, expected).await
    }

    async fn move_from(
        &self,
        stage: &str,
        revision: i32,
        id: uuid::Uuid,
        expected: StatusCode,
    ) -> Result<Value, Box<dyn Error>> {
        let response = request(
            &self.f.router,
            Method::POST,
            &self.path,
            Some(
                json!({"board":"work","stage":stage,"expectedRevision":revision,
                "requestId":id.to_string(),"cause":"Take over"}),
            ),
        )
        .await?;
        response_json(response, expected).await
    }

    async fn bind(&self) -> Result<String, sqlx::Error> {
        sqlx::query_scalar(
            "INSERT INTO factory_run_bindings (id, org_id, factory_project_id, work_item_id, role,
                 thread_id, resource_id, session_id, branch, status, created_at)
             VALUES (gen_random_uuid(), 'local', $1, $2, 'work', 'thread', $1, 'thread', 'branch',
                 'active', now()) RETURNING id::text",
        )
        .bind(&self.f.project)
        .bind(&self.id)
        .fetch_one(&self.f.pool)
        .await
    }

    async fn start(&self, binding: &str, kickoff: &str) -> Result<String, sqlx::Error> {
        sqlx::query_scalar(
            "INSERT INTO factory_pending_starts (id, org_id, factory_project_id, binding_id,
                 kickoff_key, message, status, attempts, available_at, created_at, updated_at)
             VALUES (gen_random_uuid(), 'local', $1, $2, $3, 'start', 'pending', 0, now(), now(), now())
             RETURNING id::text",
        )
        .bind(&self.f.project)
        .bind(binding)
        .bind(kickoff)
        .fetch_one(&self.f.pool)
        .await
    }

    async fn set_start(&self, id: &str, status: &str) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE factory_pending_starts SET status = $2, lease_owner = NULL, lease_expires_at = NULL
             WHERE id = $1::uuid",
        )
        .bind(id)
        .bind(status)
        .execute(&self.f.pool)
        .await?;
        Ok(())
    }

    async fn start_status(&self, id: &str) -> Result<String, sqlx::Error> {
        sqlx::query_scalar("SELECT status FROM factory_pending_starts WHERE id = $1::uuid")
            .bind(id)
            .fetch_one(&self.f.pool)
            .await
    }

    async fn decision(&self, status: &str) -> Result<String, sqlx::Error> {
        sqlx::query_scalar(
            "INSERT INTO factory_deferred_decisions (id, org_id, factory_project_id, evaluation_id,
                 work_item_id, idempotency_key, causal_chain, decision, status, attempts,
                 delivery_generation, failure_occurrence, available_at, created_at, updated_at)
             VALUES (gen_random_uuid(), 'local', $1, 'evaluation', $2, gen_random_uuid()::text,
                 '[]'::jsonb,
                 '{\"type\":\"invokeSkill\",\"role\":\"work\",\"skillName\":\"factory-plan\"}'::jsonb,
                 $3, 0, 0, 0, now(), now(), now()) RETURNING id::text",
        )
        .bind(&self.f.project)
        .bind(&self.id)
        .bind(status)
        .fetch_one(&self.f.pool)
        .await
    }

    async fn decision_status(&self, id: &str) -> Result<String, sqlx::Error> {
        sqlx::query_scalar("SELECT status FROM factory_deferred_decisions WHERE id = $1::uuid")
            .bind(id)
            .fetch_one(&self.f.pool)
            .await
    }

    async fn assert_blocked(&self, stage: &str, code: &str) -> Result<(), Box<dyn Error>> {
        let before = self.row().await?;
        let id = uuid::Uuid::new_v4();
        let body = self.move_to(stage, id, StatusCode::CONFLICT).await?;
        assert_eq!(body["error"], code);
        assert!(
            body["message"]
                .as_str()
                .is_some_and(|text| !text.is_empty())
        );
        assert_eq!(self.row().await?, before);
        assert_eq!(self.f.effects(id).await?, (0, 0, 0));
        Ok(())
    }
}

#[tokio::test]
async fn a_person_takes_an_idle_card_out_of_planning_and_the_receipt_replays()
-> Result<(), Box<dyn Error>> {
    let card = WorkCard::planning().await?;
    let mut revision = 1;
    for stage in ["intake", "canceled", "done"] {
        card.place("planning").await?;
        let id = uuid::Uuid::new_v4();
        let moved = card.move_from(stage, revision, id, StatusCode::OK).await?;
        assert_eq!(moved["result"]["status"], "accepted");
        assert_eq!(moved["result"]["stage"], stage);
        let row = card.row().await?;
        assert_eq!(row["stages"], json!([stage]));
        assert_eq!(row["revision"], revision + 1);
        let replay = card.move_from(stage, revision, id, StatusCode::OK).await?;
        assert_eq!(replay, moved);
        assert_eq!(card.row().await?, row);
        assert_eq!(card.f.effects(id).await?, (1, 1, 1));
        let audited: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM audit_events
             WHERE action = 'factory.work_item.stage_moved' AND metadata->>'transitionId' = $1
               AND metadata->>'from' = 'planning' AND metadata->>'to' = $2",
        )
        .bind(moved["result"]["transitionId"].as_str())
        .bind(stage)
        .fetch_one(&card.f.pool)
        .await?;
        assert_eq!(audited, 1);
        revision += 1;
    }
    card.place("planning").await?;
    let stale = card
        .move_from("intake", 1, uuid::Uuid::new_v4(), StatusCode::CONFLICT)
        .await?;
    assert_eq!(stale["result"]["code"], "stale");
    Ok(())
}

#[tokio::test]
async fn a_working_phase_without_usable_exits_still_lets_a_person_take_the_card()
-> Result<(), Box<dyn Error>> {
    let card = WorkCard::planning().await?;
    let mut revision = 1;
    for next in [json!([]), json!(["execute"])] {
        sqlx::query(
            "UPDATE factory_board_phases SET next_phases = $2, exit_tool = NULL, outcomes = NULL
             WHERE factory_project_id = $1 AND board_key = 'work' AND phase_key = 'planning'",
        )
        .bind(&card.f.project)
        .bind(next)
        .execute(&card.f.pool)
        .await?;
        for stage in ["intake", "canceled", "done"] {
            card.place("planning").await?;
            card.move_from(stage, revision, uuid::Uuid::new_v4(), StatusCode::OK)
                .await?;
            revision += 1;
        }
    }
    Ok(())
}

async fn wait_for_blocked(pool: &sqlx::PgPool) -> Result<(), Box<dyn Error>> {
    timeout(DELIVERY_LIMIT, async {
        loop {
            let waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE datname = current_database()
                     AND wait_event_type = 'Lock' AND state = 'active')",
            )
            .fetch_one(pool)
            .await?;
            if waiting {
                return Ok::<_, sqlx::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn an_open_run_or_a_claimed_start_answers_409_until_it_ends() -> Result<(), Box<dyn Error>> {
    let card = WorkCard::planning().await?;
    let binding = card.bind().await?;
    sqlx::query(
        "INSERT INTO factory_open_runs (kickoff_id, binding_id, role, started_by, org_id,
             factory_project_id, work_item_id, session_id, thread_id, branch, created_at)
         VALUES ('kickoff', $1, 'work', 'local', 'local', $2, $3, 'thread', 'thread', 'branch', now())",
    )
    .bind(&binding)
    .bind(&card.f.project)
    .bind(&card.id)
    .execute(&card.f.pool)
    .await?;
    let start = card.start(&binding, "kickoff").await?;
    for (status, stages) in [
        ("leased", &["intake", "canceled", "done"][..]),
        ("retry", &["intake"][..]),
    ] {
        card.set_start(&start, status).await?;
        for stage in stages {
            card.assert_blocked(stage, "work_item_run_active").await?;
            assert_eq!(card.start_status(&start).await?, status);
        }
    }
    sqlx::query("UPDATE factory_open_runs SET closed_at = 1")
        .execute(&card.f.pool)
        .await?;
    card.set_start(&start, "leased").await?;
    card.assert_blocked("canceled", "work_item_run_active")
        .await?;
    card.set_start(&start, "sent").await?;
    card.move_to("canceled", uuid::Uuid::new_v4(), StatusCode::OK)
        .await?;
    let queue = request(
        &card.f.router,
        Method::GET,
        &format!("/web/factory/projects/{}/run-queue", card.f.project),
        None,
    )
    .await?;
    let queue = response_json(queue, StatusCode::OK).await?;
    assert_eq!(queue["queuedCount"], 0, "{queue}");
    assert_eq!(queue["queued"], json!([]), "{queue}");
    Ok(())
}

#[tokio::test]
async fn moving_a_card_out_cancels_its_queued_start() -> Result<(), Box<dyn Error>> {
    let card = WorkCard::planning().await?;
    let binding = card.bind().await?;
    let mut revision = 1;
    for (stage, status) in [("canceled", "pending"), ("intake", "retry")] {
        card.place("planning").await?;
        let decision = card.decision(status).await?;
        let start = card
            .start(&binding, &format!("decision:{decision}:0"))
            .await?;
        card.set_start(&start, status).await?;
        let moved = card
            .move_from(stage, revision, uuid::Uuid::new_v4(), StatusCode::OK)
            .await?;
        revision += 1;
        assert_eq!(moved["result"]["stage"], stage);
        assert_eq!(card.start_status(&start).await?, "failed");
        assert_eq!(card.decision_status(&decision).await?, "superseded");
        let audited: (Value, Value) = sqlx::query_as(
            "SELECT metadata->'starts', metadata->'decisions' FROM audit_events
             WHERE action = 'factory.run.dismissed' AND metadata->>'transitionId' = $1",
        )
        .bind(moved["result"]["transitionId"].as_str())
        .fetch_one(&card.f.pool)
        .await?;
        assert_eq!(audited, (json!([start]), json!([decision])));
    }
    Ok(())
}

#[tokio::test]
async fn a_start_without_a_session_is_canceled_unless_a_worker_holds_it()
-> Result<(), Box<dyn Error>> {
    let card = WorkCard::planning().await?;
    let held = card.decision("leased").await?;
    card.assert_blocked("intake", "work_item_run_active")
        .await?;
    assert_eq!(card.decision_status(&held).await?, "leased");
    sqlx::query("UPDATE factory_deferred_decisions SET status = 'retry'")
        .execute(&card.f.pool)
        .await?;
    card.move_to("intake", uuid::Uuid::new_v4(), StatusCode::OK)
        .await?;
    assert_eq!(card.decision_status(&held).await?, "superseded");
    Ok(())
}

#[tokio::test]
async fn a_refused_move_leaves_the_queued_start_alone() -> Result<(), Box<dyn Error>> {
    let card = WorkCard::planning().await?;
    let decision = card.decision("pending").await?;
    card.move_from("canceled", 9, uuid::Uuid::new_v4(), StatusCode::CONFLICT)
        .await?;
    assert_eq!(card.decision_status(&decision).await?, "pending");
    Ok(())
}

#[tokio::test]
async fn a_claim_and_a_move_never_both_win() -> Result<(), Box<dyn Error>> {
    use scarlett_runtime::pg::factory_dispatch_leases::{LeaseClaim, claim_pending_starts_for_org};
    let claim = || {
        let now = chrono::Utc::now().timestamp_millis() + 1_000;
        LeaseClaim {
            owner_id: "factory:test",
            now_ms: now,
            lease_expires_at_ms: now + 60_000,
            limit: 1,
        }
    };
    let card = WorkCard::planning().await?;
    let binding = card.bind().await?;
    let start = card.start(&binding, "kickoff").await?;
    let before = card.row().await?;
    let mut worker = card.f.pool.begin().await?;
    let claimed = claim_pending_starts_for_org(&mut *worker, claim(), "local").await?;
    assert_eq!(claimed.len(), 1);
    let (body, committed) = tokio::join!(
        card.move_to("canceled", uuid::Uuid::new_v4(), StatusCode::CONFLICT),
        async {
            wait_for_blocked(&card.f.pool).await?;
            worker.commit().await?;
            Ok::<_, Box<dyn Error>>(())
        }
    );
    committed?;
    assert_eq!(body?["error"], "work_item_run_active");
    assert_eq!(card.row().await?, before);
    assert_eq!(card.start_status(&start).await?, "leased");

    card.set_start(&start, "pending").await?;
    card.move_to("canceled", uuid::Uuid::new_v4(), StatusCode::OK)
        .await?;
    let claimed = claim_pending_starts_for_org(&card.f.pool, claim(), "local").await?;
    assert!(claimed.is_empty());
    assert_eq!(card.start_status(&start).await?, "failed");
    Ok(())
}

#[tokio::test]
async fn an_approval_that_commits_while_the_move_waits_wins() -> Result<(), Box<dyn Error>> {
    let card = WorkCard::planning().await?;
    let decision = card.decision("proposed").await?;
    let before = card.row().await?;
    let mut approval = card.f.pool.begin().await?;
    sqlx::query("UPDATE factory_deferred_decisions SET status = 'pending', approved_at = now()")
        .execute(&mut *approval)
        .await?;
    sqlx::query("SELECT id FROM factory_board_items WHERE id = $1::uuid FOR UPDATE")
        .bind(&card.id)
        .fetch_one(&mut *approval)
        .await?;
    let id = uuid::Uuid::new_v4();
    let (body, committed) =
        tokio::join!(card.move_to("canceled", id, StatusCode::CONFLICT), async {
            wait_for_blocked(&card.f.pool).await?;
            approval.commit().await?;
            Ok::<_, Box<dyn Error>>(())
        });
    committed?;
    assert_eq!(body?["error"], "work_item_run_active");
    assert_eq!(card.row().await?, before);
    assert_eq!(card.f.effects(id).await?, (0, 0, 0));
    assert_eq!(card.decision_status(&decision).await?, "pending");
    Ok(())
}

#[tokio::test]
async fn a_card_from_an_outside_issue_can_be_taken_out_of_a_working_phase()
-> Result<(), Box<dyn Error>> {
    let card = WorkCard::planning().await?;
    sqlx::query(
        "INSERT INTO factory_work_item_sources (id, org_id, factory_project_id, work_item_id,
             provider, integration_id, source_type, external_id, key, labels, role, created_at, updated_at)
         SELECT gen_random_uuid(), 'local', factory_project_id, work_item_id, 'github', 'github',
             'issue', 'issue:41', '#41', '[]'::jsonb, 'origin', now(), now()
         FROM factory_board_items WHERE id = $1::uuid",
    )
    .bind(&card.id)
    .execute(&card.f.pool)
    .await?;
    card.move_to("intake", uuid::Uuid::new_v4(), StatusCode::OK)
        .await?;
    sqlx::query(
        "UPDATE factory_projects SET default_model_id = 'fixture/model' WHERE id = $1::uuid",
    )
    .bind(&card.f.project)
    .execute(&card.f.pool)
    .await?;
    let resting = card.row().await?;
    let refused = card
        .move_from("planning", 2, uuid::Uuid::new_v4(), StatusCode::CONFLICT)
        .await?;
    assert_eq!(refused["error"], "work_item_move_unavailable");
    assert_eq!(card.row().await?, resting);
    Ok(())
}

struct WorkMoveFixture {
    router: Router,
    project: String,
    pool: sqlx::PgPool,
    turns: std::sync::Arc<crate::units::factory_scarlett_api_agent_controller::TurnRuntime>,
}

impl WorkMoveFixture {
    async fn mount(pool: sqlx::PgPool) -> Result<Self, Box<dyn Error>> {
        use sqlx::ConnectOptions as _;
        let mut storage =
            crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(
                pool.connect_options().to_url_lossy().as_str(),
            );
        storage.pool = pool.clone();
        storage.native_features = true;
        let runtime =
            crate::units::DispatchRuntime::new(pool.clone(), tokio::sync::watch::channel(false).1);
        let turns = runtime.turns.clone();
        let router = crate::units::router(
            storage,
            Default::default(),
            Default::default(),
            crate::units::Original::Disabled,
            runtime,
        );
        let project = project(&router, "Work stage moves").await?;
        sqlx::query(
            "UPDATE factory_projects SET default_model_id = 'openai/test' WHERE id = $1::uuid",
        )
        .bind(&project)
        .execute(&pool)
        .await?;
        Ok(Self {
            router,
            project,
            pool,
            turns,
        })
    }

    async fn card(&self, stage: &str) -> Result<String, Box<dyn Error>> {
        let created = response_json(
            request(
                &self.router,
                Method::POST,
                &format!("/web/factory/projects/{}/work-items", self.project),
                Some(json!({"board":"work","title":format!("Card in {stage}")})),
            )
            .await?,
            StatusCode::OK,
        )
        .await?;
        let card = created["workItem"]["id"]
            .as_str()
            .ok_or("missing card ID")?
            .to_owned();
        sqlx::query("UPDATE factory_board_items SET stages = $2 WHERE id = $1::uuid")
            .bind(&card)
            .bind(json!([stage]))
            .execute(&self.pool)
            .await?;
        Ok(card)
    }

    async fn move_card(
        &self,
        card: &str,
        stage: &str,
        revision: i32,
        status: StatusCode,
    ) -> Result<Value, Box<dyn Error>> {
        let response = request(
            &self.router,
            Method::POST,
            &format!(
                "/web/factory/projects/{}/work-items/{card}/transition",
                self.project
            ),
            Some(
                json!({"board":"work","stage":stage,"expectedRevision":revision,
                "requestId":uuid::Uuid::new_v4().to_string(),"cause":"board_drag"}),
            ),
        )
        .await?;
        Ok(response_json(response, status).await?["result"].clone())
    }

    async fn assert_card(
        &self,
        card: &str,
        stage: &str,
        revision: i32,
    ) -> Result<(), Box<dyn Error>> {
        let payload = response_json(
            request(
                &self.router,
                Method::GET,
                &format!(
                    "/web/factory/projects/{}/work-items?workItemId={card}",
                    self.project
                ),
                None,
            )
            .await?,
            StatusCode::OK,
        )
        .await?;
        let cards = payload["workItems"].as_array().ok_or("missing card list")?;
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0]["id"], card);
        assert_eq!(cards[0]["stages"], json!([stage]), "card: {}", cards[0]);
        assert_eq!(cards[0]["revision"], revision, "card: {}", cards[0]);
        Ok(())
    }

    async fn bind_open_run(&self, card: &str) -> Result<String, sqlx::Error> {
        let binding: String = sqlx::query_scalar(
            "INSERT INTO factory_run_bindings (id, org_id, factory_project_id, work_item_id, role,
                 thread_id, resource_id, session_id, branch, status, created_at)
             VALUES (gen_random_uuid(), 'local', $1, $2, 'work', $2, $1, $2, 'branch', 'active', now())
             RETURNING id::text",
        ).bind(&self.project).bind(card).fetch_one(&self.pool).await?;
        sqlx::query(
            "INSERT INTO factory_open_runs (kickoff_id, binding_id, role, started_by, org_id,
                 factory_project_id, work_item_id, session_id, thread_id, branch, created_at)
             VALUES ($1, $2, 'work', 'local', 'local', $3, $1, $1, $1, 'branch', now())",
        )
        .bind(card)
        .bind(&binding)
        .bind(&self.project)
        .execute(&self.pool)
        .await?;
        Ok(binding)
    }

    async fn assert_binding(&self, card: &str, expected: &str) -> Result<(), sqlx::Error> {
        let state: (String, bool, bool) = sqlx::query_as(
            "SELECT b.status, b.revoked_at IS NOT NULL, r.closed_at IS NULL
             FROM factory_run_bindings b JOIN factory_open_runs r ON r.binding_id = b.id::text
             WHERE b.work_item_id = $1",
        )
        .bind(card)
        .fetch_one(&self.pool)
        .await?;
        assert_eq!(state, (expected.to_owned(), expected == "revoked", true));
        Ok(())
    }
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database"]
async fn mounted_work_stage_manual_moves() -> Result<(), Box<dyn Error>> {
    use scarlett_runtime::turn::approval_park::ApprovalHub;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    let lab = crate::fresh_schema::tests::Lab::open("mounted_work_stage_moves")
        .await?
        .ok_or("requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes")?;
    let f = WorkMoveFixture::mount(lab.pool.clone()).await?;
    for (from, to) in [
        ("planning", "execute"),
        ("execute", "planning"),
        ("pr-review", "intake"),
    ] {
        let card = f.card(from).await?;
        let moved = f.move_card(&card, to, 1, StatusCode::OK).await?;
        assert_eq!(moved["stage"], to);
        f.assert_card(&card, to, 2).await?;
    }
    for (from, to, expected_binding, abort) in [
        ("planning", "intake", "active", false),
        ("execute", "done", "revoked", true),
        ("pr-review", "canceled", "revoked", true),
    ] {
        let card = f.card(from).await?;
        f.bind_open_run(&card).await?;
        let canceled = Arc::new(AtomicBool::new(false));
        let _register = f.turns.register_cancellation(
            card.clone(),
            canceled.clone(),
            Arc::new(ApprovalHub::default()),
            card.clone(),
            card.clone(),
        );
        let stale = f.move_card(&card, to, 2, StatusCode::CONFLICT).await?;
        assert_eq!(stale["code"], "stale");
        f.assert_binding(&card, "active").await?;
        assert!(!canceled.load(Ordering::Acquire));
        let invalid = f
            .move_card(&card, "missing", 1, StatusCode::UNPROCESSABLE_ENTITY)
            .await?;
        assert_eq!(invalid["code"], "invalid_transition");
        assert!(invalid["reason"].as_str().ok_or("missing reason")?
            .starts_with(&format!("The Work board does not allow moving from {from} to missing. Next stages declared from {from}: ")));
        f.assert_card(&card, from, 1).await?;
        f.assert_binding(&card, "active").await?;
        assert!(!canceled.load(Ordering::Acquire));
        let moved = f.move_card(&card, to, 1, StatusCode::OK).await?;
        assert_eq!(moved["stage"], to);
        f.assert_card(&card, to, 2).await?;
        f.assert_binding(&card, expected_binding).await?;
        assert_eq!(canceled.load(Ordering::Acquire), abort);
    }
    let card = f.card("execute").await?;
    let binding = f.bind_open_run(&card).await?;
    let moved = f.move_card(&card, "done", 1, StatusCode::OK).await?;
    assert_eq!(moved["stage"], "done");
    f.assert_card(&card, "done", 2).await?;
    f.assert_binding(&card, "revoked").await?;
    use crate::units::factory_work_item_transition_store::{
        Allowance, Move, Outcome, commit_with_binding,
    };
    let (board_id, board_revision): (String, i32) = sqlx::query_as(
        "SELECT id::text, revision FROM factory_boards WHERE factory_project_id = $1 AND board_key = 'work'",
    ).bind(&f.project).fetch_one(&f.pool).await?;
    let leftover = Move {
        org: "local",
        project: &f.project,
        actor: "local",
        card: &card,
        board: "work",
        board_id: &board_id,
        board_revision,
        stage: "planning",
        expected: 2,
        ingress: "leftover-run",
        cause: "phase_outcome",
        reenter: false,
        runner: None,
        headers: None,
    };
    assert!(matches!(
        commit_with_binding(&f.pool, &leftover, Some(&binding), |_| Some(
            Allowance::Allowed
        ))
        .await?,
        Outcome::OutsideContract
    ));
    f.assert_card(&card, "done", 2).await?;
    drop(f);
    lab.finish().await
}

#[tokio::test]
async fn mounted_feed_delivers_to_uppercase_subscription_without_notifying_other_project()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage =
        crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(&db.url());
    let pool = storage.pool.clone();
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    let router = crate::units::test_app(storage);
    let a = project(&router, "Feed A").await?;
    let b = project(&router, "Feed B").await?;
    let uppercase_a = a.to_ascii_uppercase();
    assert_ne!(a, uppercase_a, "fixture must exercise mixed spelling");
    assert_ne!(a, b);
    let (mut stream_a, mut stream_b) =
        tokio::try_join!(subscribe(&router, &uppercase_a), subscribe(&router, &b))?;

    let path = format!("/web/factory/projects/{a}/work-items");
    let response = request(
        &router,
        Method::POST,
        &path,
        Some(json!({"title":"Feed isolation card","board":"work"})),
    )
    .await?;
    let payload = response_json(response, StatusCode::OK).await?;
    assert_eq!(payload["workItem"]["factoryProjectId"], a);
    assert_eq!(payload["workItem"]["title"], "Feed isolation card");
    assert_eq!(payload["workItem"]["stages"], json!(["intake"]));

    let (received, unrelated) = tokio::join!(
        timeout(DELIVERY_LIMIT, stream_a.next()),
        timeout(ISOLATION_WINDOW, stream_b.next())
    );
    assert_eq!(
        received?.ok_or("project A feed closed")??,
        Bytes::from_static(b"event: feed\ndata: {}\n\n")
    );
    assert!(
        unrelated.is_err(),
        "project B unexpectedly received {unrelated:?}"
    );
    Ok(())
}

/// Every from/to pair, for every list of declared exits a phase can have, moved
/// through the mounted route. The server must accept exactly the moves the board
/// page offers (`move_targets` in scarlett-web/src/board.rs).
#[tokio::test]
async fn mounted_card_moves_match_the_offered_moves_for_every_exit_list()
-> Result<(), Box<dyn Error>> {
    const PHASES: [(&str, &str); 5] = [
        ("intake", "resting"),
        ("queued", "resting"),
        ("busy", "working"),
        ("check", "working"),
        ("done", "terminal"),
    ];
    let f = TransitionFixture::start(None).await?;
    let root = format!("/web/factory/projects/{}", f.project);
    let mut failures = Vec::new();
    // Bit i of `shape` declares an exit to the i-th other phase; 16 leaves it undeclared.
    for shape in 0_u8..=16 {
        let declared = |from: &str| -> Option<Vec<&str>> {
            (shape < 16).then(|| {
                PHASES
                    .iter()
                    .map(|(key, _)| *key)
                    .filter(|key| *key != from)
                    .enumerate()
                    .filter(|(bit, _)| shape & (1 << bit) != 0)
                    .map(|(_, key)| key)
                    .collect()
            })
        };
        let phases: Vec<Value> = PHASES
            .iter()
            .map(|(key, kind)| {
                let mut phase = json!({"key":key,"name":key,"kind":kind});
                if let Some(next) = declared(key) {
                    phase["nextPhases"] = json!(next);
                }
                phase
            })
            .collect();
        let board = format!("matrix-{shape}");
        let created = request(
            &f.router,
            Method::POST,
            &format!("{root}/boards"),
            Some(json!({"key":board,"name":board,"phases":phases})),
        )
        .await?;
        response_json(created, StatusCode::CREATED).await?;
        let created = request(
            &f.router,
            Method::POST,
            &format!("{root}/work-items"),
            Some(json!({"board":board,"title":"Matrix card"})),
        )
        .await?;
        let card = response_json(created, StatusCode::OK).await?["workItem"]["id"]
            .as_str()
            .ok_or("work item ID missing")?
            .to_owned();
        let path = format!("{root}/work-items/{card}/transition");
        for (from, from_kind) in PHASES {
            let exits = declared(from).unwrap_or_else(|| {
                PHASES
                    .iter()
                    .map(|(key, _)| *key)
                    .filter(|key| *key != from && from_kind != "terminal")
                    .collect()
            });
            let parks = |key: &str| {
                PHASES
                    .iter()
                    .any(|(k, kind)| *k == key && *kind != "working")
            };
            let opens_parking = from_kind == "working" && !exits.iter().any(|exit| parks(exit));
            for (to, _) in PHASES {
                let revision: i32 = sqlx::query_scalar(
                    "UPDATE factory_board_items SET stages = jsonb_build_array($2::text) \
                     WHERE id = $1::uuid RETURNING revision",
                )
                .bind(&card)
                .bind(from)
                .fetch_one(&f.pool)
                .await?;
                let response = request(
                    &f.router,
                    Method::POST,
                    &path,
                    Some(json!({
                        "board":board,"stage":to,"expectedRevision":revision,
                        "requestId":uuid::Uuid::new_v4().to_string(),"cause":"Matrix move"
                    })),
                )
                .await?;
                let status = response.status();
                let stages: Value = sqlx::query_scalar(
                    "SELECT stages FROM factory_board_items WHERE id = $1::uuid",
                )
                .bind(&card)
                .fetch_one(&f.pool)
                .await?;
                let allowed = from == to || exits.contains(&to) || (opens_parking && parks(to));
                let expected = if allowed {
                    (StatusCode::OK, to)
                } else {
                    (StatusCode::UNPROCESSABLE_ENTITY, from)
                };
                if (status, &stages) != (expected.0, &json!([expected.1])) {
                    failures.push(format!(
                        "shape {shape}: {from} -> {to}: got {status} {stages}, expected {expected:?}"
                    ));
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} failures\n{}",
        failures.len(),
        failures[..failures.len().min(30)].join("\n")
    );
    Ok(())
}
