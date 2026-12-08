# Rows for the session-reads shapes the native read does not model yet. Usage: . sql/session-reads-unmodeled-fixtures.sh; session_reads_unmodeled_fixtures_sql | psql ...
session_reads_unmodeled_fixtures_sql() {
  sed "s|\${SCARLETT_PARITY_DB:-scarlett_rust_parity}|${SCARLETT_PARITY_DB:-scarlett_rust_parity}|g" <<'SQL'
-- Disposable fixtures: the list-query shapes (limit, orderBy, include, filter) and data shapes
-- (null createdAtZ, roles other than user/assistant, millisecond ties, non-canonical content,
-- empty resource) that the native session read sends to the original.
BEGIN;
DO $$
BEGIN
  IF current_database() <> '${SCARLETT_PARITY_DB:-scarlett_rust_parity}' THEN
    RAISE EXCEPTION 'use the disposable Scarlett parity database';
  END IF;
END $$;

DELETE FROM mastra_messages WHERE thread_id IN ('scarlett-parity-unmodeled', 'scarlett-parity-unmodeled-empty');
DELETE FROM mastra_threads WHERE id IN ('scarlett-parity-unmodeled', 'scarlett-parity-unmodeled-empty');

INSERT INTO mastra_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt") VALUES
  ('scarlett-parity-unmodeled', 'local', 'Unmodeled shapes', '{}', '2026-02-01 00:00:00+00', '2026-02-01 00:00:10+00'),
  ('scarlett-parity-unmodeled-empty', '', 'Empty resource', '{}', '2026-02-01 00:00:00+00', '2026-02-01 00:00:00+00');

INSERT INTO mastra_messages (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId") VALUES
  ('scarlett-unmodeled-01', 'scarlett-parity-unmodeled',
   '{"format":2,"parts":[{"type":"text","text":"Canonical user one"}]}', 'user', 'text',
   '2026-02-01 00:00:01+00', '2026-02-01 00:00:01+00', 'local'),
  ('scarlett-unmodeled-02', 'scarlett-parity-unmodeled',
   '{"format":2,"parts":[{"type":"text","text":"Canonical assistant two"}]}', 'assistant', 'text',
   '2026-02-01 00:00:02+00', '2026-02-01 00:00:02+00', 'local'),
  ('scarlett-unmodeled-03', 'scarlett-parity-unmodeled',
   '{"format":2,"parts":[{"type":"text","text":"Metadata lane a"}],"metadata":{"lane":"a"}}', 'user', 'text',
   '2026-02-01 00:00:03+00', '2026-02-01 00:00:03+00', 'local'),
  ('scarlett-unmodeled-04', 'scarlett-parity-unmodeled',
   '{"format":2,"parts":[{"type":"text","text":"Tool role four"}]}', 'tool', 'text',
   '2026-02-01 00:00:04+00', '2026-02-01 00:00:04+00', 'local'),
  ('scarlett-unmodeled-05', 'scarlett-parity-unmodeled',
   '{"format":2,"parts":[{"type":"text","text":"Null createdAtZ five"}]}', 'user', 'text',
   '2026-02-01 00:00:05+00', NULL, 'local'),
  ('scarlett-unmodeled-06b', 'scarlett-parity-unmodeled',
   '{"format":2,"parts":[{"type":"text","text":"Tie six b"}]}', 'user', 'text',
   '2026-02-01 00:00:06+00', '2026-02-01 00:00:06.000+00', 'local'),
  ('scarlett-unmodeled-06a', 'scarlett-parity-unmodeled',
   '{"format":2,"parts":[{"type":"text","text":"Tie six a"}]}', 'assistant', 'text',
   '2026-02-01 00:00:06+00', '2026-02-01 00:00:06.000+00', 'local'),
  ('scarlett-unmodeled-07', 'scarlett-parity-unmodeled',
   '{"format":1,"parts":[{"type":"text","text":"Format one seven"}]}', 'user', 'text',
   '2026-02-01 00:00:07+00', '2026-02-01 00:00:07+00', 'local'),
  ('scarlett-unmodeled-08', 'scarlett-parity-unmodeled',
   '{"format":2,"parts":[{"type":"text","text":"Sub-millisecond eight"}]}', 'user', 'text',
   '2026-02-01 00:00:08.000500+00', '2026-02-01 00:00:08.000500+00', 'local'),
  ('scarlett-unmodeled-09', 'scarlett-parity-unmodeled',
   '{"format":2,"parts":[{"type":"text","text":"Last nine"}]}', 'assistant', 'text',
   '2026-02-01 00:00:09+00', '2026-02-01 00:00:09+00', 'local');
COMMIT;
SQL
}
