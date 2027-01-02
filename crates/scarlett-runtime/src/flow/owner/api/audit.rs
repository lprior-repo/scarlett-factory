use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::api_runs::control::Actor;

pub async fn record_intervention(
    tx: &mut Transaction<'_, Postgres>,
    project: &str,
    run: Uuid,
    step: Option<&str>,
    kind: &str,
    actor: &Actor,
) -> Result<(), sqlx::Error> {
    let (identity, system) = match actor {
        Actor::User(name) => (name.clone(), false),
        Actor::Worker { run_id, .. } => (run_id.to_string(), true),
        Actor::System(name) => (name.clone(), true),
    };
    let result = sqlx::query(
        "INSERT INTO flow.intervention_audit (project_id, run_id, execution, step, kind, actor, system_actor)
         SELECT project_id, run_id, execution, $3, $4, $5, $6 FROM flow.run
         WHERE project_id = $1 AND run_id = $2",
    )
    .bind(project)
    .bind(run)
    .bind(step)
    .bind(kind)
    .bind(identity)
    .bind(system)
    .execute(&mut **tx)
    .await?;
    if result.rows_affected() != 1 {
        return Err(sqlx::Error::RowNotFound);
    }
    Ok(())
}
