pub const SQL: &str = r#"-- Synthetic read-only transcript history for the guarded Rust browser runner.
BEGIN;
DO $$
BEGIN
  IF current_database() <> 'scarlett_test' THEN
    RAISE EXCEPTION 'use the disposable Scarlett test database';
  END IF;
END $$;

INSERT INTO scarlett_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt") VALUES
  ('scarlett-fixture-transcript', 'local', 'Transcript fixture', '{}', '2026-02-01 00:00:00+00', '2026-02-01 00:02:00+00'),
  ('scarlett-fixture-empty-thread', 'local', 'Empty transcript fixture', '{}', '2026-02-01 00:00:00+00', '2026-02-01 00:00:00+00');

-- Set both timestamp columns; the timezone-aware one otherwise defaults to NOW().
INSERT INTO scarlett_messages (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId")
SELECT 'scarlett-fixture-message-' || n, 'scarlett-fixture-transcript',
       json_build_object('format', 2, 'parts', json_build_array(json_build_object(
           'type', 'text', 'text', 'Transcript fixture ' || lpad(n::text, 3, '0')
       )))::text,
       CASE WHEN n % 2 = 1 THEN 'user' ELSE 'assistant' END, 'text',
       '2026-02-01 00:00:00+00'::timestamptz + n * interval '1 second',
       '2026-02-01 00:00:00+00'::timestamptz + n * interval '1 second', 'local'
FROM generate_series(1, 102) AS n;
COMMIT;
"#;
