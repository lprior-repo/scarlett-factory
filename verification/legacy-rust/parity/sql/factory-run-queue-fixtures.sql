-- Run only in the disposable Factory lab after loading project-storage-fixtures.sql.
BEGIN;
SET LOCAL TIME ZONE 'UTC';

DELETE FROM factory_deferred_decisions WHERE idempotency_key LIKE 'parity-run-queue-%';
DELETE FROM factory_board_items WHERE id IN (
    '72000000-0000-4000-8000-000000000123',
    '72000000-0000-4000-8000-000000000321',
    '72000000-0000-4000-8000-000000000111'
);

INSERT INTO factory_deferred_decisions (
    id, org_id, factory_project_id, evaluation_id, work_item_id, idempotency_key,
    causal_chain, actor, decision, status, attempts, available_at, lease_expires_at, created_at, updated_at
)
SELECT ('76000000-0000-4000-8000-' || lpad(n::text, 12, '0'))::uuid,
    org, 'a1000000-0000-4000-8000-000000000001', 'queue-evaluation', card,
    'parity-run-queue-' || n, chain::jsonb,
    CASE WHEN human THEN '{"type":"github","human":true,"trusted":true,"factoryAuthored":false}'::jsonb END,
    payload::jsonb, status, 0, available::timestamptz, expiry::timestamptz,
    '2024-02-01T00:00:00Z'::timestamptz + n * interval '1 minute',
    '2024-02-01T01:00:04.001567Z'::timestamptz + n * interval '1 minute'
FROM (VALUES
    (1, 'local', '72000000-0000-4000-8000-000000000001', '[]', false, '{"type":"invokeSkill","skillName":"review","role":"reviewer"}', 'pending', '2024-02-01T00:30:00Z', NULL),
    (2, 'local', '72000000-0000-4000-8000-000000000002', '[]', true, '{"type":"sendMessage","role":"planner"}', 'retry', '2024-01-31T00:00:00Z', NULL),
    (3, 'local', NULL, '[]', true, '{"type":"signalActivity"}', 'leased', '2024-02-01T00:00:00Z', '2099-01-01T00:00:00Z'),
    (4, 'local', '72000000-0000-4000-8000-000000000002', '[]', true, '{"type":"sendMessage","idleBehavior":"persist"}', 'leased', '2099-01-01T00:00:00Z', '2024-02-01T00:00:00Z'),
    (5, 'local', '72000000-0000-4000-8000-000000000099', '["rule"]', true, '{"type":"sendMessage","role":19}', 'leased', '2024-02-01T00:00:00Z', NULL),
    (6, 'local', NULL, '[]', false, '{"type":"invokeSkill","skillName":"future"}', 'pending', '2099-01-01T00:00:00Z', NULL),
    (7, 'local', NULL, '[]', false, '{"type":"updateWorkItem"}', 'pending', '2024-01-31T00:00:00Z', NULL),
    (8, 'local', NULL, '[]', false, '{"type":"invokeSkill","skillName":"failed"}', 'failed', '2024-01-31T00:00:00Z', NULL),
    (9, 'other-org', NULL, '[]', false, '{"type":"invokeSkill","skillName":"foreign"}', 'pending', '2024-01-31T00:00:00Z', NULL)
) AS row(n, org, card, chain, human, payload, status, available, expiry);

-- Older automated runs never displace newer interactive replies; totals exceed 50.
INSERT INTO factory_deferred_decisions (
    id, org_id, factory_project_id, evaluation_id, idempotency_key, causal_chain, actor,
    decision, status, attempts, available_at, created_at, updated_at
)
SELECT ('76000000-0000-4000-8000-' || lpad(n::text, 12, '0'))::uuid,
    'local', 'a1000000-0000-4000-8000-000000000002', 'queue-evaluation', 'parity-run-queue-' || n,
    '[]', CASE WHEN n > 153 THEN '{"type":"github","human":true,"trusted":true,"factoryAuthored":false}'::jsonb END,
    CASE WHEN n > 153 THEN '{"type":"sendMessage"}'::jsonb ELSE '{"type":"invokeSkill"}'::jsonb END,
    'pending', 0, '2024-02-02T00:00:00Z',
    '2024-02-02T00:00:00Z'::timestamptz + n * interval '1 second', '2024-02-03T00:00:00Z'
FROM generate_series(101, 155) AS n;
INSERT INTO factory_board_items (
    id, org_id, factory_project_id, work_item_id, board, stages,
    stage_history, sessions, created_by, created_at, updated_at
) VALUES (
    '72000000-0000-4000-8000-000000000123', 'local',
    'a1000000-0000-4000-8000-000000000004',
    '71000000-0000-4000-8000-000000000123', 'work', '["planning"]',
    '[]', '{}', 'parity-corrupt-link',
    '2024-02-01T00:00:00Z', '2024-02-01T00:00:00Z'
);
INSERT INTO factory_board_items (
    id, org_id, factory_project_id, work_item_id, board, stages,
    stage_history, sessions, created_by, created_at, updated_at
) VALUES
    ('72000000-0000-4000-8000-000000000321', 'local',
     'a1000000-0000-4000-8000-000000000004',
     '71000000-0000-4000-8000-000000000321', 'work', '["planning"]',
     '[]', '{}', 'parity-corrupt-link',
     '2024-02-01T00:00:00Z', '2024-02-01T00:00:00Z'),
    ('72000000-0000-4000-8000-000000000111', 'local',
     'a1000000-0000-4000-8000-000000000004',
     '71000000-0000-4000-8000-000000000111', 'work', '["planning"]',
     '[]', '{}', 'parity-corrupt-link',
     '2024-02-01T00:00:00Z', '2024-02-01T00:00:00Z');
INSERT INTO factory_deferred_decisions (
    id, org_id, factory_project_id, evaluation_id, work_item_id, idempotency_key,
    causal_chain, decision, status, attempts, available_at, created_at, updated_at
) VALUES
    ('76000000-0000-4000-8000-000000001001', 'local',
     'a1000000-0000-4000-8000-000000000004', 'queue-evaluation',
     '72000000-0000-4000-8000-000000000321', 'parity-run-queue-corrupt-link-321',
     '[]', '{"type":"invokeSkill","skillName":"corrupt-link-probe"}',
     'pending', 0, '2024-02-01T00:00:00Z',
     '2024-02-01T00:00:00Z', '2024-02-01T00:00:00Z'),
    ('76000000-0000-4000-8000-000000001002', 'local',
     'a1000000-0000-4000-8000-000000000004', 'queue-evaluation',
     '72000000-0000-4000-8000-000000000111', 'parity-run-queue-corrupt-link-111',
     '[]', '{"type":"invokeSkill","skillName":"corrupt-link-probe"}',
     'pending', 0, '2024-02-01T00:00:00Z',
     '2024-02-02T00:00:00Z', '2024-02-02T00:00:00Z');
INSERT INTO factory_deferred_decisions (
    id, org_id, factory_project_id, evaluation_id, work_item_id, idempotency_key,
    causal_chain, decision, status, attempts, available_at, created_at, updated_at
) VALUES (
    '76000000-0000-4000-8000-000000000999', 'local',
    'a1000000-0000-4000-8000-000000000004', 'queue-evaluation',
    '72000000-0000-4000-8000-000000000123', 'parity-run-queue-corrupt-link',
    '[]', '{"type":"invokeSkill","skillName":"corrupt-link-probe"}',
    'pending', 0, '2024-02-01T00:00:00Z',
    '2024-02-01T00:00:00Z', '2024-02-01T00:00:00Z'
);

-- Legacy-only queue projection: project ...0008 mixes one normalized card, one legacy card
-- the split migration never copied (its source triple github:issue:842 is occupied by the
-- normalized card's source row), one legacy card the backfill never reached, and one
-- tombstoned legacy card. Native serves 200 with every card projected from its authority:
-- the review-board conflict card aliases to work/pr-review, the tombstoned card is excluded.
DELETE FROM factory_deferred_decisions WHERE idempotency_key LIKE 'parity-run-queue-legacy-%';
DELETE FROM factory_board_item_tombstones WHERE id IN ('73000000-0000-4000-8000-000000000804');
DELETE FROM factory_board_items WHERE id IN ('72000000-0000-4000-8000-000000000801');
DELETE FROM factory_work_item_sources WHERE factory_project_id = 'a1000000-0000-4000-8000-000000000008';
DELETE FROM factory_work_items WHERE factory_project_id = 'a1000000-0000-4000-8000-000000000008';
DELETE FROM work_items WHERE factory_project_id = 'a1000000-0000-4000-8000-000000000008';
DELETE FROM factory_projects WHERE id = 'a1000000-0000-4000-8000-000000000008';

INSERT INTO factory_projects (
  id, org_id, created_by, name, description, default_model_id, model_scope, default_thinking_level,
  model_packs, default_model_pack_id, sandbox_working_directory, sandbox_settings,
  workspace_setup_command, active_template_id, active_template_heads, last_build_id,
  last_build_heads, last_build_inputs, last_build_attempted_at, last_push_build_at,
  build_start_uncertain, build_start_uncertain_since, build_on_push_enabled,
  build_push_debounce_minutes, self_review_enabled, auto_run_enabled,
  environment_backfilled_at, created_at, updated_at
) VALUES (
  'a1000000-0000-4000-8000-000000000008', 'local', 'local', 'Legacy mixed queue', NULL,
  'anthropic/claude-x', 'hybrid', 'high',
  NULL, NULL, '/workspace/legacy-mixed', '{}',
  'make setup', NULL, NULL, NULL,
  NULL, NULL, NULL, NULL,
  false, NULL, false, 30, false, false,
  '2026-01-01 00:00:00+00', '2026-01-01 00:00:07+00', '2026-01-10 09:00:00+00'
);

INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at) VALUES
  ('71000000-0000-4000-8000-000000000801', 'local',
   'a1000000-0000-4000-8000-000000000008', 'Normalized mixed card',
   '2024-02-01T00:00:00Z', '2024-02-01T00:00:00Z');

INSERT INTO factory_board_items (
  id, org_id, factory_project_id, work_item_id, board, stages,
  stage_history, sessions, created_by, created_at, updated_at
) VALUES (
  '72000000-0000-4000-8000-000000000801', 'local',
  'a1000000-0000-4000-8000-000000000008', '71000000-0000-4000-8000-000000000801',
  'work', '["planning"]', '[]', '{}', 'parity-legacy-queue',
  '2024-02-01T00:00:00Z', '2024-02-01T00:00:00Z'
);

INSERT INTO factory_work_item_sources (
  id, org_id, factory_project_id, work_item_id, provider, integration_id,
  source_type, external_id, key, labels, created_at, updated_at
) VALUES (
  gen_random_uuid(), 'local', 'a1000000-0000-4000-8000-000000000008',
  '71000000-0000-4000-8000-000000000801', 'github', 'github',
  'issue', 'issue:842', '#842', '[]',
  '2024-02-01T00:00:00Z', '2024-02-01T00:00:00Z'
);

INSERT INTO work_items (
  id, org_id, factory_project_id, board, external_source, title,
  stages, stage_history, sessions, metadata, created_by, created_at, updated_at
) VALUES
  ('73000000-0000-4000-8000-000000000802', 'local',
   'a1000000-0000-4000-8000-000000000008', 'work',
   '{"type":"issue","integrationId":"github","externalId":"843"}',
   'Legacy mixed card', '["building"]', '[]', '{}',
   '{"githubIssueNumber":843}', 'parity-legacy-queue',
   '2024-02-01T00:00:00Z', '2024-02-01T00:00:00Z'),
  ('73000000-0000-4000-8000-000000000803', 'local',
   'a1000000-0000-4000-8000-000000000008', 'review',
   '{"type":"issue","integrationId":"github","externalId":"842"}',
   'Legacy review conflict card', '["review"]', '[]', '{}',
   '{"githubIssueNumber":842}', 'parity-legacy-queue',
   '2024-02-01T00:00:00Z', '2024-02-01T00:00:00Z'),
  ('73000000-0000-4000-8000-000000000804', 'local',
   'a1000000-0000-4000-8000-000000000008', 'work', NULL,
   'Tombstoned legacy card', '["done"]', '[]', '{}', NULL,
   'parity-legacy-queue', '2024-02-01T00:00:00Z', '2024-02-01T00:00:00Z');

INSERT INTO factory_board_item_tombstones (id, org_id, factory_project_id, deleted_at) VALUES
  ('73000000-0000-4000-8000-000000000804', 'local',
   'a1000000-0000-4000-8000-000000000008', '2024-02-01T00:00:00Z');

INSERT INTO factory_deferred_decisions (
  id, org_id, factory_project_id, evaluation_id, work_item_id, idempotency_key,
  causal_chain, decision, status, attempts, available_at, created_at, updated_at
) VALUES
  ('76000000-0000-4000-8000-000000008001', 'local',
   'a1000000-0000-4000-8000-000000000008', 'parity-legacy-evaluation',
   '72000000-0000-4000-8000-000000000801', 'parity-run-queue-legacy-normalized',
   '[]', '{"type":"invokeSkill","skillName":"qa-mixed-normalized"}',
   'pending', 0, '2024-02-01T00:00:00Z', '2024-02-01T00:00:00Z', '2024-02-01T00:00:00Z'),
  ('76000000-0000-4000-8000-000000008002', 'local',
   'a1000000-0000-4000-8000-000000000008', 'parity-legacy-evaluation',
   '73000000-0000-4000-8000-000000000802', 'parity-run-queue-legacy-only',
   '[]', '{"type":"invokeSkill","skillName":"qa-mixed-legacy"}',
   'pending', 0, '2024-02-01T00:00:01Z', '2024-02-01T00:00:01Z', '2024-02-01T00:00:01Z'),
  ('76000000-0000-4000-8000-000000008003', 'local',
   'a1000000-0000-4000-8000-000000000008', 'parity-legacy-evaluation',
   '73000000-0000-4000-8000-000000000803', 'parity-run-queue-legacy-conflict',
   '[]', '{"type":"invokeSkill","skillName":"qa-mixed-conflict"}',
   'pending', 0, '2024-02-01T00:00:02Z', '2024-02-01T00:00:02Z', '2024-02-01T00:00:02Z'),
  ('76000000-0000-4000-8000-000000008004', 'local',
   'a1000000-0000-4000-8000-000000000008', 'parity-legacy-evaluation',
   '73000000-0000-4000-8000-000000000804', 'parity-run-queue-legacy-tombstoned',
   '[]', '{"type":"invokeSkill","skillName":"qa-mixed-tombstoned"}',
   'pending', 0, '2024-02-01T00:00:03Z', '2024-02-01T00:00:03Z', '2024-02-01T00:00:03Z');

-- Suppress the legacy dispatcher's changes to only these synthetic decisions.
-- The real HTTP server still boots and reads the real scoped work-item store.
CREATE OR REPLACE FUNCTION parity_hold_run_queue() RETURNS trigger LANGUAGE plpgsql
AS $$
BEGIN
    -- The vendor re-reads the row after an UPDATE, even if a trigger returned NULL.
    -- Roll back the attempted claim so it cannot reserve a process slot.
    RAISE EXCEPTION 'run queue fixture is read-only' USING ERRCODE = '42501';
END
$$;
CREATE OR REPLACE TRIGGER parity_hold_run_queue
BEFORE UPDATE ON factory_deferred_decisions
FOR EACH ROW WHEN (OLD.idempotency_key LIKE 'parity-run-queue-%')
EXECUTE FUNCTION parity_hold_run_queue();
COMMIT;
