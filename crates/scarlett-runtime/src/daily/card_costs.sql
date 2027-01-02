WITH daily AS (
    SELECT work_item_id, sum(cost_usd) AS recorded_usd,
           count(*) FILTER (WHERE cost_usd IS NULL) AS unpriced_runs
    FROM scarlett.event
    WHERE org_id = $1 AND factory_project_id = $2 AND at >= $3 AND at < $4
      AND work_item_id IS NOT NULL AND kind = 'run_end'
    GROUP BY work_item_id
    ORDER BY recorded_usd DESC NULLS LAST, work_item_id
    LIMIT 100
)
SELECT daily.work_item_id, daily.recorded_usd::float8, daily.unpriced_runs,
       lifetime.recorded_usd::float8, lifetime.unpriced_runs
FROM daily
CROSS JOIN LATERAL (
    SELECT sum(event.cost_usd) AS recorded_usd,
           count(*) FILTER (WHERE event.cost_usd IS NULL) AS unpriced_runs
    FROM scarlett.event AS event
    WHERE event.org_id = $1 AND event.factory_project_id = $2
      AND event.work_item_id = daily.work_item_id AND event.at < $4
      AND event.kind = 'run_end'
) AS lifetime
ORDER BY daily.recorded_usd DESC NULLS LAST, daily.work_item_id
