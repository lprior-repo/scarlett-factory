# Verbatim SQL from decision-dismiss-fixtures.sql. Usage: . sql/decision-dismiss-fixtures.sh; decision_dismiss_fixtures_sql | psql ...
decision_dismiss_fixtures_sql() {
  cat <<'SQL'
-- Scope: dedicated dismissal cases in the warmed disposable project storage lab.
BEGIN;
DELETE FROM audit_events WHERE metadata::jsonb->>'decisionId' LIKE '78000000-0000-4000-8000-%';
DELETE FROM factory_attention_receipts WHERE source_id LIKE '78000000-0000-4000-8000-%';
DELETE FROM factory_deferred_decisions WHERE idempotency_key LIKE 'parity-dismiss-%';
INSERT INTO factory_deferred_decisions (
    id, org_id, factory_project_id, evaluation_id, work_item_id, idempotency_key,
    causal_chain, decision, status, attempts, failure_occurrence, available_at,
    created_at, updated_at
)
SELECT ('78000000-0000-4000-8000-' || lpad(n::text, 12, '0'))::uuid, org,
    'a1000000-0000-4000-8000-000000000001', 'parity-dismiss-eval-' || n,
    card, 'parity-dismiss-' || n, '[]', payload::jsonb, status, 2,
    0, '2099-01-01', '2026-01-01 05:00+00', '2026-01-02 05:00+00'
FROM (VALUES
    (1, 'local', '72000000-0000-4000-8000-000000000001', '{"type":"transition","board":"work","stage":"execute"}', 'proposed'),
    (2, 'local', NULL, '{"type":"sendMessage","role":"work"}', 'proposed'),
    (3, 'local', NULL, '{"type":"sendMessage"}', 'proposed'),
    (4, 'local', NULL, '{"type":"sendMessage"}', 'failed'),
    (5, 'foreign', NULL, '{"type":"sendMessage"}', 'proposed'),
    (6, 'local', NULL, '{"type":"sendMessage"}', 'proposed')
) AS seed(n, org, card, payload, status);
INSERT INTO factory_attention_receipts (
    id, org_id, factory_project_id, user_id, kind, source_id, occurrence,
    state, read_at, created_at, updated_at
)
SELECT ('78010000-0000-4000-8000-' || lpad(n::text, 12, '0'))::uuid,
    org, 'a1000000-0000-4000-8000-' || project, viewer, kind,
    '78000000-0000-4000-8000-' || source, occurrence,
    'read', '2026-01-03', '2026-01-03', '2026-01-03'
FROM (VALUES
    (1, 'local',   '000000000001', 'local', 'automation-proposed', '000000000001', 0),
    (2, 'local',   '000000000001', 'other', 'automation-proposed', '000000000001', 0),
    (3, 'local',   '000000000001', 'local', 'automation-proposed', '000000000001', 1),
    (4, 'local',   '000000000001', 'local', 'automation-failed',   '000000000001', 0),
    (5, 'local',   '000000000002', 'local', 'automation-proposed', '000000000001', 0),
    (6, 'foreign', '000000000001', 'local', 'automation-proposed', '000000000001', 0),
    (7, 'local',   '000000000001', 'local', 'automation-proposed', '000000000002', 0),
    (8, 'local',   '000000000001', 'local', 'automation-proposed', '000000000003', 0),
    (9, 'local',   '000000000001', 'local', 'automation-proposed', '000000000006', 0)
) AS seed(n, org, project, viewer, kind, source, occurrence);
COMMIT;
SQL
}
