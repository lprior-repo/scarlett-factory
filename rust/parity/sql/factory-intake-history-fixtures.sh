# Verbatim SQL from factory-intake-history-fixtures.sql. Usage: . sql/factory-intake-history-fixtures.sh; factory_intake_history_fixtures_sql | psql ...
factory_intake_history_fixtures_sql() {
  cat <<'SQL'
-- Synthetic intake history in the disposable Factory parity database.
BEGIN;
DELETE FROM factory_intake_decisions WHERE idempotency_key LIKE 'parity-intake-history:%';

INSERT INTO factory_intake_decisions (
  id, org_id, factory_project_id, idempotency_key, outcome, evaluator, board_key, route_id,
  reason, source_key, title, url, arrival, decided_at, resolved_at, resolved_by
)
SELECT ('77000000-0000-4000-8000-' || lpad(n::text, 12, '0'))::uuid,
       org_id, 'a1000000-0000-4000-8000-' || lpad(project::text, 12, '0'),
       'parity-intake-history:decision:' || n, outcome, evaluator, board_key, route_id,
       reason, source_key, title, url, '{"opaque":"not part of the list DTO"}'::jsonb,
       decided_at::timestamptz, resolved_at::timestamptz, CASE WHEN resolved_at IS NOT NULL THEN 'local' END
FROM (VALUES
  (1, 'local', 1, 'not_routed', 'intake-order', NULL, NULL, NULL, NULL,
   'First tied arrival', NULL, '2026-01-02T00:00:00.012Z', NULL),
  (2, 'local', 1, 'not_routed', 'route-list', 'work', 'old-rule', 'No board matched', 'source-2',
   'Second tied arrival', 'https://example.invalid/item/2', '2026-01-02T00:00:00.012Z', NULL),
  (3, 'local', 1, 'not_routed', 'intake-order', NULL, NULL, NULL, NULL,
   'Last arrival, including non-ASCII: 🦀', NULL, '2026-01-03T00:00:00.123456Z', NULL),
  (4, 'local', 1, 'not_routed', 'intake-order', NULL, NULL, NULL, NULL,
   'Already filed', NULL, '2026-01-01T00:00:00Z', '2026-01-04T00:00:00Z'),
  (5, 'local', 1, 'placed', 'intake-order', NULL, NULL, NULL, NULL,
   'Placed at intake', NULL, '2026-01-01T00:00:00Z', NULL),
  (6, 'other-org', 1, 'not_routed', 'intake-order', NULL, NULL, NULL, NULL,
   'Foreign organization on the same project key', NULL, '2026-01-01T00:00:00Z', NULL),
  (7, 'local', 2, 'not_routed', 'intake-order', NULL, NULL, NULL, NULL,
   'Same organization on another project', NULL, '2026-01-01T00:00:00Z', NULL),
  (8, 'local', 7, 'not_routed', 'intake-order', NULL, NULL, NULL, NULL,
   'Orphan scope on the other organization project', NULL, '2026-01-01T00:00:00Z', NULL)
) AS cases(n, org_id, project, outcome, evaluator, board_key, route_id, reason, source_key, title, url, decided_at, resolved_at);

INSERT INTO factory_intake_decisions (
  id, org_id, factory_project_id, idempotency_key, outcome, evaluator, board_key,
  route_id, reason, title, decided_at
)
SELECT ('78000000-0000-4000-8000-' || lpad(n::text, 12, '0'))::uuid,
       org_id, 'a1000000-0000-4000-8000-' || lpad(project::text, 12, '0'),
       'parity-intake-history:skip:' || n, outcome, 'intake-order', 'work', route_id, 'Target cannot take card', title,
       date_trunc('milliseconds', statement_timestamp()) - age
FROM (VALUES
  (1, 'local', 1, 'rule_skipped', 'group-a', 'First at the tied time', interval '2 hours'),
  (2, 'local', 1, 'rule_skipped', 'group-a', 'Newest by UUID tiebreak', interval '2 hours'),
  (3, 'local', 1, 'rule_skipped', 'group-b', 'Newest group by first appearance', interval '1 hour'),
  (4, 'local', 1, 'rule_skipped', 'group-a', 'Older skip in the window', interval '28 days'),
  (5, 'local', 1, 'rule_skipped', 'group-a', 'Outside the window', interval '31 days'),
  (6, 'local', 1, 'rule_skipped', 'old-only', 'No current skips', interval '31 days'),
  (7, 'local', 1, 'rule_skipped', NULL, 'No rule', interval '10 minutes'),
  (8, 'local', 1, 'rule_skipped', '', 'No rule: empty ID', interval '10 minutes'),
  (9, 'other-org', 1, 'rule_skipped', 'group-a', 'Hidden organization', interval '5 minutes'),
  (10, 'local', 2, 'rule_skipped', 'group-a', 'Hidden project', interval '5 minutes'),
  (11, 'local', 1, 'rule_retired', 'group-a', 'Retired, not skipped', interval '5 minutes'),
  (12, 'local', 1, 'rule_skipped', '10', 'Array-index rule sorted first', interval '3 hours'),
  (13, 'local', 1, 'rule_skipped', '2', 'Lower array-index key', interval '4 hours')
  UNION ALL
  SELECT n, 'local', 1, 'rule_skipped', 'group-c', 'Skip ' || n, interval '3 days'
  FROM generate_series(1001, 1505) AS batch(n)
) AS cases(n, org_id, project, outcome, route_id, title, age);
COMMIT;
SQL
}
