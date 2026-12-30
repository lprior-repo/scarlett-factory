use scarlett_flow::{Event, engine::Admission};
use scarlett_runtime::flow::owner::{
    self, AdmitRequest, Owner, Policy, PolicyView, Reply, RouteRequest,
};
use scarlett_runtime::flow::store::projects;
use serde_json::json;
use sqlx::PgPool;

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

    fn route(&self, view: &PolicyView, request: &RouteRequest) -> Reply {
        owner::StandardPolicy::default().route(view, request)
    }
}

async fn count(pool: &PgPool, run: uuid::Uuid) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT count(*) FROM flow.step WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await
}

#[tokio::test]
#[ignore]
async fn duplicate_delayed_admissions_start_the_next_step_once() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = "manual-duplicate";
    let run = owner::start_yaml(
        pool,
        project,
        "case",
        "nodes: {start: {step: noop}}",
        json!({}),
    )
    .await?;
    let shard = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let mut driver = Owner::new(pool.to_owned(), "owner".into(), "machine".into(), Manual);
    assert!(driver.claim(shard).await?);
    driver.tick().await?;
    assert_eq!(count(pool, run).await?, 0);

    let admission = Event::Admitted {
        firing: None,
        attempt: 0,
        decision: Admission::Admit,
    };
    assert!(
        owner::control(pool, project, run, "unpinned", &admission)
            .await
            .is_err()
    );
    assert!(owner::decide(pool, project, run, 0, "admit-first", &admission).await?);
    assert!(!owner::decide(pool, project, run, 0, "admit-second", &admission).await?);

    driver.tick().await?;
    driver.tick().await?;
    assert_eq!(count(pool, run).await?, 1);
    assert_eq!(
        projects::status(pool, project, run).await?.as_deref(),
        Some("success")
    );
    let report = owner::inspect(pool, project, run).await?;
    assert_eq!(report["errors"], json!([]));
    Ok(())
}
