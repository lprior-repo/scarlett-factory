use super::*;
use axum::{body::{Body, to_bytes}, extract::Request, http::header};
use jiff::{Timestamp, ToSpan};
use scarlett_runtime::events::{self, Run, RunEnd, RunOutcome as Outcome, Usage as Meter};
use serde_json::{Value, json};
use std::error::Error;
use tower::ServiceExt;

use crate::{fresh_schema::tests::Lab, units::{
    agent_controller::test_support::storage_at,
    contract::{CredentialKind, CredentialStore, NewCredential},
}};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

async fn reader(pool: &PgPool, project: Uuid, token: &str) -> TestResult {
    sqlx::query("INSERT INTO projects(id,org_id,created_by,name,created_at,updated_at)
        VALUES ($1,'local','local',$2,now(),now())")
        .bind(project).bind(token).execute(pool).await?;
    let now = Timestamp::now();
    CredentialStore::new(pool.clone()).insert(NewCredential {
        id: Uuid::new_v4(), token, kind: CredentialKind::Token, org_id: "local", user_id: "local",
        project_ids: &[project], default_project_id: None, run_id: None,
        sandbox_inventory: false, run_tools: false, created_at: now,
        expires_at: now.checked_add(1.hours())?,
    }).await?;
    Ok(())
}

async fn card(pool: &PgPool, project: Uuid) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let work = Uuid::new_v4();
    let project = project.to_string();
    sqlx::query("INSERT INTO factory_work_items(id,org_id,factory_project_id,title,created_at,updated_at)
        VALUES ($1,'local',$2,'Review',now(),now())")
        .bind(work).bind(&project).execute(pool).await?;
    sqlx::query(r#"INSERT INTO factory_board_items
        (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,created_by,created_at,updated_at)
        VALUES ($1,'local',$2,$3,'work','["planning"]','[]','{}','local',now(),now())"#)
        .bind(id).bind(&project).bind(work.to_string()).execute(pool).await?;
    Ok(id)
}

async fn link(pool: &PgPool, project: Uuid, card: Uuid, pending: Uuid, url: &str) -> TestResult {
    let binding = Uuid::new_v4();
    let source = Uuid::new_v4();
    let project = project.to_string();
    let card = card.to_string();
    sqlx::query("INSERT INTO factory_run_bindings
        (id,org_id,factory_project_id,work_item_id,role,thread_id,resource_id,session_id,branch,status,created_at)
        VALUES ($1,'local',$2,$3,'execute','thread','resource','session','candidate','active',now())")
        .bind(binding).bind(&project).bind(&card).execute(pool).await?;
    sqlx::query("INSERT INTO factory_pending_starts
        (id,org_id,factory_project_id,binding_id,kickoff_key,status,attempts,available_at,created_at,updated_at)
        VALUES ($1,'local',$2,$3,'fixture','complete',2,now(),now(),now())")
        .bind(pending).bind(&project).bind(binding.to_string()).execute(pool).await?;
    sqlx::query("INSERT INTO factory_work_item_sources
        (id,org_id,factory_project_id,work_item_id,provider,integration_id,source_type,external_id,labels,role,created_at,updated_at)
        SELECT $1,org_id,factory_project_id,work_item_id,'gitlab','gitlab','issue','issue:8','[]','origin',now(),now()
        FROM factory_board_items WHERE id::text=$2")
        .bind(source).bind(&card).execute(pool).await?;
    sqlx::query("INSERT INTO factory_board_run_change_requests
        (binding_id,org_id,project_id,source_id,provider,repository_id,number,request_url)
        VALUES ($1,'local',$2,$3,'gitlab',99,4,$4)")
        .bind(binding).bind(&project).bind(source).bind(url).execute(pool).await?;
    Ok(())
}

async fn get_page(app: &Router, project: Uuid, token: &str, ids: &str) -> TestResult<(StatusCode, Value)> {
    let request = Request::builder()
        .uri(format!("/api/v1/board_items/outcomes?ids={ids}"))
        .extension(crate::connection_metadata::loopback())
        .header(header::HOST, "localhost:4111")
        .header(header::ORIGIN, "http://localhost:4111")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(ProjectScope::HEADER, project.to_string())
        .body(Body::empty())?;
    let response = app.clone().oneshot(request).await?;
    let status = response.status();
    let body = to_bytes(response.into_body(), 65_536).await?;
    Ok((status, serde_json::from_slice(&body)?))
}

async fn finish_run(pool: &PgPool, run: &Run<'_>, outcome: Outcome, cost: Option<f64>) -> TestResult {
    let end = RunEnd {
        outcome, failure: None, model: None, allowance_spent: false,
        usage: Some(Meter { tokens: Some(423), cost_usd: cost }),
    };
    events::record_run_end(pool, run, 200, &end).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database"]
async fn mounted_board_outcomes_preserve_current_usage_links_and_project_scope() -> TestResult {
    let Some(lab) = Lab::open("board_outcomes").await? else { return Ok(()); };
    let result = exercise(&lab.pool).await;
    lab.finish().await?;
    result
}

async fn exercise(pool: &PgPool) -> TestResult {
    events::ensure_schema(pool).await?;
    let project = Uuid::new_v4();
    let peer = Uuid::new_v4();
    reader(pool, project, "reader").await?;
    reader(pool, peer, "peer").await?;
    let done = card(pool, project).await?;
    let error = card(pool, project).await?;
    let idle = card(pool, project).await?;
    let foreign = card(pool, peer).await?;
    let live = card(pool, project).await?;
    let aborted = card(pool, project).await?;
    let live_id = live.to_string();
    let aborted_id = aborted.to_string();
    let project_id = project.to_string();
    let done_id = done.to_string();
    let error_id = error.to_string();
    let mut run = Run { run_id: "old", org_id: "local", factory_project_id: &project_id,
        work_item_id: &done_id, role: "execute", attempt: 1 };
    events::record_run_start(pool, &run, 10, None).await?;
    finish_run(pool, &run, Outcome::Error, Some(9.0)).await?;
    let pending = Uuid::new_v4();
    let current = scarlett_runtime::run_start::kickoff::kickoff_run_id(&pending.to_string(), 2);
    run.run_id = &current;
    run.attempt = 2;
    events::record_run_start(pool, &run, 100, None).await?;
    finish_run(pool, &run, Outcome::Complete, Some(0.125)).await?;
    let url = "https://gitlab.example.org/repo/-/merge_requests/4";
    link(pool, project, done, pending, url).await?;
    run.run_id = "failed";
    run.work_item_id = &error_id;
    events::record_run_start(pool, &run, 100, None).await?;
    finish_run(pool, &run, Outcome::Error, None).await?;
    run.run_id = "live";
    run.work_item_id = &live_id;
    events::record_run_start(pool, &run, 100, None).await?;
    run.run_id = "aborted";
    run.work_item_id = &aborted_id;
    events::record_run_start(pool, &run, 100, None).await?;
    sqlx::query("INSERT INTO factory_open_runs
        (kickoff_id,binding_id,org_id,factory_project_id,work_item_id,role,started_by,session_id,thread_id,branch,created_at,ended_at,end_reason)
        VALUES ('aborted',$1,'local',$2,$3,'execute','local','session','thread','candidate',now(),200,'aborted')")
        .bind(Uuid::new_v4().to_string()).bind(&project_id).bind(&aborted_id).execute(pool).await?;
    let mut storage = storage_at("postgres://127.0.0.1:1/probe");
    storage.pool = pool.clone();
    let app = crate::units::test_app(storage);
    let ids = format!("{idle},{done},{error},{foreign},{live},{aborted}");
    let (status, body) = get_page(&app, project, "reader", &ids).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"], json!([
        {"card_id":idle,"run":null},
        {"card_id":done,"run":{"id":current,"status":"complete","outcome":"complete",
            "usage":{"tokens":423,"cost_usd":0.125},"request_url":url}},
        {"card_id":error,"run":{"id":"failed","status":"error","outcome":"error",
            "usage":{"tokens":423,"cost_usd":null},"request_url":null}},
        {"card_id":live,"run":{"id":"live","status":"running","outcome":null,
            "usage":{"tokens":null,"cost_usd":null},"request_url":null}},
        {"card_id":aborted,"run":{"id":"aborted","status":"aborted","outcome":"aborted",
            "usage":{"tokens":null,"cost_usd":null},"request_url":null}}
    ]));
    sqlx::query("INSERT INTO scarlett_post_merge_checks(org_id,project_id,run_id,board_card_id,work_item_id,merge_commit_sha,
        check_kind,objective_id,key_result_id,status,before_value,after_value,outcome_change,verdict)
        SELECT org_id,factory_project_id,gen_random_uuid(),id,work_item_id,repeat('a',40),'benchmark','speed','latency','passed',9,6,-3,'confirmed'
        FROM factory_board_items WHERE org_id='local' AND factory_project_id=$1 AND id=$2")
        .bind(&project_id).bind(done).execute(pool).await?;
    sqlx::query("INSERT INTO scarlett_post_merge_checks(org_id,project_id,run_id,board_card_id,merge_commit_sha,check_kind,status,failure_reason)
        VALUES ('local',$1,gen_random_uuid(),$2,repeat('b',40),'specification','failed','timed_out'),
               ('local',$3,gen_random_uuid(),$4,repeat('c',40),'benchmark','passed',NULL)")
        .bind(&project_id).bind(idle).bind(peer.to_string()).bind(done).execute(pool).await?;
    sqlx::query("INSERT INTO factory_work_item_landings(org_id,factory_project_id,work_item_id,run_id,merge_commit_sha,attempts,costs_complete,landed_at)
        SELECT org_id,factory_project_id,work_item_id,gen_random_uuid(),repeat('d',40),1,false,now()
        FROM factory_board_items WHERE org_id='local' AND factory_project_id=$1 AND id=$2")
        .bind(&project_id).bind(error).execute(pool).await?;
    let (status, measured) = get_page(&app,project,"reader",&ids).await?;
    assert_eq!(status,StatusCode::OK,"{measured}");
    assert_eq!(measured["data"][2]["broken_link"],"Missing outcome checks for merged work");
    let orphan = &measured["data"][0];
    assert_eq!(orphan["run"],Value::Null);
    assert_eq!(orphan["broken_link"],"Missing run history");
    assert_eq!(orphan["checks"][0]["link_status"],"missing_work_item");
    assert_eq!(orphan["checks"][0]["failure_reason"],"timed_out");
    let checks = measured["data"][1]["checks"].as_array().ok_or("missing delivered checks")?;
    assert_eq!(checks.len(),1);
    let check = checks.first().ok_or("missing benchmark")?;
    assert_eq!(check["merge_commit_sha"],"a".repeat(40));
    assert_eq!(check["key_result_id"],"latency");
    assert_eq!(check["before_value"].as_f64(),Some(9.0));
    assert_eq!(check["after_value"].as_f64(),Some(6.0));
    assert_eq!(check["outcome_change"].as_f64(),Some(-3.0));
    assert_eq!(check["verdict"],"confirmed");
    let (status, denied) = get_page(&app, project, "peer", &ids).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{denied}");
    assert_eq!(denied["errors"][0]["code"], "project_not_found");
    let oversized = vec![done_id; 101].join(",");
    assert_eq!(get_page(&app, project, "reader", &oversized).await?.0, StatusCode::BAD_REQUEST);
    Ok(())
}
