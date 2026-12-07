# Verbatim SQL from attention-receipts-fixtures.sql. Usage: . sql/attention-receipts-fixtures.sh; attention_receipts_fixtures_sql | psql ...
attention_receipts_fixtures_sql() {
  cat <<'SQL'
-- After project-storage-fixtures.sql and after the original has created its storage tables,
-- in the disposable Factory recording database. Rows are keyed by the parity-attention prefix.
BEGIN;
SET LOCAL TIME ZONE 'UTC';
DELETE FROM factory_attention_receipts
  WHERE source_id LIKE 'd7000000-0000-4000-8000-%';
DELETE FROM factory_deferred_decisions
  WHERE idempotency_key LIKE 'parity-attention-%';

INSERT INTO factory_deferred_decisions (
    id, org_id, factory_project_id, evaluation_id, work_item_id, idempotency_key, causal_chain,
    decision, status, attempts, failure_occurrence, failure_code, last_error, available_at,
    created_at, updated_at, completed_at
)
VALUES
    ('d7000000-0000-4000-8000-000000000001', 'local', 'a1000000-0000-4000-8000-000000000001',
     'parity-eval-attention', NULL, 'parity-attention-1', '[]',
     '{"type":"invokeSkill","role":"work","skillName":"factory-plan"}', 'failed', 2, 1,
     'run_failed', NULL, '2099-01-01T00:00:00Z',
     '2026-01-05T00:00:00Z', '2026-01-05T00:00:00Z', NULL),
    ('d7000000-0000-4000-8000-000000000002', 'local', 'a1000000-0000-4000-8000-000000000001',
     'parity-eval-attention', NULL, 'parity-attention-2', '[]',
     '{"type":"transition","board":"work","stage":"execute"}', 'proposed', 0, 0,
     NULL, NULL, '2099-01-01T00:00:00Z',
     '2026-01-05T00:00:00Z', '2026-01-05T00:00:00Z', NULL),
    ('d7000000-0000-4000-8000-000000000003', 'local', 'a1000000-0000-4000-8000-000000000001',
     'parity-eval-attention', NULL, 'parity-attention-3', '[]',
     '{"type":"invokeSkill","role":"work","skillName":"factory-build"}', 'failed', 3, 2,
     'run_failed', NULL, '2099-01-01T00:00:00Z',
     '2026-01-05T00:00:00Z', '2026-01-05T00:00:00Z', NULL),
    ('d7000000-0000-4000-8000-000000000004', 'local', 'a1000000-0000-4000-8000-000000000001',
     'parity-eval-attention', NULL, 'parity-attention-4', '[]',
     '{"type":"invokeSkill","role":"work","skillName":"factory-plan"}', 'succeeded', 1, 0,
     NULL, NULL, '2026-01-01T00:00:00Z',
     '2026-01-05T00:00:00Z', '2026-01-05T00:00:00Z', '2026-01-05T01:00:00Z');

-- Receipts. The unique key is (org, project, user, kind, source, occurrence). Seeded rows:
--   c7...01 local user, own read row on d1 occurrence 1 (read_at fixed, not archived)
--   c7...02 other user, same source and occurrence, archived (must never change)
--   c7...03 other org, same user, same source and occurrence, archived (must never change)
--   c7...04 local user, archived proposed row on d2 occurrence 0 with a fixed archive stamp
INSERT INTO factory_attention_receipts (
    id, org_id, factory_project_id, user_id, kind, source_id, occurrence,
    state, read_at, archived_at, created_at, updated_at
)
VALUES
    ('c7000000-0000-4000-8000-000000000001', 'local', 'a1000000-0000-4000-8000-000000000001',
     'local', 'automation-failed', 'd7000000-0000-4000-8000-000000000001', 1,
     'read', '2026-01-06T00:00:00Z', NULL,
     '2026-01-06T00:00:00Z', '2026-01-06T00:00:00Z'),
    ('c7000000-0000-4000-8000-000000000002', 'local', 'a1000000-0000-4000-8000-000000000001',
     'other-user', 'automation-failed', 'd7000000-0000-4000-8000-000000000001', 1,
     'archived', '2026-01-06T00:00:00Z', '2026-01-06T01:00:00Z',
     '2026-01-06T00:00:00Z', '2026-01-06T01:00:00Z'),
    ('c7000000-0000-4000-8000-000000000003', 'other', 'a1000000-0000-4000-8000-000000000001',
     'local', 'automation-failed', 'd7000000-0000-4000-8000-000000000001', 1,
     'archived', '2026-01-06T00:00:00Z', '2026-01-06T02:00:00Z',
     '2026-01-06T00:00:00Z', '2026-01-06T02:00:00Z'),
    ('c7000000-0000-4000-8000-000000000004', 'local', 'a1000000-0000-4000-8000-000000000001',
     'local', 'automation-proposed', 'd7000000-0000-4000-8000-000000000002', 0,
     'archived', '2026-01-06T00:00:00Z', '2026-01-06T03:00:00Z',
     '2026-01-06T00:00:00Z', '2026-01-06T03:00:00Z');
COMMIT;
SQL
}
