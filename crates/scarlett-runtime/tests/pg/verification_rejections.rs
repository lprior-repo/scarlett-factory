use std::error::Error;

use scarlett_runtime::artifacts::rejection::{
    RejectionCode, RejectionContext, VerificationRejection,
};
use sqlx::PgPool;

#[path = "support/mod.rs"]
mod support;

async fn ensure_rejection_schema(pool: &PgPool) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('verification_rejections_test_ddl'))")
        .execute(&mut *tx)
        .await?;
    sqlx::raw_sql(include_str!(
        "../../../../migrations/verification-rejections.sql"
    ))
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn receipt_rejection_records_stable_code_and_redacted_message() -> Result<(), Box<dyn Error>>
{
    let pool = support::pool().await?;
    ensure_rejection_schema(&pool).await?;
    let task_id = uuid::Uuid::new_v4().to_string();
    let tree = "a".repeat(40);
    VerificationRejection::new(RejectionCode::InvalidSignature)
        .record_pg(
            &pool,
            RejectionContext {
                task_id: &task_id,
                generation: 7,
                worker_id: "worker-fixture",
                tree: &tree,
            },
        )
        .await?;
    let row = sqlx::query_as::<_, (String, String, String, i64, String, String)>(
        "SELECT category, code, message, generation, worker_id, tree
         FROM factory_verification_rejections WHERE task_id = $1::uuid",
    )
    .bind(&task_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(row.0, "receipt");
    assert_eq!(row.1, "invalid_signature");
    assert_eq!(row.2, "Independent receipt signature is invalid");
    assert_eq!(row.3, 7);
    assert_eq!(row.4, "worker-fixture");
    assert_eq!(row.5, tree);
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn invalid_rejection_context_fails_before_inserting_a_row() -> Result<(), Box<dyn Error>> {
    let pool = support::pool().await?;
    ensure_rejection_schema(&pool).await?;
    let invalid_task_id = "not-a-uuid";
    let worker_id = format!("invalid-context-{}", uuid::Uuid::new_v4());
    let tree = "b".repeat(40);
    let result = VerificationRejection::new(RejectionCode::Mismatch)
        .record_pg(
            &pool,
            RejectionContext {
                task_id: invalid_task_id,
                generation: 1,
                worker_id: &worker_id,
                tree: &tree,
            },
        )
        .await;
    assert!(matches!(
        result,
        Err(scarlett_runtime::artifacts::rejection::RejectionPersistenceError::InvalidContext)
    ));
    let rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_verification_rejections WHERE code = 'mismatch' AND worker_id = $1",
    )
    .bind(&worker_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(rows, 0);
    Ok(())
}
