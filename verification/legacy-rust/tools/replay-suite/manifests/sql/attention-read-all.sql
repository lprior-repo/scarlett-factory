walk(if type == "string" and test("^[0-9]{4}-.*Z$") then
            . as $stamp |
            (first($windows[] | select(.start <= $stamp and $stamp <= .end) | .label) // $stamp)
        else . end)'
SELECT jsonb_build_object(
    'receipts', (
        SELECT coalesce(jsonb_agg(to_jsonb(r) ORDER BY project, org, person, kind, source, occurrence), '[]'::jsonb)
        FROM (
            SELECT factory_project_id AS project, org_id AS org, user_id AS person, kind, source_id AS source,
                   occurrence, state,
                   to_char(read_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS "readAt",
                   to_char(archived_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS "archivedAt",
                   to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS "createdAt",
                   to_char(updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS "updatedAt"
            FROM factory_attention_receipts
        ) AS r
    ),
    'decisions', (
        SELECT coalesce(jsonb_agg(to_jsonb(d) ORDER BY project, id), '[]'::jsonb)
        FROM (
            SELECT id, factory_project_id AS project, status, failure_occurrence AS "failureOccurrence",
                   to_char(updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS "updatedAt",
                   to_char(completed_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS "completedAt"
            FROM factory_deferred_decisions
        ) AS d
    )
);
