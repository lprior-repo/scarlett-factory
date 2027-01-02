use serde::Serialize;
use serde_json::Value;
use sqlx::{PgPool, Row};

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    pub id: i64,
    pub at: chrono::DateTime<chrono::Utc>,
    pub work_item_id: Option<String>,
    pub card_id: Option<String>,
    pub station: Option<String>,
    pub kind: String,
    pub tier: Option<String>,
    pub lane: Option<String>,
    pub model: Option<String>,
    pub failure_cause: Option<String>,
    pub gpu_cost: Option<Value>,
    pub tokens: Option<i64>,
    pub cost_usd: Option<f64>,
    pub detail: Value,
}

pub async fn list(pool: &PgPool, org: &str, project: &str, after: i64) -> Result<Vec<Event>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT e.id, e.at, e.work_item_id, e.card_id, COALESCE(e.phase, e.role) AS station, \
         e.kind, COALESCE(e.detail->>'tier', start.detail->>'tier') AS tier, \
         COALESCE(e.detail->>'lane', start.detail->>'lane', e.board) AS lane, \
         COALESCE(e.model, start.model) AS model, e.failure_class, \
         e.detail->'gpuCost' AS gpu_cost, e.tokens, e.cost_usd::float8 AS cost_usd, e.detail \
         FROM scarlett.event e LEFT JOIN LATERAL ( \
           SELECT s.detail, s.model FROM scarlett.event s \
           WHERE s.org_id = e.org_id AND s.factory_project_id = e.factory_project_id \
             AND s.run_id = e.run_id AND s.kind = 'run_start' AND s.id <= e.id \
           ORDER BY s.id DESC LIMIT 1 \
         ) start ON true \
         WHERE e.org_id = $1 AND e.factory_project_id = $2 AND e.id > $3 \
         ORDER BY e.id LIMIT 200",
    ).bind(org).bind(project).bind(after).fetch_all(pool).await?;
    rows.into_iter().map(|row| Ok(Event {
        id: row.try_get("id")?, at: row.try_get("at")?,
        work_item_id: row.try_get("work_item_id")?, card_id: row.try_get("card_id")?,
        station: row.try_get("station")?, kind: row.try_get("kind")?,
        tier: row.try_get("tier")?, lane: row.try_get("lane")?, model: row.try_get("model")?,
        failure_cause: row.try_get("failure_class")?, gpu_cost: row.try_get("gpu_cost")?,
        tokens: row.try_get("tokens")?, cost_usd: row.try_get("cost_usd")?, detail: row.try_get("detail")?,
    })).collect()
}
