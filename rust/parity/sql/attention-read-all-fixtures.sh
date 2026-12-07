# Verbatim SQL from attention-read-all-fixtures.sql. Usage: . sql/attention-read-all-fixtures.sh; attention_read_all_fixtures_sql | psql ...
attention_read_all_fixtures_sql() {
  cat <<'SQL'
-- Read-all population for the original POST /attention/read-all oracle.
-- Run after project-storage-fixtures.sql, attention-receipts-fixtures.sql, and
-- after the original has created its storage tables in the disposable database.
-- Idempotent: deletes only the read-all prefixes it owns before inserting.
BEGIN;
SET LOCAL TIME ZONE 'UTC';

DELETE FROM factory_attention_receipts
  WHERE source_id LIKE 'd71000%' OR source_id LIKE 'd72000%'
     OR source_id LIKE 'd73000%' OR source_id LIKE 'd74000%'
     OR source_id LIKE 'd75000%' OR source_id LIKE 'd76%';
DELETE FROM factory_deferred_decisions
  WHERE idempotency_key LIKE 'read-all-%';

-- Project a1...001 (org local, user local): 231 failed decisions, 40 proposed.
-- Failed i = 1..230 at failure_occurrence 1; i = 231 at occurrence 2 (its
-- occurrence-1 receipt is pre-seeded, so the new occurrence-2 receipt must be
-- added without touching the old one). Every i % 7 = 0 row carries a
-- completed_at two hours before updated_at, so occurredAt (completedAt ??
-- updatedAt) disagrees with the updated_at keyset order the scan pages by.
INSERT INTO factory_deferred_decisions (
    id, org_id, factory_project_id, evaluation_id, work_item_id, idempotency_key, causal_chain,
    decision, status, attempts, failure_occurrence, failure_code, last_error, available_at,
    created_at, updated_at, completed_at
)
SELECT
    ('d7100000-0000-4000-8000-' || lpad(i::text, 12, '0'))::uuid,
    'local', 'a1000000-0000-4000-8000-000000000001',
    'parity-eval-attention', NULL, 'read-all-f-' || i, '[]',
    '{"type":"invokeSkill","role":"work","skillName":"factory-plan"}', 'failed', 2,
    CASE WHEN i = 231 THEN 2 ELSE 1 END,
    'run_failed', 'read-all failure ' || i, '2099-01-01T00:00:00Z',
    '2026-02-01T00:00:00Z'::timestamptz + i * interval '1 minute',
    '2026-02-01T00:00:00Z'::timestamptz + i * interval '1 minute',
    CASE WHEN i % 7 = 0
         THEN '2026-02-01T00:00:00Z'::timestamptz + i * interval '1 minute' - interval '2 hours'
         ELSE NULL END
FROM generate_series(1, 231) AS i;

INSERT INTO factory_deferred_decisions (
    id, org_id, factory_project_id, evaluation_id, work_item_id, idempotency_key, causal_chain,
    decision, status, attempts, failure_occurrence, failure_code, last_error, available_at,
    created_at, updated_at, completed_at
)
SELECT
    ('d7200000-0000-4000-8000-' || lpad(i::text, 12, '0'))::uuid,
    'local', 'a1000000-0000-4000-8000-000000000001',
    'parity-eval-attention', NULL, 'read-all-p-' || i, '[]',
    '{"type":"transition","board":"work","stage":"execute"}', 'proposed', 0, 0,
    NULL, NULL, '2099-01-01T00:00:00Z',
    '2026-03-01T00:00:00Z'::timestamptz + i * interval '3 minutes',
    '2026-03-01T00:00:00Z'::timestamptz + i * interval '3 minutes',
    NULL
FROM generate_series(1, 40) AS i;

-- Project a1...002 (isolation): same user and org, must stay byte-identical.
INSERT INTO factory_deferred_decisions (
    id, org_id, factory_project_id, evaluation_id, work_item_id, idempotency_key, causal_chain,
    decision, status, attempts, failure_occurrence, failure_code, last_error, available_at,
    created_at, updated_at, completed_at
)
SELECT
    ('d7300000-0000-4000-8000-' || lpad(i::text, 12, '0'))::uuid,
    'local', 'a1000000-0000-4000-8000-000000000002',
    'parity-eval-attention', NULL, 'read-all-iso-f-' || i, '[]',
    '{"type":"invokeSkill","role":"work","skillName":"factory-plan"}', 'failed', 2, 1,
    'run_failed', 'isolation failure ' || i, '2099-01-01T00:00:00Z',
    '2026-02-01T00:00:00Z'::timestamptz + i * interval '1 minute',
    '2026-02-01T00:00:00Z'::timestamptz + i * interval '1 minute',
    NULL
FROM generate_series(1, 6) AS i;

INSERT INTO factory_deferred_decisions (
    id, org_id, factory_project_id, evaluation_id, work_item_id, idempotency_key, causal_chain,
    decision, status, attempts, failure_occurrence, failure_code, last_error, available_at,
    created_at, updated_at, completed_at
)
SELECT
    ('d7400000-0000-4000-8000-' || lpad(i::text, 12, '0'))::uuid,
    'local', 'a1000000-0000-4000-8000-000000000002',
    'parity-eval-attention', NULL, 'read-all-iso-p-' || i, '[]',
    '{"type":"transition","board":"work","stage":"execute"}', 'proposed', 0, 0,
    NULL, NULL, '2099-01-01T00:00:00Z',
    '2026-03-01T00:00:00Z'::timestamptz + i * interval '3 minutes',
    '2026-03-01T00:00:00Z'::timestamptz + i * interval '3 minutes',
    NULL
FROM generate_series(1, 2) AS i;

-- Project a1...003 (org local, user local): the clean population for the >200-row drain.
-- 260 failed decisions, no completed_at, so occurredAt == updated_at and the keyset
-- cursor agrees with the scan order. i % 13 = 0 rows are at failure_occurrence 2.
-- 30 proposed decisions. Idempotency prefix read-all-c- / read-all-cp- .
INSERT INTO factory_deferred_decisions (
    id, org_id, factory_project_id, evaluation_id, work_item_id, idempotency_key, causal_chain,
    decision, status, attempts, failure_occurrence, failure_code, last_error, available_at,
    created_at, updated_at, completed_at
)
SELECT
    ('d7600000-0000-4000-8000-' || lpad(i::text, 12, '0'))::uuid,
    'local', 'a1000000-0000-4000-8000-000000000003',
    'parity-eval-attention', NULL, 'read-all-c-' || i, '[]',
    '{"type":"invokeSkill","role":"work","skillName":"factory-plan"}', 'failed', 2,
    CASE WHEN i % 13 = 0 THEN 2 ELSE 1 END,
    'run_failed', 'clean failure ' || i, '2099-01-01T00:00:00Z',
    '2026-01-01T00:00:00Z'::timestamptz + i * interval '1 minute',
    '2026-01-01T00:00:00Z'::timestamptz + i * interval '1 minute',
    NULL
FROM generate_series(1, 260) AS i;

INSERT INTO factory_deferred_decisions (
    id, org_id, factory_project_id, evaluation_id, work_item_id, idempotency_key, causal_chain,
    decision, status, attempts, failure_occurrence, failure_code, last_error, available_at,
    created_at, updated_at, completed_at
)
SELECT
    ('d7650000-0000-4000-8000-' || lpad(i::text, 12, '0'))::uuid,
    'local', 'a1000000-0000-4000-8000-000000000003',
    'parity-eval-attention', NULL, 'read-all-cp-' || i, '[]',
    '{"type":"transition","board":"work","stage":"execute"}', 'proposed', 0, 0,
    NULL, NULL, '2099-01-01T00:00:00Z',
    '2026-01-01T00:00:00Z'::timestamptz + (300 + i) * interval '1 minute',
    '2026-01-01T00:00:00Z'::timestamptz + (300 + i) * interval '1 minute',
    NULL
FROM generate_series(1, 30) AS i;

-- Pre-existing receipts in project 001 for user local, org local:
--   failed i % 10 = 3  -> archived (read_at and archived_at must survive)
--   failed i % 10 = 6  -> read (read_at must survive)
--   failed i % 50 = 9  -> another org and user (must stay untouched)
--   failed i = 231 occurrence 1 -> archived (occurrence 2 is the one read-all adds)
--   proposed i = 5     -> read
INSERT INTO factory_attention_receipts (
    id, org_id, factory_project_id, user_id, kind, source_id, occurrence,
    state, read_at, archived_at, created_at, updated_at
)
SELECT
    ('c7100000-0000-4000-8000-' || lpad(i::text, 12, '0'))::uuid,
    CASE WHEN i % 50 = 9 THEN 'other' ELSE 'local' END,
    'a1000000-0000-4000-8000-000000000001',
    CASE WHEN i % 50 = 9 THEN 'other-user' ELSE 'local' END,
    'automation-failed', 'd7100000-0000-4000-8000-' || lpad(i::text, 12, '0'), 1,
    CASE WHEN i % 10 = 3 THEN 'archived' ELSE 'read' END,
    CASE WHEN i % 10 = 3 THEN '2026-02-10T00:00:00Z'::timestamptz
         ELSE '2026-02-11T00:00:00Z'::timestamptz END,
    CASE WHEN i % 10 = 3 THEN '2026-02-10T01:00:00Z'::timestamptz ELSE NULL END,
    '2026-02-10T00:00:00Z', '2026-02-10T01:00:00Z'
FROM generate_series(1, 230) AS i
WHERE i % 10 IN (3, 6) OR i % 50 = 9;

INSERT INTO factory_attention_receipts (
    id, org_id, factory_project_id, user_id, kind, source_id, occurrence,
    state, read_at, archived_at, created_at, updated_at
)
VALUES
    ('c7100000-0000-4000-8000-000000000231', 'local', 'a1000000-0000-4000-8000-000000000001',
     'local', 'automation-failed', 'd7100000-0000-4000-8000-000000000231', 1,
     'archived', '2026-02-12T00:00:00Z', '2026-02-12T01:00:00Z',
     '2026-02-12T00:00:00Z', '2026-02-12T01:00:00Z'),
    ('c7200000-0000-4000-8000-000000000005', 'local', 'a1000000-0000-4000-8000-000000000001',
     'local', 'automation-proposed', 'd7200000-0000-4000-8000-000000000005', 0,
     'read', '2026-03-02T00:00:00Z', NULL,
     '2026-03-02T00:00:00Z', '2026-03-02T00:00:00Z');

-- Pre-existing receipts in project 003 (org local):
--   failed i % 10 = 4  -> read (read_at survives)
--   failed i % 10 = 8  -> archived (read_at and archived_at survive)
--   failed i % 13 = 0 and i % 10 not in (4, 8) -> occurrence 1 archived; the
--       occurrence-2 decision still needs its own receipt
--   failed i % 20 = 5  -> user other-user, archived (must stay untouched)
--   proposed i = 7     -> read
INSERT INTO factory_attention_receipts (
    id, org_id, factory_project_id, user_id, kind, source_id, occurrence,
    state, read_at, archived_at, created_at, updated_at
)
SELECT
    ('c7600000-0000-4000-8000-' || lpad(i::text, 12, '0'))::uuid,
    'local', 'a1000000-0000-4000-8000-000000000003', 'local',
    'automation-failed', 'd7600000-0000-4000-8000-' || lpad(i::text, 12, '0'), 1,
    CASE WHEN i % 10 = 8 THEN 'archived' ELSE 'read' END,
    '2026-02-10T00:00:00Z'::timestamptz,
    CASE WHEN i % 10 = 8 THEN '2026-02-10T01:00:00Z'::timestamptz ELSE NULL END,
    '2026-02-10T00:00:00Z', '2026-02-10T01:00:00Z'
FROM generate_series(1, 260) AS i
WHERE i % 10 IN (4, 8);

INSERT INTO factory_attention_receipts (
    id, org_id, factory_project_id, user_id, kind, source_id, occurrence,
    state, read_at, archived_at, created_at, updated_at
)
SELECT
    ('c7700000-0000-4000-8000-' || lpad(i::text, 12, '0'))::uuid,
    'local', 'a1000000-0000-4000-8000-000000000003', 'local',
    'automation-failed', 'd7600000-0000-4000-8000-' || lpad(i::text, 12, '0'), 1,
    'archived', '2026-02-11T00:00:00Z', '2026-02-11T01:00:00Z',
    '2026-02-11T00:00:00Z', '2026-02-11T01:00:00Z'
FROM generate_series(1, 260) AS i
WHERE i % 13 = 0 AND i % 10 NOT IN (4, 8);

INSERT INTO factory_attention_receipts (
    id, org_id, factory_project_id, user_id, kind, source_id, occurrence,
    state, read_at, archived_at, created_at, updated_at
)
SELECT
    ('c7800000-0000-4000-8000-' || lpad(i::text, 12, '0'))::uuid,
    'local', 'a1000000-0000-4000-8000-000000000003', 'other-user',
    'automation-failed', 'd7600000-0000-4000-8000-' || lpad(i::text, 12, '0'), 1,
    'archived', '2026-02-12T00:00:00Z', '2026-02-12T01:00:00Z',
    '2026-02-12T00:00:00Z', '2026-02-12T01:00:00Z'
FROM generate_series(1, 260) AS i
WHERE i % 20 = 5;

INSERT INTO factory_attention_receipts (
    id, org_id, factory_project_id, user_id, kind, source_id, occurrence,
    state, read_at, archived_at, created_at, updated_at
)
VALUES
    ('c7900000-0000-4000-8000-000000000007', 'local', 'a1000000-0000-4000-8000-000000000003',
     'local', 'automation-proposed', 'd7650000-0000-4000-8000-000000000007', 0,
     'read', '2026-03-02T00:00:00Z', NULL,
     '2026-03-02T00:00:00Z', '2026-03-02T00:00:00Z');

COMMIT;
SQL
}
