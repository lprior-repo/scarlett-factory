use sqlx::{Postgres, Transaction};

pub async fn lock_workflow_run(
    tx: &mut Transaction<'_, Postgres>,
    workflow_name: &str,
    run_id: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended(\
            jsonb_build_array('scarlett:workflow-run'::text, $1::text, $2::text)::text, 0))",
    )
    .bind(workflow_name)
    .bind(run_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}
