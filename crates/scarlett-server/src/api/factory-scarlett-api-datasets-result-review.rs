use super::super::super::analysis::targeted_results::experiment_result_projection;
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
    organization_id: &str,
    project_id: &str,
    patch: &Value,
) -> sqlx::Result<ReviewMutation> {
    let mut transaction = pool.begin().await?;
    let owns = |organization: Option<String>, project: Option<String>| {
        organization.is_none_or(|owner| owner == organization_id)
            && project.is_none_or(|owner| owner == project_id)
    };
    let dataset_owner = sqlx::query_as::<_, (Option<String>, Option<String>)>(
        r#"SELECT "organizationId","projectId" FROM scarlett_datasets WHERE id=$1 FOR UPDATE"#,
    )
    .bind(dataset_id)
    .fetch_optional(&mut *transaction)
    .await?;
    if !dataset_owner.is_some_and(|(organization, project)| owns(organization, project)) {
        transaction.rollback().await?;
        return Ok(ReviewMutation::Missing);
    }
    let experiment_owner = sqlx::query_as::<_, (Option<String>, Option<String>)>(
        r#"SELECT "organizationId","projectId" FROM scarlett_experiments WHERE id=$1 AND "datasetId"=$2 FOR UPDATE"#,
    )
    .bind(experiment_id)
    .bind(dataset_id)
    .fetch_optional(&mut *transaction)
    .await?;
    if !experiment_owner.is_some_and(|(organization, project)| owns(organization, project)) {
        transaction.rollback().await?;
        return Ok(ReviewMutation::Missing);
    }
    let managed = sqlx::query_scalar::<_, bool>(
        r#"SELECT EXISTS(
        SELECT 1 FROM scarlett_dataset_run_jobs job JOIN scarlett_experiment_results result
          ON result."experimentId"=job."experimentId" AND result."itemId"=job."itemId"
        JOIN scarlett_experiments e ON e.id=result."experimentId"
        WHERE job."datasetId"=$1 AND job."experimentId"=$2 AND result.id=$3
          AND (result."organizationId" IS NULL OR result."organizationId"=$4)
          AND (result."projectId" IS NULL OR result."projectId"=$5)
          AND (e."organizationId" IS NULL OR e."organizationId"=$4)
          AND (e."projectId" IS NULL OR e."projectId"=$5)
    )"#,
    )
    .bind(dataset_id)
    .bind(experiment_id)
    .bind(result_id)
    .bind(organization_id)
    .bind(project_id)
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
              AND (r."organizationId" IS NULL OR r."organizationId"=$4)
              AND (r."projectId" IS NULL OR r."projectId"=$5)
              AND (e."organizationId" IS NULL OR e."organizationId"=$4)
              AND (e."projectId" IS NULL OR e."projectId"=$5)
        )
        UPDATE scarlett_experiment_results r SET
            status=CASE WHEN $11 THEN NULL WHEN $9 THEN $6 ELSE r.status END,
            tags=CASE WHEN owned.purged THEN NULL ELSE COALESCE($7,r.tags) END,
            comment=CASE WHEN owned.purged THEN NULL WHEN $10 THEN $8 ELSE r.comment END
        FROM owned WHERE r.id=owned.id AND NOT owned.managed
        RETURNING {projection}"#,
    );
    let result = sqlx::query_scalar::<_, Value>(&query)
        .bind(result_id)
        .bind(experiment_id)
        .bind(dataset_id)
        .bind(organization_id)
        .bind(project_id)
        .bind(patch.get("status").and_then(Value::as_str))
        .bind(patch.get("tags").map(Json))
        .bind(patch.get("comment").and_then(Value::as_str))
        .bind(patch.get("status").is_some())
        .bind(patch.get("comment").is_some())
        .bind(patch.get("status").is_some_and(Value::is_null))
        .bind(patch.get("status").and_then(Value::as_str))
        .bind(patch.get("tags").map(Json))
        .bind(patch.get("comment").and_then(Value::as_str))
        .bind(patch.get("status").is_some())
        .bind(patch.get("comment").is_some())
        .fetch_optional(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(result.map_or(ReviewMutation::Missing, ReviewMutation::Updated))
}
