WITH landed AS MATERIALIZED (
    SELECT DISTINCT ON (work_item_id) work_item_id, landed_at, planned, starting_tier,
           CASE landing_tier WHEN 'base' THEN 'cheap' WHEN 'exploring' THEN 'mid'
               WHEN 'escalated' THEN 'smart' ELSE landing_tier END AS landing_tier
    FROM public.factory_work_item_landings WHERE org_id=$1 AND factory_project_id=$2 AND landed_at < $4
    ORDER BY work_item_id,landed_at,run_id
), cards AS MATERIALIZED (
    SELECT b.id,b.work_item_id,coalesce(b.board,'work') AS lane,b.created_at,
           b.metadata->>'objectiveId' AS objective,b.metadata->>'flowItem' AS kind,
           b.metadata->>'planType' AS plan,b.parent_board_item_id,
           CASE WHEN b.metadata->>'reviewVerdict'='approve' THEN scarlett.try_timestamptz(b.metadata->>'reviewedAt') END AS reviewed,
           coalesce(b.accepted_at,history.planned) AS planned_at,history.started,history.phase,history.implemented,
           l.landed_at, l.planned AS was_planned
    FROM public.factory_board_items b LEFT JOIN landed l ON l.work_item_id=b.work_item_id
    CROSS JOIN LATERAL (
        SELECT min(at) FILTER (WHERE phase='planning') AS planned,
               min(at) FILTER (WHERE phase='contract') AS started,
               min(at) FILTER (WHERE phase IN ('execute','implementation','implement')) AS implemented,
               (array_agg(phase ORDER BY at DESC,n DESC) FILTER (WHERE phase IS NOT NULL))[1] AS phase
        FROM (SELECT s->>'stage' AS phase,scarlett.try_timestamptz(s->>'enteredAt') AS at,n
              FROM jsonb_array_elements(CASE WHEN jsonb_typeof(b.stage_history)='array' THEN b.stage_history ELSE '[]'::jsonb END)
              WITH ORDINALITY AS history(s,n)) stages WHERE at < $4
    ) history
    WHERE b.org_id=$1 AND b.factory_project_id=$2 AND b.created_at < $4
      AND NOT EXISTS (SELECT 1 FROM public.factory_board_item_tombstones t WHERE t.org_id=$1
          AND t.factory_project_id=$2 AND t.id=b.id AND t.deleted_at < $4)
), finished AS MATERIALIZED (
    SELECT l.work_item_id,l.landed_at,l.starting_tier,l.landing_tier,b.id,b.objective,
           coalesce(b.kind,'unclassified') AS kind,
           coalesce(CASE l.planned WHEN true THEN 'planned' WHEN false THEN 'unplanned' END,b.plan,'unknown') AS plan,
           CASE WHEN b.started <= l.landed_at THEN b.started END AS started,
           CASE WHEN b.created_at <= l.landed_at THEN b.created_at END AS requested
    FROM landed l LEFT JOIN cards b USING (work_item_id) WHERE l.landed_at >= $3
), activity AS (
    SELECT f.work_item_id,tstzrange(greatest(s.at,f.started),least(e.at,f.landed_at),'[)') AS span
    FROM finished f JOIN scarlett.event s ON s.org_id=$1 AND s.factory_project_id=$2 AND s.kind='run_start'
        AND s.work_item_id IN (f.id::text,f.work_item_id) AND s.at < f.landed_at
    CROSS JOIN LATERAL (SELECT e.at FROM scarlett.event e WHERE e.org_id=$1 AND e.factory_project_id=$2
        AND e.kind='run_end' AND e.run_id=s.run_id AND e.at>=s.at AND e.outcome IN ('complete','error')
        ORDER BY e.at,e.id LIMIT 1) e WHERE f.started IS NOT NULL AND e.at>f.started
    UNION ALL
    SELECT f.work_item_id,tstzrange(greatest(g.started_at,f.started),least(g.finished_at,f.landed_at),'[)')
    FROM finished f JOIN factory_delivery_gates g ON g.org_id=$1 AND g.factory_project_id=$2
        AND g.card_id=f.id AND g.started_at<f.landed_at AND g.finished_at>f.started WHERE f.started IS NOT NULL
), active AS (
    SELECT work_item_id,sum(extract(epoch FROM upper(span)-lower(span))) AS seconds
    FROM (SELECT work_item_id,unnest(range_agg(span)) AS span FROM activity GROUP BY work_item_id) merged GROUP BY work_item_id
), velocity AS (
    SELECT kind AS class,count(*) AS count FROM finished GROUP BY kind
), plans AS (
    SELECT plan AS class,count(*) AS count FROM finished GROUP BY plan
), tiers AS (
    SELECT f.starting_tier AS tier,count(*) AS finished,count(*) FILTER (WHERE
      array_position(ARRAY['cheap','mid','smart'],f.landing_tier)>array_position(ARRAY['cheap','mid','smart'],f.starting_tier)
      OR EXISTS (SELECT 1 FROM factory_station_escalations e WHERE e.org_id=$1 AND e.project_id=$2
        AND e.work_item_id IN (f.id::text,f.work_item_id) AND e.created_at<=f.landed_at)
      OR EXISTS (SELECT 1 FROM scarlett.event e WHERE e.org_id=$1 AND e.factory_project_id=$2
        AND e.work_item_id IN (f.id::text,f.work_item_id) AND e.at<=f.landed_at AND e.kind='run_start'
        AND e.role IN ('work','build','implementation') AND array_position(ARRAY['cheap','mid','smart'],
        CASE e.detail->>'tier' WHEN 'base' THEN 'cheap' WHEN 'exploring' THEN 'mid' WHEN 'escalated' THEN 'smart'
             ELSE e.detail->>'tier' END)>array_position(ARRAY['cheap','mid','smart'],f.starting_tier))) AS escalated
    FROM finished f WHERE f.starting_tier IN ('cheap','mid','smart') GROUP BY f.starting_tier
), stations AS (
    SELECT lane,phase,count(*) AS load FROM cards WHERE started IS NOT NULL AND landed_at IS NULL
        AND phase NOT IN ('canceled','cancelled') GROUP BY lane,phase
), goal_counts AS (
    SELECT objective,kind AS class,count(*) AS count FROM finished WHERE objective IS NOT NULL GROUP BY objective,kind
), goals AS (
    SELECT objective,jsonb_agg(jsonb_build_object('class',class,'count',count) ORDER BY class) AS classes
    FROM goal_counts GROUP BY objective
), recent AS (
    SELECT b.id,b.work_item_id,b.lane,b.planned_at,b.started,b.implemented,b.reviewed,b.landed_at
    FROM cards b WHERE b.started IS NOT NULL OR b.landed_at IS NOT NULL OR b.planned_at IS NOT NULL
    ORDER BY coalesce(b.landed_at,b.started,b.planned_at) DESC,b.id LIMIT 100
), milestones AS (
    SELECT b.work_item_id AS item,b.lane,CASE WHEN b.planned_at<$4 THEN b.planned_at END AS planned,
           b.started AS contract,coalesce(e.implementation,b.implemented) AS implementation,
           least(e.gate,g.passed) AS gate,CASE WHEN b.reviewed<$4 THEN b.reviewed END AS review,
           b.landed_at AS merged,o.checked AS outcome
    FROM recent b CROSS JOIN LATERAL (
        SELECT min(at) FILTER (WHERE kind='run_start' AND role IN ('work','implementation','build')
               AND at>=coalesce(b.implemented,b.started)) AS implementation,
               min(at) FILTER (WHERE kind='run_end' AND role='gate' AND outcome='complete') AS gate
        FROM scarlett.event WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id IN (b.work_item_id,b.id::text) AND at<$4
    ) e CROSS JOIN LATERAL (
        SELECT min(finished_at) AS passed FROM factory_delivery_gates WHERE org_id=$1 AND factory_project_id=$2
          AND card_id=b.id AND passed AND finished_at<$4
    ) g CROSS JOIN LATERAL (
        SELECT min(updated_at) AS checked FROM scarlett_post_merge_checks WHERE org_id=$1 AND project_id=$2
          AND work_item_id IN (b.work_item_id,b.id::text) AND status IN ('passed','failed')
          AND updated_at>=b.landed_at AND updated_at<$4
    ) o
)
SELECT jsonb_build_object(
    'merged',count(*),'timedMerges',count(f.started),
    'medianMs',percentile_cont(0.5) WITHIN GROUP (ORDER BY extract(epoch FROM f.landed_at-f.started)::float8*1000),
    'p85Ms',percentile_cont(0.85) WITHIN GROUP (ORDER BY extract(epoch FROM f.landed_at-f.started)::float8*1000),
    'leadMedianMs',percentile_cont(0.5) WITHIN GROUP (ORDER BY extract(epoch FROM f.landed_at-f.requested)::float8*1000),
    'efficiencyPercent',100.0*sum(coalesce(a.seconds,0)) FILTER (WHERE f.started IS NOT NULL)/nullif(sum(extract(epoch FROM f.landed_at-f.started)),0),
    'velocity',coalesce((SELECT jsonb_agg(v ORDER BY class) FROM velocity v),'[]'),
    'planDistribution',coalesce((SELECT jsonb_agg(p ORDER BY class) FROM plans p),'[]'),
    'plannedMergesLast31Days',(SELECT count(*) FROM landed WHERE planned AND landed_at >= $4 - interval '31 days'),
    'escapedDefects',(SELECT count(*) FROM cards d JOIN cards origin ON origin.id::text=d.parent_board_item_id
        WHERE d.kind='defect' AND origin.landed_at >= $4 - interval '14 days' AND origin.landed_at <= d.created_at),
    'escalationByTier',coalesce((SELECT jsonb_agg(t ORDER BY tier) FROM tiers t),'[]'),
    'stations',coalesce((SELECT jsonb_agg(s ORDER BY lane,phase) FROM stations s),'[]'),
    'milestones',coalesce((SELECT jsonb_agg(m ORDER BY coalesce(merged,contract,planned) DESC,item) FROM milestones m),'[]')
),coalesce((SELECT jsonb_object_agg(objective,classes) FROM goals),'{}'),
  coalesce((SELECT jsonb_object_agg(objective,n) FROM (SELECT objective,count(*) AS n FROM cards
     WHERE was_planned AND landed_at >= $4 - interval '31 days' AND objective IS NOT NULL GROUP BY objective) totals),'{}')
FROM finished f LEFT JOIN active a USING (work_item_id)
