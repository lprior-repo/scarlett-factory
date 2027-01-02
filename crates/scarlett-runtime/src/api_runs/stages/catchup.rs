use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::{ApiRunError, Scope, load_in};

pub const PAGE_LIMIT: i64 = 128;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Cursor(pub String, pub String, pub Uuid);

pub struct Pass {
    pub scanned: usize,
    pub projected: usize,
    pub next: Option<Cursor>,
}

pub async fn pass(pool: &PgPool, after: Option<&Cursor>) -> Result<Pass, ApiRunError> {
    let rows = sqlx::query(
        "SELECT m.org, m.project_id, m.run_id FROM public.scarlett_api_runs m \
         JOIN flow.run r ON r.run_id = m.run_id AND r.project_id = m.project_id \
         WHERE ($1::text IS NULL OR (m.org, m.project_id, m.run_id) > ($1, $2, $3)) \
         ORDER BY m.org, m.project_id, m.run_id LIMIT $4",
    )
    .bind(after.map(|cursor| cursor.0.as_str()))
    .bind(after.map(|cursor| cursor.1.as_str()))
    .bind(after.map(|cursor| cursor.2))
    .bind(PAGE_LIMIT)
    .fetch_all(pool).await?;
    let mut result = Pass { scanned: rows.len(), projected: 0, next: None };
    for row in rows {
        let cursor = Cursor(row.try_get("org")?, row.try_get("project_id")?, row.try_get("run_id")?);
        if project(pool, &cursor).await? { result.projected += 1; }
        result.next = Some(cursor);
    }
    Ok(result)
}

async fn project(pool: &PgPool, cursor: &Cursor) -> Result<bool, ApiRunError> {
    let scope = Scope::new(&cursor.0, &cursor.1)?;
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ").execute(&mut *tx).await?;
    let row = sqlx::query(
        "SELECT r.execution, r.next_seq, v.execution AS view_execution, v.next_seq AS view_seq \
         FROM flow.run r LEFT JOIN public.scarlett_run_stage_views v \
         ON v.org = $1 AND v.project_id = $2 AND v.run_id = r.run_id \
         WHERE r.project_id = $2 AND r.run_id = $3",
    ).bind(scope.org()).bind(scope.project()).bind(cursor.2).fetch_optional(&mut *tx).await?;
    let Some(row) = row else { return Ok(false); };
    let execution: i32 = row.try_get("execution")?;
    let seq: i64 = row.try_get("next_seq")?;
    if row.try_get::<Option<i32>, _>("view_execution")? == Some(execution)
        && row.try_get::<Option<i64>, _>("view_seq")? == Some(seq) {
        tx.commit().await?;
        return Ok(false);
    }
    let Some((loaded, _)) = load_in(&mut tx, &scope, cursor.2, false).await? else { return Ok(false); };
    let stages = serde_json::to_value(&loaded.projection.stages)
        .map_err(|error| ApiRunError::Database(error.to_string()))?;
    sqlx::query(
        "INSERT INTO public.scarlett_run_stage_views (org, project_id, run_id, execution, next_seq, stages, last_event_at) \
         VALUES ($1,$2,$3,$4,$5,$6,$7) ON CONFLICT (org, project_id, run_id) DO UPDATE \
         SET execution = EXCLUDED.execution, next_seq = EXCLUDED.next_seq, stages = EXCLUDED.stages, last_event_at = EXCLUDED.last_event_at \
         WHERE (scarlett_run_stage_views.execution, scarlett_run_stage_views.next_seq) <= (EXCLUDED.execution, EXCLUDED.next_seq)",
    ).bind(scope.org()).bind(scope.project()).bind(cursor.2).bind(execution).bind(seq)
     .bind(stages).bind(loaded.projection.last_event_at).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(true)
}
