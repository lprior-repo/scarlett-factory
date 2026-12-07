# Verbatim SQL from factory-decision-list-fixtures.sql. Usage: . sql/factory-decision-list-fixtures.sh; factory_decision_list_fixtures_sql | psql ...
factory_decision_list_fixtures_sql() {
  cat <<'SQL'
-- After project-storage-fixtures.sql, in the disposable Factory recording database.
BEGIN;
SET LOCAL TIME ZONE 'UTC';
DELETE FROM factory_deferred_decisions WHERE idempotency_key LIKE 'parity-decision-list-%';

INSERT INTO factory_deferred_decisions (
    id, org_id, factory_project_id, evaluation_id, work_item_id, idempotency_key, causal_chain,
    decision, status, attempts, failure_occurrence, failure_code, last_error, available_at,
    created_at, updated_at, completed_at
)
SELECT ('77000000-0000-4000-8000-' || lpad(n::text, 12, '0'))::uuid,
    org, 'a1000000-0000-4000-8000-000000000001', 'parity-eval-' || evaluation,
    CASE WHEN card IS NOT NULL THEN '72000000-0000-4000-8000-' || lpad(card::text, 12, '0') END,
    'parity-decision-list-' || n, '[]', payload::jsonb, status,
    CASE WHEN status = 'failed' THEN 2 ELSE 0 END,
    CASE WHEN status = 'failed' THEN 3 ELSE 0 END, failure,
    CASE WHEN n = 11 THEN repeat('x', 510) || U&'\+01F980tail' ELSE NULL END,
    '2099-01-01T00:00:00Z', created_at::timestamptz, '2026-01-05T01:02:03.004567Z',
    CASE WHEN status = 'succeeded' THEN '2026-01-05T01:02:03Z'::timestamptz ELSE NULL END
FROM (VALUES
    (1, 'local', 1, 1, 'failed', 'run_failed', '2026-01-02T06:30:00Z', '{"type":"invokeSkill","role":"work","skillName":"factory-plan"}'),
    (2, 'local', 2, 1, 'failed', 'run_failed', '2026-01-02T06:30:00Z', '{"type":"invokeSkill","role":"work","skillName":"factory-plan"}'),
    (3, 'local', 3, 2, 'failed', 'run_failed', '2026-01-02T12:10:00Z', '{"type":"invokeSkill","role":"plan","skillName":"factory-plan"}'),
    (4, 'local', 4, 2, 'failed', 'unknown', '2026-01-02T10:00:00Z', '{"type":"invokeSkill","role":"work","skillName":"factory-plan"}'),
    (5, 'local', 5, 3, 'failed', 'run_failed', '2026-01-03T00:01:00Z', '{"type":"invokeSkill","role":"work","skillName":"factory-build"}'),
    (6, 'local', 6, 999, 'failed', 'run_failed', '2026-01-01T00:00:00Z', '{"type":"invokeSkill","role":"work"}'),
    (7, 'local', 7, NULL, 'failed', 'not-a-known-code', '2026-01-04T03:00:00Z', '{"type":"invokeSkill","role":"work"}'),
    (8, 'local', 8, NULL, 'failed', 'plan_awaiting_approval', '2026-01-04T04:00:00Z', '{"type":"upsertLinkedWorkItem","source":"gitlab-pr"}'),
    (9, 'local', 2, 1, 'dismissed', NULL, '2026-01-04T06:00:00Z', '{"type":"transition","board":"work","stage":"done"}'),
    (10, 'local', 10, 1, 'proposed', NULL, '2026-01-04T07:00:00Z', '{"type":"transition","board":"work","stage":"execute"}'),
    (11, 'local', 11, NULL, 'succeeded', NULL, '2026-01-04T08:00:00.001123Z', '{"type":"sendMessage","role":"123456789012345678901234567890123456789"}'),
    (12, 'local', 12, NULL, 'superseded', NULL, '2026-01-04T10:00:00Z', '{"type":7}'),
    (13, 'local', 13, NULL, 'dismissed', NULL, '2026-01-04T10:00:00Z', '{"type":"upsertLinkedWorkItem","source":"not-a-source"}'),
    (14, 'local', 14, 2, 'proposed', NULL, '2026-01-04T10:00:00Z', '{"type":"transition","board":"work","stage":"planning"}'),
    (15, 'other-org', 5, 3, 'dismissed', NULL, '2026-01-04T11:00:00Z', '{"type":"transition","board":"work","stage":"canceled"}')
) AS row(n, org, evaluation, card, status, failure, created_at, payload);

INSERT INTO factory_deferred_decisions (
    id, org_id, factory_project_id, evaluation_id, idempotency_key, causal_chain,
    decision, status, attempts, available_at, created_at, updated_at
)
SELECT ('77000000-0000-4000-8000-' || lpad(n::text, 12, '0'))::uuid,
    'local', 'a1000000-0000-4000-8000-000000000002', 'parity-capped',
    'parity-decision-list-' || n, '[]', '{"type":"sendMessage"}', 'dismissed', 0,
    '2099-01-01T00:00:00Z', '2026-01-04T00:00:00Z', '2026-01-04T00:00:00Z'
FROM generate_series(101, 155) AS n;
COMMIT;
SQL
}
