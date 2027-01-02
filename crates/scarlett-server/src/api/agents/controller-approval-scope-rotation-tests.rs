use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::{Json, Router, routing::post};
use scarlett_runtime::{
    sandbox::AllowedRoots,
    turn::approval_park::{ApprovalHub, ParkWait, Response},
};
use serde_json::{Value, json};

use super::super::super::lifecycle::{Registry, TurnIdentity};
use super::super::TurnDisposition;
use super::{Session, ensure_thread, fixture_runtime, storage_at};

const PROJECT: &str = "c9100000-0000-4000-8000-000000000001";
const LINK: &str = "c9100000-0000-4000-8000-000000000003";
const SESSION: &str = "approval-rotation-session";
const RUN: &str = "approval-rotation-run";
const CALL: &str = "rotation-write";

struct LoopbackServer(tokio::task::JoinHandle<std::io::Result<()>>);

impl Drop for LoopbackServer {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScopeChange {
    Live,
    Restart,
    Unchanged,
    Plan,
}

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

#[tokio::test]
async fn rotated_tool_credential_after_approval_never_reuses_old_client_or_cache() -> TestResult {
    approved_write(ScopeChange::Live).await
}

#[tokio::test]
async fn unchanged_tool_credential_allows_approved_write() -> TestResult {
    approved_write(ScopeChange::Unchanged).await
}

#[tokio::test]
async fn rotated_tool_credential_during_restart_refuses_recovered_approval() -> TestResult {
    approved_write(ScopeChange::Restart).await
}

#[tokio::test]
async fn rotated_submit_plan_scope_never_saves_phase_exit() -> TestResult {
    approved_write(ScopeChange::Plan).await
}

async fn approved_write(change: ScopeChange) -> TestResult {
    let requests = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&requests);
    let router = Router::new().route("/v1/chat/completions", post(move |headers: axum::http::HeaderMap, Json(body): Json<Value>| {
        let seen = Arc::clone(&seen);
        async move {
            assert_eq!(headers["authorization"], "Bearer approval-fixture-old");
            let round = seen.fetch_add(1, Ordering::SeqCst);
            assert!(body["tools"].as_array().expect("tool list").iter().any(|entry| entry["function"]["name"] == "factory_write_plan"));
            let chunk = if round == 0 { json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":CALL,"type":"function","function":{"name":"factory_write_plan","arguments":json!({"name":"rotation","content":"# Unauthorized plan"}).to_string()}}]},"finish_reason":"tool_calls"}]}) } else {
                json!({"choices":[{"delta":{"content":"Wrote the approved plan."},"finish_reason":"stop"}]})
            };
            ([("content-type", "text/event-stream")], format!("data: {chunk}\n\ndata: [DONE]\n\n"))
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/v1", listener.local_addr()?);
    let _server = LoopbackServer(tokio::spawn(
        async move { axum::serve(listener, router).await },
    ));
    let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let mut storage = storage_at(&db.url());
    storage.integrations = &["github"];
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    crate::fresh_schema::reconcile_scarlett_tables(&storage.pool).await?;
    crate::units::custom_provider_readiness::ensure_schema(&storage.pool).await?;
    sqlx::raw_sql(&format!(r#"
        INSERT INTO projects (id,org_id,created_by,name,model_scope,default_model_id,created_at,updated_at)
        VALUES ('{PROJECT}','local','local','rotation','user','rotation-fixture/alpha',now(),now());
        INSERT INTO factory_project_source_control_connections (id,factory_project_id,integration_id,installation_id,created_by_user_id,created_at)
        VALUES ('c9100000-0000-4000-8000-000000000002','{PROJECT}','github','fixture','local',now());
        INSERT INTO factory_project_repositories (id,connection_id,repository_id,created_at,updated_at)
        VALUES ('{LINK}','c9100000-0000-4000-8000-000000000002','repo-fixture',now(),now());
        INSERT INTO source_control_sessions (id,session_id,project_repository_id,factory_project_id,org_id,user_id,branch,base_branch,visibility,sandbox_workdir,materialized_at,created_at,updated_at)
        VALUES ('c9100000-0000-4000-8000-000000000004','{SESSION}','{LINK}','{PROJECT}','local','rotation-user','work','main','shared','/unused',now(),now(),now());
        INSERT INTO user_default_models (id,org_id,user_id,model_id,thinking_level,model_packs,default_model_pack_id,updated_at)
        VALUES ('c9100000-0000-4000-8000-000000000007','local','rotation-user','rotation-fixture/alpha','medium',
            '[{{"id":"rotation-pack","name":"Rotation","models":[{{"modelId":"rotation-fixture/alpha","thinkingLevel":"medium"}}]}}]'::jsonb,'rotation-pack',now());
    "#)).execute(&storage.pool).await?;
    ensure_thread(&storage.pool, SESSION, PROJECT, LINK).await?;
    sqlx::query("UPDATE scarlett_threads SET metadata=metadata || $2::jsonb WHERE id=$1")
        .bind(SESSION).bind(json!({"factorySessionId":SESSION,"currentModelId":"rotation-fixture/alpha","factoryModelSelection":{"kind":"pack","packId":"rotation-pack"},"permissionRules":{"tools":{"factory_write_plan":"ask"}}}))
        .execute(&storage.pool).await?;
    sqlx::query("INSERT INTO user_custom_providers (id,org_id,user_id,created_by,provider_id,name,url,api_key,auth_scheme,models,created_at,updated_at) VALUES ('c9100000-0000-4000-8000-000000000005','local','rotation-user','rotation-user','rotation-fixture','Rotation fixture',$1,$2,'bearer','[\"alpha\"]',now(),now())")
        .bind(url).bind(storage.sandbox_env_key.encrypt(&"approval-fixture-old")?)
        .execute(&storage.pool).await?;
    let workspace = tempfile::tempdir()?;
    let scratch = tempfile::tempdir()?;
    let mut runtime = fixture_runtime(&storage, false);
    runtime.sandbox = Some(AllowedRoots {
        worktree: workspace.path().to_owned(),
        temp: scratch.path().to_owned(),
    });
    if change == ScopeChange::Plan {
        return refused_plan_exit(storage, runtime).await;
    }
    let (_shutdown, rx) = tokio::sync::watch::channel(false);
    let registry = Registry::new(rx);
    let hub = Arc::new(ApprovalHub::default());
    registry.shard(SESSION).lock().await.insert(
        SESSION.to_owned(),
        Session {
            resource: PROJECT.to_owned(),
            thread: SESSION.to_owned(),
            tags: Default::default(),
            stream: None,
            hub: Arc::clone(&hub),
        },
    );
    let turn = runtime
        .start(
            &registry,
            &storage,
            SESSION,
            Some(SESSION),
            None,
            RUN,
            "Write a plan",
        )
        .await?;
    let waiter = Arc::clone(&hub);
    let parked = tokio::task::spawn_blocking(move || {
        waiter.wait_for_parked_within(1, Duration::from_secs(30))
    });
    let mut turn = Box::pin(turn);
    tokio::select! {
        result = &mut turn => panic!("turn finished before approval: {result:?}"),
        wait = parked => assert!(matches!(wait??, ParkWait::Parked)),
    }
    let gates = hub.with_state(|state| state.parked())?;
    assert_eq!(gates.len(), 1);
    assert_eq!(gates[0].0, CALL);
    assert_eq!(gates[0].1, "factory_write_plan");
    assert_eq!(requests.load(Ordering::SeqCst), 1);
    if change == ScopeChange::Restart {
        assert!(
            super::super::super::pending::Wait::load(&storage.pool, PROJECT, SESSION)
                .await?
                .is_some()
        );
        drop(turn);
        drop(runtime);
        drop(registry);
        assert_eq!(sqlx::query("UPDATE projects SET model_scope='factory', updated_at=now() WHERE id=$1::uuid AND org_id='local'")
            .bind(PROJECT).execute(&storage.pool).await?.rows_affected(), 1);
        let (_shutdown, rx) = tokio::sync::watch::channel(false);
        let registry = Registry::new(rx);
        let mut runtime = fixture_runtime(&storage, false);
        runtime.sandbox = Some(AllowedRoots {
            worktree: workspace.path().to_owned(),
            temp: scratch.path().to_owned(),
        });
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(
            axum::http::header::CONTENT_TYPE,
            "application/json".parse()?,
        );
        let answer = serde_json::to_vec(&json!({"toolCallId":CALL,"runId":RUN,"approved":true}))?;
        let response = super::super::super::approval::handle(
            Some(&runtime),
            &registry,
            &storage,
            "code",
            SESSION,
            "tool-approval",
            Some(&answer),
            &headers,
            None,
            None,
        )
        .await;
        assert_eq!(response.status(), axum::http::StatusCode::CONFLICT);
        let body: Value =
            serde_json::from_slice(&axum::body::to_bytes(response.into_body(), 4096).await?)?;
        assert_eq!(body["reason"], "resume_unavailable");
        assert_eq!(requests.load(Ordering::SeqCst), 1);
        assert!(
            !workspace
                .path()
                .join(".artifacts/plans/rotation.md")
                .try_exists()?
        );
        return Ok(());
    }
    if change == ScopeChange::Live {
        assert_eq!(sqlx::query("UPDATE projects SET model_scope='factory', updated_at=now() WHERE id=$1::uuid AND org_id='local'")
            .bind(PROJECT).execute(&storage.pool).await?.rows_affected(), 1);
    }
    assert_eq!(
        hub.respond_to_approval(Response {
            decision: Some("approve"),
            call: Some(CALL),
            thread: Some(SESSION),
            run: Some(RUN),
            decline_reason: None,
        })?["accepted"],
        true
    );
    let result = tokio::time::timeout(Duration::from_secs(30), &mut turn).await?;
    if change == ScopeChange::Unchanged {
        assert_eq!(requests.load(Ordering::SeqCst), 2);
        assert!(
            matches!(result, TurnDisposition::Complete),
            "unexpected result: {result:?}"
        );
        assert_eq!(
            std::fs::read_to_string(workspace.path().join(".artifacts/plans/rotation.md"))?,
            "# Unauthorized plan"
        );
        return Ok(());
    }
    assert_eq!(
        requests.load(Ordering::SeqCst),
        1,
        "old provider client was called after revocation"
    );
    assert!(
        matches!(&result, TurnDisposition::Unknown(error) | TurnDisposition::Failed(error)
        if error.contains("session model authorization unavailable")),
        "unexpected result: {result:?}"
    );
    assert!(
        !workspace
            .path()
            .join(".artifacts/plans/rotation.md")
            .try_exists()?,
        "approved tool executed under revoked scope before the next inference was refused"
    );
    Ok(())
}

async fn refused_plan_exit(
    storage: super::ProjectReads,
    runtime: super::TurnRuntime,
) -> TestResult {
    use super::super::{
        Address, AuthorizedTools, ReauthorizingProvider, ReportOutcome, TurnTools, interactive,
        tool_permissions,
    };
    use crate::units::{
        Feed,
        run_outcome::{self, Finished, OutcomeClaim},
    };
    use scarlett_runtime::{
        run_start::{pending_start::PendingStart, session::RunBinding},
        turn::controller_turn::{AsyncToolRunner, InteractiveTool},
    };

    const WORK: &str = "c9100000-0000-4000-8000-000000000010";
    const CARD: &str = "c9100000-0000-4000-8000-000000000011";
    const BINDING: &str = "c9100000-0000-4000-8000-000000000012";
    const PENDING: &str = "c9100000-0000-4000-8000-000000000013";
    const OWNER: &str = "rotation:1:1:550e8400-e29b-41d4-a716-446655440000";
    let pool = &storage.pool;
    crate::units::intake_registry::seed_new_project(pool, "local", PROJECT).await?;
    sqlx::raw_sql(&format!(r#"
        INSERT INTO factory_work_items (id,org_id,factory_project_id,title,created_at,updated_at)
        VALUES ('{WORK}','local','{PROJECT}','Plan scope test',now(),now());
        INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,metadata,revision,created_by,created_at,updated_at,changed_at)
        VALUES ('{CARD}','local','{PROJECT}','{WORK}','work','["planning"]',
            '[{{"stage":"planning","enteredAt":"2000-01-01T00:00:00.000Z","by":"local"}}]','{{}}','{{}}',1,'local',now(),now(),now());
        INSERT INTO factory_run_bindings (id,org_id,factory_project_id,work_item_id,role,thread_id,resource_id,session_id,branch,status,created_at)
        VALUES ('{BINDING}','local','{PROJECT}','{CARD}','work','{SESSION}','{PROJECT}','{SESSION}','main','active',now());
        INSERT INTO factory_pending_starts (id,org_id,factory_project_id,binding_id,kickoff_key,message,status,attempts,claim_generation,available_at,lease_owner,lease_expires_at,created_at,updated_at)
        VALUES ('{PENDING}','local','{PROJECT}','{BINDING}','rotation','Plan scope test','leased',1,1,now(),'{OWNER}',now()+interval '2 minutes',now(),now());
    "#)).execute(pool).await?;
    let pending = PendingStart {
        id: PENDING.into(),
        org_id: "local".into(),
        factory_project_id: PROJECT.into(),
        binding_id: BINDING.into(),
        message: Some("Plan scope test".into()),
        kickoff_key: "rotation".into(),
        attempts: 1,
    };
    let claim = OutcomeClaim::new(&pending, OWNER);
    let binding = RunBinding {
        id: BINDING.into(),
        session_id: SESSION.into(),
        thread_id: SESSION.into(),
        resource_id: PROJECT.into(),
    };
    let run_id = claim.run_id();
    let tool = run_outcome::prepare(&storage, &binding, &run_id)
        .await?
        .ok_or("missing planning outcome")?;
    assert!(tool.plan_exit());
    let address = || Address {
        resource: PROJECT,
        thread: SESSION,
        session: SESSION,
    };
    let expected = runtime.turn_model(&storage, address(), None, None, true).await?.5;
    let resolver_storage = storage.clone();
    let runtime = Arc::new(runtime);
    let guarded = ReauthorizingProvider::new(
        expected,
        Box::new(move |expected| {
            let storage = resolver_storage.clone();
            let runtime = Arc::clone(&runtime);
            Box::pin(async move {
                runtime
                    .reauthorize_route(
                        &storage,
                        Address {
                            resource: PROJECT,
                            thread: SESSION,
                            session: SESSION,
                        },
                        expected,
                        None,
                        None,
                        true,
                        TurnIdentity::local(),
                    )
                    .await
            })
        }),
        None,
        pool.clone(),
    );
    let feed = Arc::new(Feed::default());
    let workspace = tempfile::tempdir()?;
    std::fs::create_dir_all(workspace.path().join(".artifacts/plans"))?;
    std::fs::write(
        workspace.path().join(".artifacts/plans/rotation.md"),
        "# Reviewed plan",
    )?;
    let live = TurnTools {
        contract_author: None,
        contract_route: None,
        workspace: None,
        interactive: interactive::InteractiveTools::new(
            Some(interactive::PlanWorkspace::Root(
                workspace.path().to_owned(),
            )),
            None,
            true,
        ),
        policies: tool_permissions::Scoped {
            pool: pool.clone(),
            hub: Arc::new(ApprovalHub::default()),
            thread: SESSION.into(),
            resource: PROJECT.into(),
            session: None,
            origin: tool_permissions::Origin::Dispatched,
        },
        cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        sandbox: None,
        repository: None,
        review: None,
        read_tools: None,
        outcome: Some(ReportOutcome {
            tool,
            storage: storage.clone(),
            feed: Arc::clone(&feed),
            claim,
        }),
    };
    let mut tools = AuthorizedTools {
        tools: live,
        provider: &guarded,
    };
    let payload = json!({"path":".artifacts/plans/rotation.md","plan":"# Reviewed plan"});
    let approved = json!({"action":"approved"});
    sqlx::query("UPDATE projects SET model_scope='factory' WHERE id=$1::uuid")
        .bind(PROJECT)
        .execute(pool)
        .await?;
    let refused = tools
        .resume_interactive("submit_plan", payload.clone(), approved.clone())
        .await
        .expect_err("rotated scope approved a phase exit");
    assert!(
        refused
            .to_string()
            .contains("session model authorization unavailable")
    );
    assert!(matches!(
        run_outcome::finish(&storage, &feed, &binding, &run_id).await,
        Ok(Finished::NoReport)
    ));
    let stage: Value =
        sqlx::query_scalar("SELECT stages FROM factory_board_items WHERE id=$1::uuid")
            .bind(CARD)
            .fetch_one(pool)
            .await?;
    assert_eq!(stage, json!(["planning"]));
    sqlx::query("UPDATE projects SET model_scope='user' WHERE id=$1::uuid")
        .bind(PROJECT)
        .execute(pool)
        .await?;
    sqlx::query(
        "UPDATE board_phases SET exit_tool='{\"id\":\"submit_plan\",\"autoApprove\":true}'
         WHERE factory_project_id=$1 AND phase_key='planning'",
    )
    .bind(PROJECT)
    .execute(pool)
    .await?;
    let submission = |id: &str, question: &str| {
        json!({"path":".artifacts/plans/rotation.md","openDecisions":[
            {"id":id,"kind":"unspecified","question":question,"default":"reject it",
                "consequences":{"observableBehavior":true,"publicApi":false,"budget":false,"costlyToReverse":false}}]})
    };
    let Some(InteractiveTool::Result(missing)) = tools
        .interactive(
            "submit_plan",
            &json!({"path":".artifacts/plans/rotation.md"}),
        )
        .await
    else {
        return Err("a plan without its open decisions was accepted".into());
    };
    assert_eq!(missing["isError"], true);
    let Some(InteractiveTool::Suspend(payload)) = tools
        .interactive("submit_plan", &submission("size", "Reject or stream large input?"))
        .await
    else {
        return Err("a consequential decision did not wait for the owner".into());
    };
    assert_eq!(payload["openDecisions"][0]["workItemId"], CARD);
    assert_eq!(payload["openDecisions"][0]["clauseId"], "decision-size");
    assert_eq!(payload["openDecisions"][0]["status"], "needs_owner");
    let unknown = tools
        .resume_interactive(
            "submit_plan",
            payload.clone(),
            json!({"action":"approved","answers":{"other":"stream it"}}),
        )
        .await?;
    assert_eq!(unknown["isError"], true);
    assert!(unknown["content"].as_str().is_some_and(|text| text.contains("no open decision")));
    let recorded = || {
        sqlx::query_scalar::<_, Option<Value>>(
            "SELECT metadata->'openDecisions' FROM factory_board_items WHERE id=$1::uuid AND factory_project_id=$2",
        )
        .bind(CARD)
        .bind(PROJECT)
        .fetch_one(pool)
    };
    assert_eq!(recorded().await?, None);
    let sent_back = tools
        .resume_interactive(
            "submit_plan",
            payload.clone(),
            json!({"action":"rejected","feedback":"shorter","answers":{"size":" "}}),
        )
        .await?;
    assert_eq!(sent_back["planApproved"], false);
    assert_eq!(recorded().await?, None);
    let sent_back = tools
        .resume_interactive(
            "submit_plan",
            payload.clone(),
            json!({"action":"rejected","feedback":"","answers":{"size":"split it"}}),
        )
        .await?;
    assert_eq!(sent_back["planApproved"], false);
    assert_eq!(sent_back["settledDecisions"][0]["answer"], "split it");
    let kept = recorded().await?.ok_or("the owner's answer was lost")?;
    assert_eq!(kept[0]["answer"], "split it");
    let clauses: Value = sqlx::query_scalar(
        "SELECT metadata->'decisionClauses' FROM factory_board_items WHERE id=$1::uuid AND factory_project_id=$2",
    )
    .bind(CARD)
    .bind(PROJECT)
    .fetch_one(pool)
    .await?;
    assert_eq!(kept[0]["workItemId"], CARD);
    assert_eq!(clauses[0]["id"], kept[0]["clauseId"]);
    assert_eq!(clauses[0]["requirement"], "split it");
    let exit: Option<Value> = sqlx::query_scalar(
        "SELECT metadata->'phaseExit' FROM factory_board_items WHERE id=$1::uuid AND factory_project_id=$2",
    )
    .bind(CARD)
    .bind(PROJECT)
    .fetch_one(pool)
    .await?;
    assert_eq!(exit, None);
    let Some(InteractiveTool::Result(repeated)) = tools
        .interactive("submit_plan", &submission("different-id", "  reject or stream\nlarge input?"))
        .await
    else {
        return Err("a recorded question asked again under a new id".into());
    };
    assert_eq!(repeated["isError"], true);
    assert!(repeated["content"].as_str().is_some_and(|text| text.contains("recorded decision clause")));
    assert_eq!(recorded().await?, Some(kept));
    let Some(InteractiveTool::Result(automatic)) = tools
        .interactive(
            "submit_plan",
            &json!({"path":".artifacts/plans/rotation.md","openDecisions":[
                {"id":"name","kind":"assumption","question":"Which helper name?",
                    "default":"parse_input","consequences":{"observableBehavior":false,
                        "publicApi":false,"budget":false,"costlyToReverse":false}},
                {"id":"verify","kind":"unverified","question":"Which fact needs verification?",
                    "default":"check the result","consequences":{"observableBehavior":false,
                        "publicApi":false,"budget":false,"costlyToReverse":false}},
                {"id":"conflict","kind":"conflict","question":"Which interpretation takes precedence?",
                    "default":"use the documented rule","consequences":{"observableBehavior":false,
                        "publicApi":false,"budget":false,"costlyToReverse":false}}]}),
        )
        .await
    else {
        return Err("a harmless decision stopped the automatic approval".into());
    };
    assert_eq!(automatic["planApproved"], true);
    let decisions = recorded().await?.ok_or("decisions were not recorded")?;
    assert_eq!(decisions[0]["answer"], "split it");
    assert_eq!(decisions[0]["status"], "answered");
    assert_eq!(decisions[1]["answer"], "parse_input");
    assert_eq!(decisions[1]["status"], "defaulted");
    assert_eq!(decisions[2]["kind"], "unverified");
    assert_eq!(decisions[2]["answer"], "check the result");
    assert_eq!(decisions[3]["kind"], "conflict");
    assert_eq!(decisions[3]["answer"], "use the documented rule");
    assert_eq!(decisions.as_array().map(Vec::len), Some(4));
    assert!(matches!(
        run_outcome::finish(&storage, &feed, &binding, &run_id).await,
        Ok(Finished::Accepted)
    ));
    Ok(())
}
