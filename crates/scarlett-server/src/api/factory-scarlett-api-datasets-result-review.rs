use super::super::analysis::targeted_results::experiment_result_projection;
use super::*;

pub(super) enum ReviewMutation {
    Updated(Value),
    Missing,
    Managed,
}

pub(super) async fn persist_result_review(
    pool: &PgPool,
    dataset_id: &str,
    experiment_id: &str,
    result_id: &str,
    patch: &Value,
) -> sqlx::Result<ReviewMutation> {
    let mut transaction = pool.begin().await?;
    if !lock_dataset(&mut transaction, dataset_id).await? {
        return Ok(ReviewMutation::Missing);
    }
    if sqlx::query_scalar::<_, i32>(
        r#"SELECT 1 FROM scarlett_experiments WHERE id=$1 AND "datasetId"=$2 FOR UPDATE"#,
    )
    .bind(experiment_id)
    .bind(dataset_id)
    .fetch_optional(&mut *transaction)
    .await?
    .is_none()
    {
        transaction.rollback().await?;
        return Ok(ReviewMutation::Missing);
    }
    let managed = sqlx::query_scalar::<_, bool>(
        r#"SELECT EXISTS(
        SELECT 1 FROM scarlett_dataset_run_jobs job JOIN scarlett_experiment_results result
          ON result."experimentId"=job."experimentId" AND result."itemId"=job."itemId"
        WHERE job."datasetId"=$1 AND job."experimentId"=$2 AND result.id=$3
    )"#,
    )
    .bind(dataset_id)
    .bind(experiment_id)
    .bind(result_id)
    .fetch_one(&mut *transaction)
    .await?;
    if managed {
        transaction.rollback().await?;
        return Ok(ReviewMutation::Managed);
    }
    let projection = experiment_result_projection(r#"owned."targetType""#);
    let query = format!(
        r#"WITH owned AS (
            SELECT r.id,e."targetType", EXISTS (
                SELECT 1 FROM scarlett_dataset_run_jobs job WHERE job."datasetId"=$3
                AND job."experimentId"=$2 AND job."itemId"=r."itemId"
            ) AS managed, EXISTS (
                SELECT 1 FROM scarlett_dataset_items i WHERE i.id=r."itemId"
                AND i."datasetId"=$3 AND i.metadata->>'__purged'='true'
            ) AS purged
            FROM scarlett_experiment_results r JOIN scarlett_experiments e ON e.id=r."experimentId"
            WHERE r.id=$1 AND e.id=$2 AND e."datasetId"=$3
        )
        UPDATE scarlett_experiment_results r SET
            status=COALESCE($4,r.status),
            tags=CASE WHEN owned.purged THEN NULL ELSE COALESCE($5,r.tags) END,
            comment=CASE WHEN owned.purged THEN NULL ELSE COALESCE($6,r.comment) END
        FROM owned WHERE r.id=owned.id AND NOT owned.managed
        RETURNING {projection}"#,
    );
    let result = sqlx::query_scalar::<_, Value>(&query)
        .bind(result_id)
        .bind(experiment_id)
        .bind(dataset_id)
        .bind(patch.get("status").and_then(Value::as_str))
        .bind(patch.get("tags").map(Json))
        .bind(patch.get("comment").and_then(Value::as_str))
        .fetch_optional(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(result.map_or(ReviewMutation::Missing, ReviewMutation::Updated))
}
