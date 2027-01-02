use std::sync::atomic::{AtomicUsize, Ordering};

use axum::{Json, Router, extract::State, http::{HeaderMap, StatusCode}, routing::post};
use scarlett_runtime::{pg::cost_approvals::{approve_approval, requeue_approved_start}, turn::{
    funded_http::CallFunding, provider::WireRequest, provider_endpoint::loopback_http,
}};
use serde_json::{Value, json};

use super::*;

async fn provider(
    State(calls): State<Arc<AtomicUsize>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    calls.fetch_add(1, Ordering::SeqCst);
    assert_eq!(headers.get("x-request-fixture").and_then(|value| value.to_str().ok()), Some("goal-call"));
    assert_eq!(body, json!({"model":"test-model","input":"Spend once"}));
    (StatusCode::OK, Json(json!({"status":"completed","output_text":"confirmed"})))
}

async fn install_budget(pool: &PgPool, project: Uuid) -> TestResult {
    sqlx::query("INSERT INTO factory_open_runs VALUES ($1,$2,'item','run-1')")
        .bind(ORG).bind(project.to_string()).execute(pool).await?;
    sqlx::query("INSERT INTO factory_board_items (org_id,factory_project_id,work_item_id,metadata)
                 VALUES ($1,$2,'item',jsonb_build_object('objectiveId','goal'))")
        .bind(ORG).bind(project.to_string()).execute(pool).await?;
    let mut tx = pool.begin().await?;
    create_budget(&mut tx, ORG, project, &BudgetInput {
        id: id(2), owner_id: "owner".into(), goal_id: Some("goal".into()), tier: "mid".into(),
        unit: "calls".into(), period: "daily".into(), limit_amount: 1,
    }, at()).await?;
    tx.commit().await?;
    let earlier = AgentCallCostContext { agent_id: "earlier-agent", ..context(project) };
    let AgentCallAuthorization::Reserved(first) = begin_agent_call(pool, earlier, CallCost::Unknown, None).await? else {
        panic!("first call should spend one unit of the linked goal budget");
    };
    settle_agent_call(pool, first.call_id, None, at()).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn approved_goal_call_reaches_provider_once_after_reconstructing_transport() -> TestResult {
    factory_schema::with_factory_pool("goalegress", |pool, _| async move {
        schema(&pool).await?;
        let project = id(1);
        install_budget(&pool, project).await?;
        let calls = Arc::new(AtomicUsize::new(0));
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let base = format!("http://{}/v1", listener.local_addr()?);
        let router = Router::new().route("/v1/responses", post(provider)).with_state(Arc::clone(&calls));
        let task = tokio::spawn(async move { axum::serve(listener, router).await });
        let request = || -> Result<_, Box<dyn Error>> {
            let mut wire = WireRequest {
                path: "/v1/responses".into(), headers: [("x-request-fixture".into(), "goal-call".into())].into(),
                body: json!({"model":"test-model","input":"Spend once"}),
            };
            let funding = CallFunding::new(pool.clone(), ORG, project, "agent-1", "run-1", "mid", "test-provider", "test-model")?;
            Ok((loopback_http(&base, &mut wire)?.with_funding(funding.with_position("owner", 0)), wire))
        };
        let (http, wire) = request()?;
        let refused = http.send_raw(&wire).await.err().ok_or("egress was not refused")?;
        let approval = refused.agent_goal_approval().ok_or("missing typed refusal")?;
        assert!(!approval.call_id.is_nil());
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        drop(http);
        let mut tx = pool.begin().await?;
        approve_approval(&mut tx, ORG, project, approval.approval_id, "owner", 1, "approve", "hash").await?;
        requeue_approved_start(&mut tx, ORG, project, approval.approval_id).await?;
        tx.commit().await?;
        let ((left, a), (right, b)) = (request()?, request()?);
        let (left, right) = tokio::join!(left.send_raw(&a), right.send_raw(&b));
        task.abort();
        let (won, lost) = if left.is_ok() { (left, right) } else { (right, left) };
        let response = won?;
        assert_eq!(response.status, 200);
        assert_eq!(serde_json::from_slice::<Value>(&response.body)?["output_text"], "confirmed");
        assert!(lost.is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let recorded: Uuid = sqlx::query_scalar("SELECT call_id FROM factory_agent_call_attempts")
            .fetch_one(&pool).await?;
        assert_eq!(recorded, approval.call_id, "approval and reservation bind the same attempt");
        Ok(())
    }).await
}
