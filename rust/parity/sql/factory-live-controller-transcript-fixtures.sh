factory_live_controller_transcript_fixtures_sql() {
  cat <<'SQL'
BEGIN;

INSERT INTO mastra_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt")
SELECT capture->'created'->>'threadId', capture->'created'->>'resourceId', '', '{}',
       z.first_at AT TIME ZONE 'UTC', z.last_at AT TIME ZONE 'UTC'
FROM (VALUES (:'capture'::json)) AS source(capture)
CROSS JOIN LATERAL (
  SELECT min((entry->>'createdAt')::timestamptz), max((entry->>'createdAt')::timestamptz)
  FROM json_array_elements(capture->'transcript'->'messages') AS messages(entry)
) AS z(first_at, last_at);

INSERT INTO mastra_messages (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId")
SELECT stored->>'id', stored->>'threadId', (stored->'content')::text,
       stored->>'role', stored->>'type', z.created_at AT TIME ZONE 'UTC', z.created_at,
       stored->>'resourceId'
FROM (VALUES (:'capture'::json)) AS source(capture)
CROSS JOIN LATERAL json_array_elements(capture->'storedRows') AS rows(stored)
JOIN LATERAL (
  SELECT (entry->>'createdAt')::timestamptz AS created_at
  FROM json_array_elements(capture->'transcript'->'messages') AS messages(entry)
  WHERE entry->>'id' = stored->>'id'
) AS z ON TRUE;

COMMIT;
SQL
}
