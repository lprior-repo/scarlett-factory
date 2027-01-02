use scarlett_schedules::{postgres::PostgresStore, *};
use sqlx::PgPool;

pub async fn setup(pool: &PgPool) -> Result<PostgresStore, sqlx::Error> {
    for sql in [
        include_str!("../../../../migrations/whole-schema-scarlett.sql"),
        "CREATE TABLE public.projects (id uuid PRIMARY KEY, org_id text, created_by text)",
        include_str!("../../../../migrations/0240-schedules-project-scope.sql"),
        include_str!("../../../../migrations/0564-schedule-user-owner.sql"),
        include_str!("../../../../migrations/0571-schedule-trigger-lifecycle.sql"),
    ] {
        sqlx::raw_sql(sql).execute(pool).await?;
    }
    Ok(PostgresStore::new(pool.clone()))
}

pub fn workflow_schedule(id: &str, project: uuid::Uuid, now: i64) -> Schedule {
    Schedule {
        id: id.to_owned(),
        org: "org".to_owned(),
        project,
        owner: Some("user".to_owned()),
        target: Target::Workflow(WorkflowTarget {
            workflow_id: "wf".to_owned(),
            input_data: None,
            initial_state: None,
            request_context: None,
            resource_id: None,
        }),
        timing: Timing::Cron("0 9 * * *".to_owned()),
        end_at: None,
        timezone: None,
        status: Status::Active,
        next_fire_at: now + 1000,
        last_fire_at: None,
        last_run_id: None,
        metadata: None,
        created_at: now,
        updated_at: now,
        claim_id: None,
        claimed_at: None,
    }
}
