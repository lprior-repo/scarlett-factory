use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use scarlett_core::daily::{GoalFlow, Measure};
use sqlx::PgPool;

const FLOW: &str = "WITH cards AS MATERIALIZED (
    SELECT b.id,b.work_item_id,b.metadata->>'objectiveId' AS objective,b.metadata->>'flowItem' AS kind,
           times.started,landing.finished
    FROM public.factory_board_items b
    CROSS JOIN LATERAL (
        SELECT min(scarlett.try_timestamptz(s->>'enteredAt')) FILTER (WHERE s->>'stage'='contract') AS started
        FROM jsonb_array_elements(CASE WHEN jsonb_typeof(b.stage_history)='array' THEN b.stage_history ELSE '[]'::jsonb END) s
    ) times
    CROSS JOIN LATERAL (
        SELECT min(l.landed_at) AS finished FROM public.factory_work_item_landings l
        WHERE l.org_id=b.org_id AND l.factory_project_id=b.factory_project_id AND l.work_item_id=b.work_item_id
    ) landing
    WHERE b.org_id=$1 AND b.factory_project_id=$2 AND b.metadata->>'objectiveId'=ANY($6::text[])
      AND NOT EXISTS (SELECT 1 FROM public.factory_board_item_tombstones t WHERE t.org_id=b.org_id
        AND t.factory_project_id=b.factory_project_id AND t.id=b.id AND t.deleted_at < $5)
), fast AS (
    SELECT goal.objective, (SELECT count(*)=4 AND bool_and(coalesce(recent.finished-recent.started BETWEEN interval '0' AND interval '24 hours',false))
        FROM (SELECT picked.started,picked.finished FROM (
            SELECT DISTINCT ON (work_item_id) work_item_id,started,finished FROM cards c
            WHERE c.objective=goal.objective AND finished < $5
            ORDER BY work_item_id,started NULLS LAST,id
        ) picked ORDER BY picked.finished DESC,picked.work_item_id LIMIT 4) recent) AS consistently_fast
    FROM (SELECT DISTINCT objective FROM cards WHERE finished >= $4 AND finished < $5) goal
), merged AS (
    SELECT objective, finished >= $4 AS current, count(*)::float8 AS merged,
           count(*) FILTER (WHERE kind='feature')::float8 AS features,
           count(*) FILTER (WHERE kind='defect')::float8 AS defects,
           count(*) FILTER (WHERE kind='risk')::float8 AS risks,
           count(*) FILTER (WHERE kind='debt')::float8 AS debt,
           count(*) FILTER (WHERE kind='improvement')::float8 AS improvements,
           percentile_cont(0.5) WITHIN GROUP (ORDER BY extract(epoch FROM finished-started)::float8*1000)
             FILTER (WHERE started <= finished) AS median
    FROM (SELECT DISTINCT ON (objective, work_item_id) objective,kind,started,finished
          FROM cards WHERE finished >= $3 AND finished < $5
          ORDER BY objective,work_item_id,started NULLS LAST,id) landed GROUP BY 1,2
), spending AS (
    SELECT linked.objective,e.at >= $4 AS current,
           CASE WHEN count(e.cost_usd)=count(*) THEN sum(e.cost_usd)::float8 END AS spend,
           count(*)::float8 AS finished
    FROM scarlett.event e
    JOIN LATERAL (SELECT c.objective FROM cards c WHERE c.id::text=e.work_item_id
        OR c.work_item_id=e.work_item_id ORDER BY (c.id::text=e.work_item_id) DESC,c.id LIMIT 1) linked ON true
    WHERE e.org_id=$1 AND e.factory_project_id=$2 AND e.kind='run_end' AND e.at >= $3 AND e.at < $5
    GROUP BY 1,2
)
SELECT coalesce(m.objective,s.objective) AS objective, coalesce(m.current,s.current) AS current,
       coalesce(m.merged,0) AS merged,m.features,m.defects,m.risks,m.debt,m.improvements,m.median,s.spend,
       coalesce(s.finished,0) AS runs, coalesce(f.consistently_fast,false) AS consistently_fast
FROM merged m FULL JOIN spending s USING (objective,current)
LEFT JOIN fast f ON f.objective=coalesce(m.objective,s.objective) AND coalesce(m.current,s.current)";

#[derive(sqlx::FromRow,Default)]
struct Row {
    objective: String,
    current: bool,
    merged: f64,
    features: Option<f64>,
    defects: Option<f64>,
    risks: Option<f64>,
    debt: Option<f64>,
    improvements: Option<f64>,
    median: Option<f64>,
    consistently_fast: bool,
    spend: Option<f64>,
    runs: f64,
}

pub(super) async fn report(
    pool: &PgPool, org: &str, project: &str, from: DateTime<Utc>, split: DateTime<Utc>, to: DateTime<Utc>, ids: &[&str],
) -> Result<BTreeMap<String, GoalFlow>, sqlx::Error> {
    if ids.is_empty() { return Ok(BTreeMap::new()); }
    let rows: Vec<Row> = sqlx::query_as(FLOW).bind(org).bind(project).bind(from).bind(split).bind(to)
        .bind(ids).fetch_all(pool).await?;
    let mut reports = BTreeMap::new();
    for id in ids {
        let blank = Row::default();
        let [old, new] = [false,true].map(|current| rows.iter()
            .find(|r| r.objective == *id && r.current == current).map_or(&blank, |row| row));
        let measure = |f: fn(&Row)->Option<f64>| Measure::of(&[f(old),f(new)]);
        let mix = |f: fn(&Row)->Option<f64>| Measure::of(&[f(old).or(Some(0.0)),f(new).or(Some(0.0))]);
        reports.insert((*id).to_owned(), GoalFlow {
            merged: measure(|r| Some(r.merged)), features: mix(|r| r.features), defects: mix(|r| r.defects),
            risks: mix(|r| r.risks), debt: mix(|r| r.debt), improvements: mix(|r| r.improvements),
            median_ms: measure(|r| r.median), consistently_fast: new.consistently_fast,
            spend_usd: measure(|r| r.spend), completed_runs: measure(|r| Some(r.runs)),
        });
    }
    Ok(reports)
}
