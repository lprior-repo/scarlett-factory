mod incremental;

use std::collections::BTreeMap;

use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::{ApiRunError, Scope, load_in};

pub const PAGE_LIMIT: i64 = 128;
const CACHE_LIMIT: usize = 128;

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Cursor(pub String, pub String, pub Uuid);

pub struct Pass {
    pub scanned: usize,
    pub projected: usize,
    pub replayed_records: usize,
    pub complete: bool,
    pub cached_runs: usize,
    pub next: Option<Cursor>,
}

#[derive(Default)]
pub struct Projector {
    cache: BTreeMap<Cursor, incremental::Cache>,
}

pub async fn pass(pool: &PgPool, after: Option<&Cursor>) -> Result<Pass, ApiRunError> {
    Projector::default().pass(pool, after).await
}

impl Projector {
    pub async fn pass(&mut self, pool: &PgPool, after: Option<&Cursor>) -> Result<Pass, ApiRunError> {
        let rows = sqlx::query(
            "SELECT m.org, m.project_id, m.run_id FROM public.scarlett_api_runs m \
             JOIN flow.run r ON r.run_id = m.run_id AND r.project_id = m.project_id \
             WHERE ($1::text IS NULL OR (m.org, m.project_id, m.run_id) > ($1, $2, $3)) \
             ORDER BY m.org, m.project_id, m.run_id LIMIT $4",
        ).bind(after.map(|cursor| cursor.0.as_str()))
         .bind(after.map(|cursor| cursor.1.as_str())).bind(after.map(|cursor| cursor.2))
         .bind(PAGE_LIMIT).fetch_all(pool).await?;
        let complete = rows.len() < PAGE_LIMIT as usize;
        let mut result = Pass { scanned: rows.len(), projected: 0, replayed_records: 0, complete, cached_runs: 0, next: None };
        for row in rows {
            let cursor = Cursor(row.try_get("org")?, row.try_get("project_id")?, row.try_get("run_id")?);
            let (projected, count) = self.project(pool, &cursor).await?;
            result.projected += usize::from(projected);
            result.replayed_records = result.replayed_records.checked_add(count).ok_or_else(|| super::invalid("projection count overflow"))?;
            result.next = Some(cursor);
        }
        result.cached_runs = self.cache.len();
        Ok(result)
    }

    async fn project(&mut self, pool: &PgPool, cursor: &Cursor) -> Result<(bool, usize), ApiRunError> {
        let scope = Scope::new(&cursor.0, &cursor.1)?;
        let mut tx = pool.begin().await?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ").execute(&mut *tx).await?;
        let row = sqlx::query(
            "SELECT r.execution, r.next_seq, r.status, v.execution AS view_execution, v.next_seq AS view_seq \
             FROM flow.run r LEFT JOIN public.scarlett_run_stage_views v \
             ON v.org = $1 AND v.project_id = $2 AND v.run_id = r.run_id \
             WHERE r.project_id = $2 AND r.run_id = $3",
        ).bind(scope.org()).bind(scope.project()).bind(cursor.2).fetch_optional(&mut *tx).await?;
        let Some(row) = row else { self.cache.remove(cursor); return Ok((false, 0)); };
        let execution: i32 = row.try_get("execution")?;
        let seq: i64 = row.try_get("next_seq")?;
        if row.try_get::<Option<i32>, _>("view_execution")? == Some(execution)
            && row.try_get::<Option<i64>, _>("view_seq")? == Some(seq) {
            let status: String = row.try_get("status")?;
            tx.commit().await?;
            if matches!(status.as_str(), "success" | "failed" | "cancelled" | "halted") {
                self.cache.remove(cursor);
            }
            return Ok((false, 0));
        }
        let folded = incremental::fold(&mut tx, &scope, cursor.2, execution, seq, self.cache.get(cursor)).await?;
        let projection = if execution == 0 { folded.projection } else {
            let Some((loaded, _)) = load_in(&mut tx, &scope, cursor.2, false).await? else { return Ok((false, 0)); };
            loaded.projection
        };
        let stages = serde_json::to_value(&projection.stages).map_err(|error| ApiRunError::Database(error.to_string()))?;
        sqlx::query(
            "INSERT INTO public.scarlett_run_stage_views (org, project_id, run_id, execution, next_seq, stages, last_event_at) \
             VALUES ($1,$2,$3,$4,$5,$6,$7) ON CONFLICT (org, project_id, run_id) DO UPDATE \
             SET execution = EXCLUDED.execution, next_seq = EXCLUDED.next_seq, stages = EXCLUDED.stages, last_event_at = EXCLUDED.last_event_at \
             WHERE (scarlett_run_stage_views.execution, scarlett_run_stage_views.next_seq) <= (EXCLUDED.execution, EXCLUDED.next_seq)",
        ).bind(scope.org()).bind(scope.project()).bind(cursor.2).bind(execution).bind(seq)
         .bind(stages).bind(projection.last_event_at).execute(&mut *tx).await?;
        tx.commit().await?;
        if folded.complete { self.cache.remove(cursor); }
        else {
            if self.cache.len() >= CACHE_LIMIT && !self.cache.contains_key(cursor) {
                if let Some(key) = self.cache.keys().next().cloned() { self.cache.remove(&key); }
            }
            self.cache.insert(cursor.clone(), folded.cache);
        }
        Ok((true, folded.count))
    }
}
