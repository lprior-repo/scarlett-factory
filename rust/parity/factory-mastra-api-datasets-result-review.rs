use super::super::analysis::targeted_results::experiment_result_projection;
use super::*;

pub(super) async fn persist_result_review(
    pool: &PgPool,
    dataset_id: &str,
    experiment_id: &str,
    result_id: &str,
    patch: &Value,
) -> sqlx::Result<Option<Value>> {
    let mut transaction = pool.begin().await?;
    if !lock_dataset(&mut transaction, dataset_id).await? {
        return Ok(None);
    }
    let projection = experiment_result_projection(r#"owned."targetType""#);
    let query = format!(
        r#"WITH owned AS (
            SELECT r.id,e."targetType", EXISTS (
                SELECT 1 FROM mastra_dataset_items i WHERE i.id=r."itemId"
                AND i."datasetId"=$3 AND i.metadata->>'__purged'='true'
            ) AS purged
            FROM mastra_experiment_results r JOIN mastra_experiments e ON e.id=r."experimentId"
            WHERE r.id=$1 AND e.id=$2 AND e."datasetId"=$3
        )
        UPDATE mastra_experiment_results r SET
            status=COALESCE($4,r.status),
            tags=CASE WHEN owned.purged THEN NULL ELSE COALESCE($5,r.tags) END,
            comment=CASE WHEN owned.purged THEN NULL ELSE COALESCE($6,r.comment) END
        FROM owned WHERE r.id=owned.id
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
    Ok(result)
}
