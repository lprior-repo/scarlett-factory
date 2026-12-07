# Verbatim SQL from factory-intake-route-again-canonical-jira-fixtures.sql. Usage: . sql/factory-intake-route-again-canonical-jira-fixtures.sh; factory_intake_route_again_canonical_jira_fixtures_sql | psql ...
factory_intake_route_again_canonical_jira_fixtures_sql() {
  cat <<'SQL'
-- True canonical Jira linked-origin fill-only Route Again case. Disposable parity DB only.
BEGIN;
\if :{?repeat_only}
\set suffix 2
\else
\set suffix 1
DELETE FROM factory_deferred_decisions WHERE idempotency_key LIKE 'intake-route-again:e3190001-0000-4000-8000-00000000040%';
DELETE FROM factory_rule_evaluations WHERE ingress_id IN (
    SELECT id::text FROM factory_rule_ingress WHERE identity LIKE 'intake-route-again:e3190001-0000-4000-8000-00000000040%');
DELETE FROM factory_rule_ingress WHERE identity LIKE 'intake-route-again:e3190001-0000-4000-8000-00000000040%';
DELETE FROM factory_intake_decisions WHERE id::text IN (
    'e3190001-0000-4000-8000-000000000401', 'e3190001-0000-4000-8000-000000000402',
    'e3190001-0000-4000-8000-000000000405');
DELETE FROM factory_work_item_sources WHERE id::text IN (
    'e3130000-0000-4000-8000-000000000401', 'e3130000-0000-4000-8000-000000000402');
DELETE FROM factory_board_items WHERE id::text IN (
    'e3120000-0000-4000-8000-000000000401', 'e3120000-0000-4000-8000-000000000402');
DELETE FROM factory_work_items WHERE id::text IN (
    'e3110000-0000-4000-8000-000000000401', 'e3110000-0000-4000-8000-000000000402');
DELETE FROM factory_board_phases WHERE id::text = 'e3150000-0000-4000-8000-000000000401';
UPDATE factory_intake_routes SET enabled = (name = 'Work issue fallback')
WHERE org_id = 'local' AND factory_project_id = 'e3100000-0000-4000-8000-000000000001';
INSERT INTO factory_board_versions (id, org_id, factory_project_id, version, updated_at)
VALUES ('e3140000-0000-4000-8000-000000000401', 'local', 'e3100000-0000-4000-8000-000000000001',
        'canonical-jira-before', '2026-01-02T00:00:00Z')
ON CONFLICT (org_id, factory_project_id) DO UPDATE
SET version = EXCLUDED.version, updated_at = EXCLUDED.updated_at;

INSERT INTO factory_work_items (id, org_id, factory_project_id, title, revision, created_at, updated_at)
VALUES ('e3110000-0000-4000-8000-000000000401', 'local', 'e3100000-0000-4000-8000-000000000001',
        'Existing canonical Jira card', 4, '2026-01-01T00:00:00Z', '2026-01-02T00:00:00Z');
INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages,
    stage_history, sessions, metadata, revision, created_by, created_at, updated_at, changed_at)
VALUES ('e3120000-0000-4000-8000-000000000401', 'local', 'e3100000-0000-4000-8000-000000000001',
        'e3110000-0000-4000-8000-000000000401', 'work', '["landing"]', '[]', '{}', '{}', 7,
        'local', '2026-01-01T00:00:00Z', '2026-01-02T00:00:00Z', '2026-01-02T00:00:00Z');
INSERT INTO factory_work_item_sources (id, org_id, factory_project_id, work_item_id, provider,
    integration_id, source_type, external_id, source_key, key, url, labels, role, metadata,
    revision, synced_at, created_at, updated_at)
VALUES ('e3130000-0000-4000-8000-000000000401', 'local', 'e3100000-0000-4000-8000-000000000001',
        'e3110000-0000-4000-8000-000000000401', 'jira', 'jira', 'issue', 'issue:canonical-jira-fill-only',
        'jira:issue:canonical-jira-fill-only', 'OPS-401', 'https://example.invalid/retained',
        '[]', 'origin', '{"key":"OPS-401","project":"OPS","legacyFact":true}', 3,
        '2026-01-02T00:00:00Z',
        '2026-01-01T00:00:00Z', '2026-01-02T00:00:00Z');
INSERT INTO factory_board_phases (id, org_id, factory_project_id, board_key, phase_key, position,
    name, kind, runner, next_phases, auto_start, tools)
VALUES ('e3150000-0000-4000-8000-000000000401', 'local',
    'e3100000-0000-4000-8000-000000000001', 'work', 'parked', 2,
    'Parked', 'resting', NULL, '[]', false, '[]');

INSERT INTO factory_work_items (id, org_id, factory_project_id, title, revision, created_at, updated_at)
VALUES ('e3110000-0000-4000-8000-000000000402', 'local',
    'e3100000-0000-4000-8000-000000000001', 'Existing parked Jira card', 5,
    '2026-01-01T00:00:00Z', '2026-01-02T00:00:00Z');
INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages,
    stage_history, sessions, metadata, revision, created_by, created_at, updated_at, changed_at)
VALUES ('e3120000-0000-4000-8000-000000000402', 'local',
    'e3100000-0000-4000-8000-000000000001', 'e3110000-0000-4000-8000-000000000402',
    'work', '["parked"]', '[]', '{}', '{}', 8, 'local', '2026-01-01T00:00:00Z',
    '2026-01-02T00:00:00Z', '2026-01-02T00:00:00Z');
INSERT INTO factory_work_item_sources (id, org_id, factory_project_id, work_item_id, provider,
    integration_id, source_type, external_id, source_key, key, url, labels, role, metadata,
    revision, synced_at, created_at, updated_at)
VALUES ('e3130000-0000-4000-8000-000000000402', 'local',
    'e3100000-0000-4000-8000-000000000001', 'e3110000-0000-4000-8000-000000000402',
    'jira', 'jira', 'issue', 'issue:canonical-jira-parked',
    'jira:issue:canonical-jira-parked', 'OPS-402', 'https://example.invalid/retained-parked',
    '[]', 'origin', '{"key":"OPS-402","project":"OPS","legacyFact":true}', 6,
    '2026-01-02T00:00:00Z', '2026-01-01T00:00:00Z', '2026-01-02T00:00:00Z');

INSERT INTO factory_intake_decisions (id, org_id, factory_project_id, idempotency_key, outcome,
    evaluator, source_key, title, arrival, decided_at)
VALUES ('e3190001-0000-4000-8000-000000000405', 'local',
    'e3100000-0000-4000-8000-000000000001', 'canonical-jira-parked',
    'not_routed', 'intake-order', 'canonical-jira-parked',
    'Arrival title must not replace parked title',
    jsonb_build_object('type','upsertLinkedWorkItem','source','jira-issue',
        'sourceKey','canonical-jira-parked',
        'title','Arrival title must not replace parked title',
        'idempotencyKey','canonical-jira-parked',
        'board','work','stage','landing','url','https://example.invalid/browse/OPS-402',
        'metadata',jsonb_build_object('key','OPS-NEW','project','OTHER',
            'labels',jsonb_build_array('parked-label'),'creator','arrival-bot')),
    statement_timestamp());
\endif

INSERT INTO factory_intake_decisions (id, org_id, factory_project_id, idempotency_key, outcome,
    evaluator, source_key, title, arrival, decided_at)
SELECT ('e3190001-0000-4000-8000-00000000040' || :'suffix')::uuid, 'local',
    'e3100000-0000-4000-8000-000000000001',
    'canonical-jira-arrival-' || :'suffix', 'not_routed', 'intake-order',
    'canonical-jira-fill-only',
    CASE WHEN :'suffix'='1' THEN 'Arrival title must not replace work title' ELSE 'Repeat no-missing source arrival' END,
    jsonb_build_object('type','upsertLinkedWorkItem','source','jira-issue',
        'sourceKey','canonical-jira-fill-only',
        'title',CASE WHEN :'suffix'='1' THEN 'Arrival title must not replace work title'
            ELSE 'Repeat no-missing source arrival' END,
        'idempotencyKey','canonical-jira-arrival-' || :'suffix',
        'board','work','stage','landing','url','https://example.invalid/browse/OPS-401',
        'metadata',jsonb_build_object('key','OPS-NEW','project','OTHER',
            'labels',jsonb_build_array('new-label',jsonb_build_object('name','named-label')),
            'creator','arrival-bot')),
    statement_timestamp();
COMMIT;
SQL
}
