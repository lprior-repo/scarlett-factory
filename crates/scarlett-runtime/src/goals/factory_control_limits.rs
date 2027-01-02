use sqlx::PgConnection;

const BASELINE_SAMPLES: i64 = 20;
const CONTROL_SIGMAS: f64 = 3.0;

#[derive(sqlx::FromRow)]
pub(super) struct Signal {
    pub id: i64,
    pub sampled_at: chrono::DateTime<chrono::Utc>,
    value: f64,
    count: i64,
    center: Option<f64>,
    deviation: Option<f64>,
}

impl Signal {
    pub(super) fn outside_limits(&self) -> Option<bool> {
        if self.count != BASELINE_SAMPLES { return None; }
        let center = self.center?;
        let width = self.deviation? * CONTROL_SIGMAS;
        (center.is_finite() && width.is_finite()).then(|| (self.value - center).abs() > width)
    }
}

pub(super) async fn latest(conn: &mut PgConnection, org: &str, project: &str, objective: &str, key: &str) -> sqlx::Result<Option<Signal>> {
    sqlx::query_as("WITH observed AS MATERIALIZED (
        SELECT id, value, sampled_at FROM public.factory_goal_outcome_samples
        WHERE org_id=$1 AND project_id=$2 AND objective_id=$3 AND key_result_id=$4
        ORDER BY sampled_at DESC,id DESC LIMIT $5 + 1
    ), baseline AS (
        SELECT count(*) AS count, avg(value) AS center, stddev_samp(value) AS deviation
        FROM (SELECT value FROM observed ORDER BY sampled_at DESC,id DESC OFFSET 1) prior
    )
    SELECT recent.id,recent.value,recent.sampled_at,baseline.count,baseline.center,baseline.deviation
    FROM (SELECT id,value,sampled_at FROM observed ORDER BY sampled_at DESC,id DESC LIMIT 1) recent CROSS JOIN baseline")
        .bind(org).bind(project).bind(objective).bind(key).bind(BASELINE_SAMPLES)
        .fetch_optional(conn).await
}
