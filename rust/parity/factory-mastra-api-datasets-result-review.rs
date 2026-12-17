use super::*;

pub(super) async fn persist_result_review(
    pool: &PgPool,
    dataset_id: &str,
    experiment_id: &str,
    result_id: &str,
    patch: &Value,
    target_type: Option<String>,
) -> sqlx::Result<Option<Value>> {
    let mut transaction = pool.begin().await?;
    if !lock_dataset(&mut transaction, dataset_id).await? {
        return Ok(None);
    }
    let result = sqlx::query_scalar::<_, Value>(
        r#"WITH owned AS (
            SELECT r.id, EXISTS (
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
        RETURNING (to_jsonb(r)-'startedAtZ'-'completedAtZ'-'createdAtZ'-'attempt')
            || jsonb_build_object('attempt',COALESCE(r.attempt,0),'targetType',$7::text)"#,
    )
    .bind(result_id)
    .bind(experiment_id)
    .bind(dataset_id)
    .bind(patch.get("status").and_then(Value::as_str))
    .bind(patch.get("tags").map(Json))
    .bind(patch.get("comment").and_then(Value::as_str))
    .bind(target_type)
    .fetch_optional(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(result)
}
