# Verbatim SQL from attention-get-edge-fixtures.sql. Usage: . sql/attention-get-edge-fixtures.sh; attention_get_edge_fixtures_sql | psql ...
attention_get_edge_fixtures_sql() {
  cat <<'SQL'
-- Supplemental rows for GET attention edge cases absent from the frozen 63-case oracle.
-- Load only after attention-get-fixtures.sql and the application's storage schema. The
-- dedicated project keeps these rows from changing the checked-in oracle responses.
\set ON_ERROR_STOP 1
BEGIN;
DELETE FROM factory_attention_receipts WHERE factory_project_id = 'a2000000-0000-4000-8000-0000000000d4';
DELETE FROM factory_deferred_decisions WHERE factory_project_id = 'a2000000-0000-4000-8000-0000000000d4';
DELETE FROM factory_board_items WHERE factory_project_id = 'a2000000-0000-4000-8000-0000000000d4';
DELETE FROM factory_work_items WHERE factory_project_id = 'a2000000-0000-4000-8000-0000000000d4';
DELETE FROM factory_projects WHERE id = 'a2000000-0000-4000-8000-0000000000d4';
INSERT INTO factory_projects (id, org_id, created_by, name, environment_backfilled_at, created_at, updated_at)
VALUES ('a2000000-0000-4000-8000-0000000000d4', 'local', 'local', 'Attention edge coverage', '2026-02-01', '2026-02-01', '2026-02-01');
INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at) VALUES
 ('a3000000-0000-4000-8000-0000000000d4', 'local', 'a2000000-0000-4000-8000-0000000000d4', repeat('a', 199) || '😀' || ' searchable-tail', '2026-02-01', '2026-02-01');
INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages, stage_history, sessions, created_by, created_at, updated_at)
VALUES ('a4000000-0000-4000-8000-0000000000d4', 'local', 'a2000000-0000-4000-8000-0000000000d4', 'a3000000-0000-4000-8000-0000000000d4', 'work', '["intake"]'::jsonb, '[]'::jsonb, '{"work":{"sessionId":"edge-linked-session","threadId":"edge-linked-thread"}}'::jsonb, 'local', '2026-02-01', '2026-02-01');
-- The failure is ordered by completed_at while updated_at is deliberately later.
-- The proposed row shares that completed/updated instant to exercise deterministic tie order.
INSERT INTO factory_deferred_decisions (id, org_id, factory_project_id, evaluation_id, work_item_id, idempotency_key, causal_chain, actor, decision, status, attempts, failure_occurrence, available_at, last_error, failure_code, completed_at, created_at, updated_at) VALUES
 ('a5000000-0000-4000-8000-0000000000d1', 'local', 'a2000000-0000-4000-8000-0000000000d4', 'edge-failed', 'a4000000-0000-4000-8000-0000000000d4', 'edge-failed', '[]', NULL, '{"type":"invokeSkill","role":"work"}', 'failed', 1, 1, '2026-04-01', 'edge failure', 'run_failed', '2026-04-01 10:00+00', '2026-04-01', '2026-04-03 10:00+00'),
 ('a5000000-0000-4000-8000-0000000000d2', 'local', 'a2000000-0000-4000-8000-0000000000d4', 'edge-proposed', 'a4000000-0000-4000-8000-0000000000d4', 'edge-proposed', '[]', NULL, '{"type":"invokeSkill","role":"work"}', 'proposed', 0, 0, '2026-04-01', NULL, NULL, NULL, '2026-04-01', '2026-04-01 10:00+00'),
 ('a5000000-0000-4000-8000-0000000000d3', 'local', 'a2000000-0000-4000-8000-0000000000d4', 'edge-archived', 'a4000000-0000-4000-8000-0000000000d4', 'edge-archived', '[]', NULL, '{"type":"invokeSkill","role":"work"}', 'failed', 1, 1, '2026-04-02', 'archived edge', 'run_failed', '2026-04-02 10:00+00', '2026-04-02', '2026-04-02 10:00+00');
INSERT INTO factory_attention_receipts (id, org_id, factory_project_id, user_id, kind, source_id, occurrence, state, read_at, archived_at, created_at, updated_at)
VALUES ('a6000000-0000-4000-8000-0000000000d3', 'local', 'a2000000-0000-4000-8000-0000000000d4', 'local', 'automation-failed', 'a5000000-0000-4000-8000-0000000000d3', 1, 'archived', '2026-04-04', '2026-04-04 01:00+00', '2026-04-04', '2026-04-04 01:00+00');
COMMIT;
SQL
}
