use super::Lab;
use std::error::Error;

const PROJECTS_SCHEMA: &str = include_str!("../../../../../../migrations/whole-schema-projects-runs.sql");

#[tokio::test]
async fn partial_project_table_gets_available_timestamp_default() -> Result<(), Box<dyn Error>> {
    let Some(lab) = Lab::empty("project_time").await? else { return Ok(()); };
    sqlx::raw_sql("CREATE TABLE projects (id uuid NOT NULL PRIMARY KEY, org_id text NOT NULL, updated_at timestamptz NOT NULL)")
        .execute(&lab.pool).await?;
    sqlx::raw_sql(PROJECTS_SCHEMA).execute(&lab.pool).await?;
    let timestamp: bool = sqlx::query_scalar(
        "INSERT INTO projects (id, org_id) VALUES ('00000000-0000-4000-8000-000000000001', 'org') RETURNING updated_at IS NOT NULL",
    ).fetch_one(&lab.pool).await?;
    assert!(timestamp);
    lab.finish().await
}

#[tokio::test]
async fn alternate_project_primary_key_still_requires_unique_ids() -> Result<(), Box<dyn Error>> {
    let Some(lab) = Lab::empty("project_id").await? else { return Ok(()); };
    sqlx::raw_sql("CREATE TABLE projects (id uuid NOT NULL, org_id text PRIMARY KEY, updated_at timestamptz NOT NULL DEFAULT now())")
        .execute(&lab.pool).await?;
    sqlx::raw_sql(PROJECTS_SCHEMA).execute(&lab.pool).await?;
    sqlx::raw_sql(PROJECTS_SCHEMA).execute(&lab.pool).await?;
    sqlx::query("INSERT INTO projects (id, org_id) VALUES ('00000000-0000-4000-8000-000000000001', 'first')")
        .execute(&lab.pool).await?;
    let duplicate = sqlx::query("INSERT INTO projects (id, org_id) VALUES ('00000000-0000-4000-8000-000000000001', 'second')")
        .execute(&lab.pool).await;
    assert!(duplicate.is_err());
    lab.finish().await
}
