use scarlett_runtime::flow::store::{
    inbox, projects, shard, turn,
    types::{Lease, QueuedStep, Record, Repeat, Save, StepKey},
    waits,
};
use sqlx::{PgPool, Row};
use uuid::Uuid;

async fn colliding_projects() -> Result<(String, String), sqlx::Error> {
    let first = "collision-project-0".to_owned();
    let shard_id = shard::for_project(&first);
    for n in 1..10_000 {
        let second = format!("collision-project-{n}");
        if shard::for_project(&second) == shard_id {
            return Ok((first, second));
        }
    }
    Err(sqlx::Error::Protocol(
        "could not find colliding projects".into(),
    ))
}

async fn start(pool: &PgPool, project: &str, input: &str) -> Result<Uuid, sqlx::Error> {
    crate::seed_run(pool, project, "same-start-key", "{}", 1, input, None).await
}

async fn pending_id(pool: &PgPool, lease: &Lease) -> Result<i64, sqlx::Error> {
    inbox::pending(pool, lease)
        .await?
        .first()
        .map(|message| message.id)
        .ok_or_else(|| sqlx::Error::Protocol("missing start message".into()))
}

fn save(message: i64, firing: i64, body: &str, reserve: i64) -> Save {
    Save {
        applied: vec![message],
        records: vec![Record {
            origin: "host".into(),
            body: body.into(),
        }],
        steps: vec![QueuedStep {
            firing,
            attempt: 0,
            queue: "wait".into(),
            body: body.into(),
            machine: "waiter".into(),
            repeat: Repeat::Never,
        }],
        reserve,
        ..Save::default()
    }
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn colliding_projects_share_owner_but_keep_all_authority_scoped() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let (project_a, project_b) = colliding_projects().await?;
    let shard_a = shard::for_project(&project_a);
    assert_eq!(shard_a, shard::for_project(&project_b));
    sqlx::query(
        "INSERT INTO flow.budget (project_id, ceiling, reserved) VALUES ($1, 7, 0), ($2, 11, 0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling",
    )
    .bind(&project_a)
    .bind(&project_b)
    .execute(pool)
    .await?;

    let run_a = start(pool, &project_a, "{\"project\":\"a\"}").await?;
    let run_b = start(pool, &project_b, "{\"project\":\"b\"}").await?;
    assert_ne!(run_a, run_b);
    let owner_a = super::lease(pool, run_a, "collision-owner").await?;
    let owner_b = super::lease(pool, run_b, "collision-owner").await?;
    assert_eq!(owner_a.shard, owner_b.shard);
    assert_eq!(owner_a.lease_no, owner_b.lease_no);
    assert_eq!(owner_a.owner, owner_b.owner);

    let start_a = pending_id(pool, &owner_a).await?;
    let start_b = pending_id(pool, &owner_b).await?;
    assert!(turn::save(pool, &owner_a, &save(start_a, 10, "{\"detail\":\"a\"}", 2)).await?);
    assert!(turn::save(pool, &owner_b, &save(start_b, 20, "{\"detail\":\"b\"}", 3)).await?);

    assert_eq!(
        projects::status(pool, &project_a, run_a).await?,
        Some("running".into())
    );
    assert_eq!(
        projects::status(pool, &project_b, run_b).await?,
        Some("running".into())
    );
    assert_eq!(projects::status(pool, &project_a, run_b).await?, None);
    assert_eq!(projects::status(pool, &project_b, run_a).await?, None);
    assert!(
        projects::records(pool, &project_a, run_a, 0, -1, 10)
            .await?
            .iter()
            .any(|r| r.body == "{\"detail\":\"a\"}")
    );
    assert!(
        projects::records(pool, &project_b, run_b, 0, -1, 10)
            .await?
            .iter()
            .any(|r| r.body == "{\"detail\":\"b\"}")
    );
    assert!(
        projects::records(pool, &project_a, run_b, 0, -1, 10)
            .await?
            .is_empty()
    );
    assert!(
        projects::records(pool, &project_b, run_a, 0, -1, 10)
            .await?
            .is_empty()
    );
    assert!(!projects::send(pool, &project_a, run_b, "wrong-a", "{\"wrong\":true}").await?);
    assert!(!projects::send(pool, &project_b, run_a, "wrong-b", "{\"wrong\":true}").await?);

    let key_a = StepKey {
        run_id: run_a,
        execution: 0,
        firing: 10,
        attempt: 0,
    };
    let key_b = StepKey {
        run_id: run_b,
        execution: 0,
        firing: 20,
        attempt: 0,
    };
    assert!(!waits::answer(pool, &project_a, key_b, "{\"answer\":\"wrong\"}").await?);
    assert!(!waits::answer(pool, &project_b, key_a, "{\"answer\":\"wrong\"}").await?);
    assert!(waits::answer(pool, &project_a, key_a, "{\"answer\":\"a\"}").await?);
    assert!(waits::answer(pool, &project_b, key_b, "{\"answer\":\"b\"}").await?);

    let details_a: Vec<u8> = sqlx::query_scalar(
        "SELECT body FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'start'",
    )
    .bind(run_a)
    .fetch_one(pool)
    .await?;
    let details_b: Vec<u8> = sqlx::query_scalar(
        "SELECT body FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'start'",
    )
    .bind(run_b)
    .fetch_one(pool)
    .await?;
    assert_eq!(super::unpack(&details_a), "{\"project\":\"a\"}");
    assert_eq!(super::unpack(&details_b), "{\"project\":\"b\"}");
    let budgets =
        sqlx::query("SELECT project_id, ceiling, reserved FROM flow.budget ORDER BY project_id")
            .fetch_all(pool)
            .await?;
    assert_eq!(budgets.len(), 2);
    assert_eq!(
        budgets[0].try_get::<i64, _>("ceiling")?,
        if project_a < project_b { 7 } else { 11 }
    );
    let reserved_a: i64 =
        sqlx::query_scalar("SELECT reserved FROM flow.budget WHERE project_id = $1")
            .bind(&project_a)
            .fetch_one(pool)
            .await?;
    let reserved_b: i64 =
        sqlx::query_scalar("SELECT reserved FROM flow.budget WHERE project_id = $1")
            .bind(&project_b)
            .fetch_one(pool)
            .await?;
    assert_eq!((reserved_a, reserved_b), (2, 3));
    Ok(())
}
