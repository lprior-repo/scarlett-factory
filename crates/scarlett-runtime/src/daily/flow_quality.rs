use chrono::{DateTime, Utc};
use scarlett_core::daily::{FlowQuality, Measure};
use sqlx::PgPool;

const QUALITY: &str = "WITH attempts AS (
    SELECT coalesce(b.id::text,e.work_item_id) AS work_item_id,e.at,e.outcome,e.idem_key,
           coalesce(s.at,e.at) AS started FROM scarlett.event e
    LEFT JOIN LATERAL (SELECT id FROM factory_board_items WHERE org_id=$1 AND factory_project_id=$2
        AND work_item_id=e.work_item_id ORDER BY id LIMIT 1) b ON true
    LEFT JOIN LATERAL (SELECT at FROM scarlett.event WHERE org_id=$1 AND factory_project_id=$2
        AND run_id=e.run_id AND kind='run_start' AND at<=e.at ORDER BY at LIMIT 1) s ON true
    WHERE e.org_id=$1 AND e.factory_project_id=$2 AND e.at < $5 AND e.kind='run_end'
      AND e.role='gate' AND e.outcome IN ('complete','error') AND e.work_item_id IS NOT NULL
    UNION ALL
    SELECT card_id::text,finished_at,CASE WHEN passed THEN 'complete' ELSE 'error' END,token::text,started_at
    FROM factory_delivery_gates WHERE org_id=$1 AND factory_project_id=$2 AND finished_at<$5
), gate_results AS (
    SELECT DISTINCT ON (work_item_id) work_item_id,at,outcome FROM attempts ORDER BY work_item_id,started,at,idem_key
), landings AS (
    SELECT DISTINCT ON (work_item_id) work_item_id, landed_at, starting_tier,
           CASE landing_tier WHEN 'base' THEN 'cheap' WHEN 'exploring' THEN 'mid'
                             WHEN 'escalated' THEN 'smart' ELSE landing_tier END AS landing_tier
    FROM factory_work_item_landings WHERE org_id=$1 AND factory_project_id=$2 AND landed_at < $5
    ORDER BY work_item_id,landed_at,run_id
), days AS (SELECT $3::timestamptz AS lo, $4::timestamptz AS hi UNION ALL SELECT $4,$5)
SELECT (SELECT 100.0*avg(CASE WHEN g.outcome='complete' THEN 1 ELSE 0 END)::float8
        FROM gate_results g WHERE g.at >= d.lo AND g.at < d.hi),
       (SELECT 100.0*avg(CASE WHEN array_position(ARRAY['cheap','mid','smart'],l.landing_tier)
                            > array_position(ARRAY['cheap','mid','smart'],l.starting_tier)
              OR EXISTS (SELECT 1 FROM factory_station_escalations x WHERE x.org_id=$1 AND x.project_id=$2
                 AND x.created_at <= l.landed_at AND (x.work_item_id=l.work_item_id OR EXISTS (
                   SELECT 1 FROM factory_board_items b WHERE b.org_id=$1 AND b.factory_project_id=$2
                     AND b.work_item_id=l.work_item_id AND b.id::text=x.work_item_id)))
              OR EXISTS (SELECT 1 FROM scarlett.event e WHERE e.org_id=$1 AND e.factory_project_id=$2
                 AND e.kind='run_start' AND e.at <= l.landed_at
                 AND (e.work_item_id=l.work_item_id OR EXISTS (SELECT 1 FROM public.factory_board_items b
                     WHERE b.org_id=$1 AND b.factory_project_id=$2 AND b.work_item_id=l.work_item_id AND b.id::text=e.work_item_id))
                 AND e.role IN ('work','build','implementation')
                 AND array_position(ARRAY['cheap','mid','smart'],CASE e.detail->>'tier'
                      WHEN 'base' THEN 'cheap' WHEN 'exploring' THEN 'mid' WHEN 'escalated' THEN 'smart' ELSE e.detail->>'tier' END)
                     > array_position(ARRAY['cheap','mid','smart'],l.starting_tier)) THEN 1 ELSE 0 END)::float8
        FROM landings l WHERE l.landed_at >= d.lo AND l.landed_at < d.hi
          AND l.landing_tier IN ('cheap','mid','smart') AND l.starting_tier IN ('cheap','mid','smart'))
FROM days d ORDER BY d.lo";

pub(super) async fn report(pool: &PgPool, org: &str, project: &str, window: (DateTime<Utc>, DateTime<Utc>, DateTime<Utc>)) -> Result<FlowQuality, sqlx::Error> {
    let (prior, from, to) = window;
    let rows: Vec<(Option<f64>,Option<f64>)> = sqlx::query_as(QUALITY)
        .bind(org).bind(project).bind(prior).bind(from).bind(to).fetch_all(pool).await?;
    let cell = |index, f: fn(&(Option<f64>,Option<f64>)) -> Option<f64>| rows.get(index).and_then(f);
    Ok(FlowQuality { first_pass: Measure::of(&[cell(0,|x| x.0),cell(1,|x| x.0)]),
        escalation: Measure::of(&[cell(0,|x| x.1),cell(1,|x| x.1)]) })
}
