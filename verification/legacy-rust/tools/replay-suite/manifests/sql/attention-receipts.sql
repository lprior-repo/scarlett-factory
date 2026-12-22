DELETE FROM factory_attention_receipts WHERE source_id LIKE 'd7000000-0000-4000-8000-%';
DELETE FROM factory_deferred_decisions WHERE idempotency_key LIKE 'parity-attention-%';

SELECT coalesce(jsonb_agg(to_jsonb(r) ORDER BY org, person, kind, source, occurrence), '[]'::jsonb)
FROM (
    SELECT org_id AS org, user_id AS person, kind, source_id AS source, occurrence, state,
           to_char(read_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS "readAt",
           to_char(archived_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS "archivedAt",
           to_char(updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS "updatedAt",
           to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS "createdAt"
    FROM factory_attention_receipts WHERE source_id LIKE 'd7000000-0000-4000-8000-%'
) AS r;
