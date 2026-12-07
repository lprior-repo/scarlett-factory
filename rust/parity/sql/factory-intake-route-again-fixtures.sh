# Verbatim SQL from factory-intake-route-again-fixtures.sql. Usage: . sql/factory-intake-route-again-fixtures.sh; factory_intake_route_again_fixtures_sql | psql ...
factory_intake_route_again_fixtures_sql() {
  cat <<'SQL'
-- Refusal-only Route again cases for the disposable Factory parity database.
BEGIN;
DELETE FROM factory_intake_decisions WHERE id::text LIKE 'e3180001-%';
INSERT INTO factory_intake_decisions (
    id, org_id, factory_project_id, idempotency_key, outcome, evaluator,
    board_key, route_id, reason, source_key, title, url, arrival, decided_at,
    resolved_at, resolved_by
)
VALUES
    ('e3180001-0000-4000-8000-000000000001', 'local', 'e3100000-0000-4000-8000-000000000001',
     'parity-route-again:no-match', 'not_routed', 'intake-order', NULL, NULL, NULL,
     'route-again-no-match', 'Quiet outside issue', NULL,
     '{"title":"Quiet outside issue","source":"github-issue","sourceKey":"route-again-no-match","metadata":{"labels":[],"author":"casey"}}',
     '2026-01-02T00:00:00Z', NULL, NULL),
    ('e3180001-0000-4000-8000-000000000002', 'local', 'e3100000-0000-4000-8000-000000000001',
     'parity-route-again:wrong-outcome', 'placed', 'intake-order', 'work', NULL, NULL,
     'route-again-wrong-outcome', 'Already placed', NULL,
     '{"title":"Already placed","source":"github-issue","sourceKey":"route-again-wrong-outcome"}',
     '2026-01-02T00:00:01Z', NULL, NULL),
    ('e3180001-0000-4000-8000-000000000003', 'local', 'e3100000-0000-4000-8000-000000000001',
     'parity-route-again:missing-arrival', 'not_routed', 'intake-order', NULL, NULL, NULL,
     'route-again-missing-arrival', 'Missing arrival', NULL, NULL,
     '2026-01-02T00:00:02Z', NULL, NULL),
    ('e3180001-0000-4000-8000-000000000004', 'local', 'e3100000-0000-4000-8000-000000000001',
     'parity-route-again:resolved', 'not_routed', 'intake-order', NULL, NULL, NULL,
     'route-again-resolved', 'Resolved arrival', NULL,
     '{"title":"Resolved arrival","source":"github-issue","sourceKey":"route-again-resolved"}',
     '2026-01-02T00:00:03Z', '2026-01-03T00:00:00Z', 'local'),
    ('e3180001-0000-4000-8000-000000000005', 'local', 'e3100000-0000-4000-8000-000000000002',
     'parity-route-again:other-project', 'not_routed', 'intake-order', NULL, NULL, NULL,
     'route-again-other-project', 'Other project arrival', NULL,
     '{"title":"Other project arrival","source":"github-issue","sourceKey":"route-again-other-project"}',
     '2026-01-02T00:00:04Z', NULL, NULL),
    ('e3180001-0000-4000-8000-000000000006', 'other-org', 'e3100000-0000-4000-8000-000000000001',
     'parity-route-again:other-org', 'not_routed', 'intake-order', NULL, NULL, NULL,
     'route-again-other-org', 'Other organization arrival', NULL,
     '{"title":"Other organization arrival","source":"github-issue","sourceKey":"route-again-other-org"}',
     '2026-01-02T00:00:05Z', NULL, NULL),
    ('e3180001-0000-4000-8000-000000000007', 'local', 'e3100000-0000-4000-8000-000000000001',
     'parity-route-again:false-arrival', 'not_routed', 'intake-order', NULL, NULL, NULL,
     'route-again-false-arrival', 'False arrival', NULL, 'false',
     '2026-01-02T00:00:06Z', '2026-01-03T00:00:00Z', 'local');
COMMIT;
SQL
}
