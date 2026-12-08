# Verbatim SQL from transcript-fixtures.sql. Usage: . sql/transcript-fixtures.sh; transcript_fixtures_sql | psql ...
transcript_fixtures_sql() {
  sed "s|\${SCARLETT_PARITY_DB:-scarlett_rust_parity}|${SCARLETT_PARITY_DB:-scarlett_rust_parity}|g" <<'SQL'
-- Synthetic read-only transcript history for the guarded Rust browser runner.
BEGIN;
DO $$
BEGIN
  IF current_database() <> '${SCARLETT_PARITY_DB:-scarlett_rust_parity}' THEN
    RAISE EXCEPTION 'use the disposable Scarlett parity database';
  END IF;
END $$;

INSERT INTO mastra_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt") VALUES
  ('scarlett-parity-transcript', 'local', 'Transcript parity', '{}', '2026-02-01 00:00:00+00', '2026-02-01 00:02:00+00'),
  ('scarlett-parity-empty-thread', 'local', 'Empty transcript parity', '{}', '2026-02-01 00:00:00+00', '2026-02-01 00:00:00+00');

-- Set both timestamp columns; the timezone-aware one otherwise defaults to NOW().
INSERT INTO mastra_messages (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId")
SELECT 'scarlett-parity-message-' || n, 'scarlett-parity-transcript',
       json_build_object('format', 2, 'parts', json_build_array(json_build_object(
           'type', 'text', 'text', 'Transcript fixture ' || lpad(n::text, 3, '0')
       )))::text,
       CASE WHEN n % 2 = 1 THEN 'user' ELSE 'assistant' END, 'text',
       '2026-02-01 00:00:00+00'::timestamptz + n * interval '1 second',
       '2026-02-01 00:00:00+00'::timestamptz + n * interval '1 second', 'local'
FROM generate_series(1, 102) AS n;
COMMIT;
SQL
}
