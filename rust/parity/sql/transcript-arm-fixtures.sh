# Verbatim SQL from transcript-arm-fixtures.sql. Usage: . sql/transcript-arm-fixtures.sh; transcript_arm_fixtures_sql | psql ...
# Load after transcript-fixtures.sql. Covers the transcript arms the native reader hands to the
# original: non-user/assistant roles, same-millisecond ties, null createdAtZ, non-v2 or multi-part
# content, an empty resource, a thread owned by another resource, a missing thread, and an offset
# beyond JavaScript's safe integer range.
transcript_arm_fixtures_sql() {
  cat <<'SQL'
BEGIN;
DO $$
BEGIN
  IF current_database() <> 'scarlett_rust_parity' THEN
    RAISE EXCEPTION 'use the disposable Scarlett parity database';
  END IF;
END $$;

DELETE FROM mastra_messages WHERE thread_id LIKE 'scarlett-arm-%';
DELETE FROM mastra_threads WHERE id LIKE 'scarlett-arm-%';

INSERT INTO mastra_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt") VALUES
  ('scarlett-arm-roles', 'local', 'Arm roles', '{}', '2026-02-01 00:00:00+00', '2026-02-01 00:00:00+00'),
  ('scarlett-arm-tie', 'local', 'Arm ms tie', '{}', '2026-02-01 00:00:00+00', '2026-02-01 00:00:00+00'),
  ('scarlett-arm-null-z', 'local', 'Arm null createdAtZ', '{}', '2026-02-01 00:00:00+00', '2026-02-01 00:00:00+00'),
  ('scarlett-arm-content', 'local', 'Arm content shapes', '{}', '2026-02-01 00:00:00+00', '2026-02-01 00:00:00+00'),
  ('scarlett-arm-empty-resource', '', 'Arm empty resource', '{}', '2026-02-01 00:00:00+00', '2026-02-01 00:00:00+00'),
  ('scarlett-arm-peer-owner', 'peer-user', 'Arm owner mismatch', '{}', '2026-02-01 00:00:00+00', '2026-02-01 00:00:00+00');

-- Non user/assistant roles. Ordering is by createdAt, one second apart.
INSERT INTO mastra_messages (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId") VALUES
  ('scarlett-arm-roles-1', 'scarlett-arm-roles', '{"format":2,"parts":[{"type":"text","text":"sys text"}]}', 'system', 'text', '2026-02-01 00:00:01+00', '2026-02-01 00:00:01+00', 'local'),
  ('scarlett-arm-roles-2', 'scarlett-arm-roles', '{"format":2,"parts":[{"type":"text","text":"tool text"}]}', 'tool', 'text', '2026-02-01 00:00:02+00', '2026-02-01 00:00:02+00', 'local'),
  ('scarlett-arm-roles-3', 'scarlett-arm-roles', '{"format":2,"parts":[{"type":"text","text":"user text"}]}', 'user', 'text', '2026-02-01 00:00:03+00', '2026-02-01 00:00:03+00', 'local');

-- Four messages on one millisecond, different microseconds. Original ordering breaks the tie by
-- locale-sensitive id comparison; SQL id order differs for mixed case, digits and punctuation.
INSERT INTO mastra_messages (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId") VALUES
  ('scarlett-arm-tie-b', 'scarlett-arm-tie', '{"format":2,"parts":[{"type":"text","text":"tie b"}]}', 'user', 'text', '2026-02-01 00:10:00.0004+00', '2026-02-01 00:10:00.0004+00', 'local'),
  ('scarlett-arm-tie-A', 'scarlett-arm-tie', '{"format":2,"parts":[{"type":"text","text":"tie A"}]}', 'assistant', 'text', '2026-02-01 00:10:00.0003+00', '2026-02-01 00:10:00.0003+00', 'local'),
  ('scarlett-arm-tie-10', 'scarlett-arm-tie', '{"format":2,"parts":[{"type":"text","text":"tie 10"}]}', 'user', 'text', '2026-02-01 00:10:00.0002+00', '2026-02-01 00:10:00.0002+00', 'local'),
  ('scarlett-arm-tie-9_x', 'scarlett-arm-tie', '{"format":2,"parts":[{"type":"text","text":"tie 9_x"}]}', 'assistant', 'text', '2026-02-01 00:10:00.0001+00', '2026-02-01 00:10:00.0001+00', 'local');

-- createdAtZ null: the original reads createdAt; the native reader cannot.
INSERT INTO mastra_messages (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId") VALUES
  ('scarlett-arm-null-z-1', 'scarlett-arm-null-z', '{"format":2,"parts":[{"type":"text","text":"null z"}]}', 'user', 'text', '2026-02-01 00:20:00', NULL, 'local'),
  ('scarlett-arm-null-z-2', 'scarlett-arm-null-z', '{"format":2,"parts":[{"type":"text","text":"null z two"}]}', 'assistant', 'text', '2026-02-01 00:21:00+00', '2026-02-01 00:21:00+00', 'local');

-- Content shapes: plain string, two parts, non-text part, and a non-v2 format.
INSERT INTO mastra_messages (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId") VALUES
  ('scarlett-arm-content-1', 'scarlett-arm-content', 'plain string content', 'user', 'text', '2026-02-01 00:30:01+00', '2026-02-01 00:30:01+00', 'local'),
  ('scarlett-arm-content-2', 'scarlett-arm-content', '{"format":2,"parts":[{"type":"text","text":"a"},{"type":"text","text":"b"}]}', 'assistant', 'text', '2026-02-01 00:30:02+00', '2026-02-01 00:30:02+00', 'local'),
  ('scarlett-arm-content-3', 'scarlett-arm-content', '{"format":2,"parts":[{"type":"image","image":"x"}]}', 'user', 'text', '2026-02-01 00:30:03+00', '2026-02-01 00:30:03+00', 'local'),
  ('scarlett-arm-content-4', 'scarlett-arm-content', '{"format":1,"content":"old"}', 'assistant', 'text', '2026-02-01 00:30:04+00', '2026-02-01 00:30:04+00', 'local');

-- Empty resource: the session and its thread both carry resourceId ''.
INSERT INTO mastra_messages (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId") VALUES
  ('scarlett-arm-empty-resource-1', 'scarlett-arm-empty-resource', '{"format":2,"parts":[{"type":"text","text":"empty resource"}]}', 'user', 'text', '2026-02-01 00:40:00+00', '2026-02-01 00:40:00+00', '');

-- The owner-mismatch thread holds one message that the session on 'local' must not reach.
INSERT INTO mastra_messages (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId") VALUES
  ('scarlett-arm-peer-owner-1', 'scarlett-arm-peer-owner', '{"format":2,"parts":[{"type":"text","text":"peer owner"}]}', 'user', 'text', '2026-02-01 00:50:00+00', '2026-02-01 00:50:00+00', 'peer-user');
COMMIT;
SQL
}
