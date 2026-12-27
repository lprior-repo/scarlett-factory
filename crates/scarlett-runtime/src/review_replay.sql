WITH events AS (
    SELECT id, kind, at, work_item_id, card_id, phase, actor, cost_usd, role, outcome
    FROM scarlett.event
    WHERE org_id = $1 AND factory_project_id = $2 AND at < $3
), published AS (
    SELECT work_item_id, min(at) AS at FROM events WHERE kind = 'publish' GROUP BY work_item_id
), reviews AS (
    SELECT DISTINCT ON (r.work_item_id) r.work_item_id, r.at, r.cost_usd
    FROM events r JOIN published p USING (work_item_id)
    WHERE r.kind = 'run_end' AND r.role = 'review' AND r.outcome = 'complete' AND r.at >= p.at
    ORDER BY r.work_item_id, r.at, r.id
), transitions AS (
    SELECT card_id, at, actor, phase, lead(at) OVER w AS next_at, lead(phase) OVER w AS next_phase,
           lead(actor) OVER w AS next_actor
    FROM events WHERE kind = 'stage_enter'
    WINDOW w AS (PARTITION BY card_id ORDER BY at, id)
)
SELECT count(*), count(r.cost_usd), sum(r.cost_usd)::float8,
       count(*) FILTER (WHERE EXISTS (
           SELECT 1 FROM transitions t WHERE t.card_id = r.work_item_id AND t.phase = 'pr-review'
               AND t.at <= r.at AND t.next_at >= r.at AND t.next_phase = 'execute'
               AND t.next_actor LIKE 'agent:%' AND NOT EXISTS (
                   SELECT 1 FROM events later WHERE later.work_item_id = r.work_item_id
                       AND later.kind = 'run_start' AND later.role = 'review'
                       AND later.at > r.at AND later.at < t.next_at
               )
       ))
FROM reviews r
