use scarlett_runtime::pg::work_item_funding::{
    AttemptIdentity, FundingError, follow_work_item_limit_in, fund_attempt_in, reserve_next_call,
    settle_call,
};
use sqlx::PgPool;

use super::factory_schema;
use super::work_item_funding::{
    ORG, PROJECT, TestResult, create_binding, identity, schema_setup, uuid,
};

const GRANT: i64 = 100;

async fn card(
    pool: &PgPool,
    n: u64,
    project: &str,
) -> Result<AttemptIdentity, Box<dyn std::error::Error>> {
    let item = format!("item-{n}");
    let start = uuid(n);
    create_binding(pool, &start, &uuid(n + 1000), &item).await?;
    for table in ["factory_run_bindings", "factory_pending_starts"] {
        let key = if table == "factory_run_bindings" {
            uuid(n + 1000)
        } else {
            start.clone()
        };
        sqlx::query(&format!(
            "UPDATE {table} SET factory_project_id = $2 WHERE id = $1::uuid"
        ))
        .bind(key)
        .bind(project)
        .execute(pool)
        .await?;
    }
    Ok(AttemptIdentity {
        work_item_id: item,
        factory_project_id: project.to_owned(),
        ..identity(&start, 1, 1)
    })
}

async fn fund(
    pool: &PgPool,
    attempt: &AttemptIdentity,
    card_limit: i64,
    project_limit: i64,
) -> Result<(), FundingError> {
    let mut tx = pool.begin().await?;
    follow_work_item_limit_in(
        &mut tx,
        &attempt.org_id,
        &attempt.factory_project_id,
        &attempt.work_item_id,
        card_limit,
    )
    .await?;
    fund_attempt_in(&mut tx, attempt, 1, 3, GRANT, Some(project_limit)).await?;
    tx.commit().await?;
    Ok(())
}

async fn project_total(pool: &PgPool) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT COALESCE(SUM(spent_microusd + reserved_microusd), 0)::bigint \
         FROM factory_work_item_funding WHERE org_id = $1 AND factory_project_id = $2",
    )
    .bind(ORG)
    .bind(PROJECT)
    .fetch_one(pool)
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn the_project_limit_counts_every_card_and_can_be_raised() -> TestResult {
    factory_schema::with_factory_pool("projcap", |pool, _| async move {
        schema_setup(&pool).await?;
        let first = card(&pool, 1, PROJECT).await?;
        let second = card(&pool, 2, PROJECT).await?;
        let elsewhere = card(&pool, 3, "project-other").await?;

        fund(&pool, &first, 500, 199).await?;
        let ticket = reserve_next_call(&pool, &first, 60, "gateway", "model", "s").await?;
        settle_call(&pool, &ticket.ticket_id, 40).await?;
        assert_eq!(project_total(&pool).await?, 100);

        assert!(matches!(
            fund(&pool, &second, 500, 199).await,
            Err(FundingError::ProjectLimitReached {
                available_microusd: 99,
                requested_microusd: GRANT,
            })
        ));
        assert_eq!(project_total(&pool).await?, 100);
        fund(&pool, &first, 500, 1).await?;
        fund(&pool, &elsewhere, 500, 100).await?;

        fund(&pool, &second, 500, 200).await?;
        assert_eq!(project_total(&pool).await?, 200);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn cards_funded_at_once_never_pass_the_project_limit_together() -> TestResult {
    factory_schema::with_factory_pool("projrace", |pool, _| async move {
        schema_setup(&pool).await?;
        let mut cards = Vec::new();
        for n in 1..=6 {
            cards.push(card(&pool, n, PROJECT).await?);
        }
        let results =
            futures_util::future::join_all(cards.iter().map(|card| fund(&pool, card, 500, 299)))
                .await;
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 2);
        for refused in results.into_iter().filter_map(Result::err) {
            assert!(
                matches!(refused, FundingError::ProjectLimitReached { .. }),
                "{refused:?}"
            );
        }
        assert_eq!(project_total(&pool).await?, 200);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires a disposable local PostgreSQL database"]
async fn a_card_limit_follows_the_policy_but_keeps_what_is_held() -> TestResult {
    factory_schema::with_factory_pool("projcard", |pool, _| async move {
        schema_setup(&pool).await?;
        let attempt = card(&pool, 1, PROJECT).await?;
        for (offered, stored) in [(150, 150), (400, 400), (30, 100)] {
            fund(&pool, &attempt, offered, 1_000).await?;
            let limit: i64 =
                sqlx::query_scalar("SELECT limit_microusd FROM factory_work_item_funding")
                    .fetch_one(&pool)
                    .await?;
            assert_eq!(limit, stored, "offered {offered}");
        }
        Ok(())
    })
    .await
}
