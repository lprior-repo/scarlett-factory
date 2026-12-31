use scarlett_flow::{Event, engine::Admission, ids::FiringId};
use scarlett_runtime::flow::owner::{
    self, AdmitRequest, Owner, Policy, PolicyView, Reply, RouteRequest,
};
use scarlett_runtime::flow::store::projects;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

struct Manual;

impl Policy for Manual {
    fn admit(&self, _view: &PolicyView, request: &AdmitRequest) -> Reply {
        if request.kind.as_deref() == Some("noop") {
            return Reply::Now {
                event: Event::Admitted {
                    firing: request.firing,
                    attempt: request.attempt,
                    decision: Admission::Admit,
                },
                reserve: 0,
            };
        }
        Reply::Later
    }

    fn route(&self, _: &PolicyView, _: &RouteRequest) -> Reply {
        Reply::Later
    }
}

async fn count(pool: &PgPool, run: Uuid) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT count(*) FROM flow.step WHERE run_id=$1")
        .bind(run)
        .fetch_one(pool)
        .await
}

#[tokio::test]
#[ignore]
async fn later_decisions_are_project_scoped_single_use_across_takeover() -> Result<(), sqlx::Error>
{
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = "manual";
    let run = owner::start_yaml(
        pool,
        project,
        "case",
        "nodes: {start: {step: noop}}",
        json!({}),
    )
    .await?;
    let shard = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id=$1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let mut first = Owner::new(pool.to_owned(), "first".into(), "machine".into(), Manual);
    assert!(first.claim(shard).await?);
    first.tick().await?;
    assert_eq!(count(pool, run).await?, 0);
    let admission = Event::Admitted {
        firing: None,
        attempt: 0,
        decision: Admission::Admit,
    };
    assert!(!owner::decide(pool, "other", run, 0, "admit", &admission).await?);
    assert!(owner::decide(pool, project, run, 0, "admit", &admission).await?);
    assert!(!owner::decide(pool, project, run, 0, "admit", &admission).await?);
    first.tick().await?;
    first.tick().await?;
    assert_eq!(count(pool, run).await?, 1);
    assert_eq!(
        projects::status(pool, project, run).await?.as_deref(),
        Some("running")
    );
    super::expire(pool, shard).await?;
    let mut second = Owner::new(pool.to_owned(), "second".into(), "machine".into(), Manual);
    assert!(second.claim(shard).await?);
    let route = Event::Routed {
        firing: FiringId::new(1),
        attempt: 1,
        choices: vec![],
    };
    assert!(!owner::decide(pool, project, run, 1, "route", &route).await?);
    assert!(owner::decide(pool, project, run, 0, "route", &route).await?);
    assert!(!owner::decide(pool, project, run, 0, "route", &route).await?);
    second.tick().await?;
    assert_eq!(
        projects::status(pool, project, run).await?.as_deref(),
        Some("success")
    );
    assert_eq!(count(pool, run).await?, 1);
    let report = owner::inspect(pool, project, run).await?;
    assert_eq!(report["errors"], json!([]));
    assert_eq!(report["cost_microusd"], 0);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn an_inbox_decision_cannot_commit_an_unreserved_paid_step() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let run = owner::start_yaml(
        pool,
        "manual",
        "paid",
        "nodes: {evaluate: {step: model, config: {prompt: score}}}",
        json!({}),
    )
    .await?;
    let shard = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id=$1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let mut driver = Owner::new(pool.to_owned(), "first".into(), "machine".into(), Manual);
    assert!(driver.claim(shard).await?);
    driver.tick().await?;
    let admission = Event::Admitted {
        firing: None,
        attempt: 0,
        decision: Admission::Admit,
    };
    assert!(owner::decide(pool, "manual", run, 0, "admit", &admission).await?);
    driver.tick().await?;
    let paid = Event::Admitted {
        firing: Some(FiringId::new(1)),
        attempt: 1,
        decision: Admission::Admit,
    };
    assert!(!matches!(
        owner::decide(pool, "manual", run, 0, "free-model", &paid).await,
        Ok(true)
    ));
    driver.tick().await?;
    assert_eq!(count(pool, run).await?, 0);
    assert_eq!(
        projects::status(pool, "manual", run).await?.as_deref(),
        Some("running")
    );
    Ok(())
}
