BEGIN;
DELETE FROM factory_work_item_sources WHERE factory_project_id = 'e6a00000-0000-4000-8000-000000000001';
DELETE FROM factory_board_item_tombstones WHERE factory_project_id = 'e6a00000-0000-4000-8000-000000000001';
DELETE FROM factory_board_items WHERE factory_project_id = 'e6a00000-0000-4000-8000-000000000001';
DELETE FROM factory_work_items WHERE factory_project_id = 'e6a00000-0000-4000-8000-000000000001';
DELETE FROM factory_board_phases WHERE org_id = 'local' AND factory_project_id = 'e6a00000-0000-4000-8000-000000000001';
DELETE FROM factory_boards WHERE org_id = 'local' AND factory_project_id = 'e6a00000-0000-4000-8000-000000000001';
DELETE FROM factory_board_definition_versions WHERE org_id = 'local' AND factory_project_id = 'e6a00000-0000-4000-8000-000000000001';
DELETE FROM factory_projects WHERE id = 'e6a00000-0000-4000-8000-000000000001';

INSERT INTO factory_projects (id, org_id, created_by, name, environment_backfilled_at, created_at, updated_at)
VALUES ('e6a00000-0000-4000-8000-000000000001', 'local', 'local', 'Metrics boards parity', now(), now(), now());

INSERT INTO factory_board_definition_versions
  (id, org_id, factory_project_id, version, updated_at, seeded_boards, applied_migrations)
VALUES
  ('e6b00000-0000-4000-8000-000000000001', 'local', 'e6a00000-0000-4000-8000-000000000001',
   'fixture-boards-v1', now(), '["work"]'::jsonb,
   '["self-review-switch-v1","auto-run-switch-v1","work-phase-runners-v1","work-phase-outcomes-v1"]'::jsonb);

INSERT INTO factory_boards
  (id, org_id, factory_project_id, board_key, name, description, "position", revision, created_by, created_at, updated_by, updated_at)
VALUES
  ('e6b10000-0000-4000-8000-000000000001', 'local', 'e6a00000-0000-4000-8000-000000000001', 'work', 'Work', NULL, 0, 1, 'factory', now(), 'factory', now()),
  ('e6b10000-0000-4000-8000-000000000002', 'local', 'e6a00000-0000-4000-8000-000000000001', 'delivery', 'Delivery', NULL, 1, 1, 'local', now(), 'local', now());

INSERT INTO factory_board_phases
  (id, org_id, factory_project_id, board_key, phase_key, "position", name, description, kind, runner, next_phases, auto_start, auto_start_when, exit_tool, tools, outcomes)
VALUES
  ('e6b20000-0000-4000-8000-000000000001', 'local', 'e6a00000-0000-4000-8000-000000000001', 'work', 'intake', 0, 'Intake', NULL, 'resting', NULL, '["planning","pr-review","done","canceled"]'::jsonb, false, NULL, NULL, NULL, NULL),
  ('e6b20000-0000-4000-8000-000000000002', 'local', 'e6a00000-0000-4000-8000-000000000001', 'work', 'planning', 1, 'Planning', NULL, 'working', '{"skill":"factory-plan","context":"work"}'::jsonb, '["execute","intake","done","canceled"]'::jsonb, false, NULL, NULL, NULL, NULL),
  ('e6b20000-0000-4000-8000-000000000003', 'local', 'e6a00000-0000-4000-8000-000000000001', 'work', 'execute', 2, 'Building', NULL, 'working', '{"skill":"factory-build","context":"work"}'::jsonb, '["pr-review","planning","done","canceled"]'::jsonb, false, NULL, NULL, NULL, NULL),
  ('e6b20000-0000-4000-8000-000000000004', 'local', 'e6a00000-0000-4000-8000-000000000001', 'work', 'pr-review', 3, 'In review', NULL, 'working', '{"skill":"factory-review","context":"review"}'::jsonb, '["intake","planning","execute","done","canceled"]'::jsonb, false, NULL, NULL, NULL, NULL),
  ('e6b20000-0000-4000-8000-000000000005', 'local', 'e6a00000-0000-4000-8000-000000000001', 'work', 'done', 4, 'Done', NULL, 'terminal', NULL, '["pr-review"]'::jsonb, false, NULL, NULL, NULL, NULL),
  ('e6b20000-0000-4000-8000-000000000006', 'local', 'e6a00000-0000-4000-8000-000000000001', 'work', 'canceled', 5, 'Canceled', NULL, 'terminal', NULL, '["intake","pr-review"]'::jsonb, false, NULL, NULL, NULL, NULL),
  ('e6b20000-0000-4000-8000-000000000007', 'local', 'e6a00000-0000-4000-8000-000000000001', 'delivery', 'backlog', 0, 'Backlog', NULL, 'resting', NULL, '["build","shipped","abandoned"]'::jsonb, false, NULL, NULL, NULL, NULL),
  ('e6b20000-0000-4000-8000-000000000008', 'local', 'e6a00000-0000-4000-8000-000000000001', 'delivery', 'build', 1, 'Building', NULL, 'working', '{"context":"work"}'::jsonb, '["shipped","abandoned","backlog"]'::jsonb, false, NULL, NULL, NULL, NULL),
  ('e6b20000-0000-4000-8000-000000000009', 'local', 'e6a00000-0000-4000-8000-000000000001', 'delivery', 'shipped', 2, 'Shipped', NULL, 'terminal', NULL, '[]'::jsonb, false, NULL, NULL, NULL, NULL),
  ('e6b20000-0000-4000-8000-00000000000a', 'local', 'e6a00000-0000-4000-8000-000000000001', 'delivery', 'abandoned', 3, 'Abandoned', NULL, 'terminal', NULL, '[]'::jsonb, false, NULL, NULL, NULL, NULL);

INSERT INTO factory_work_items (id, org_id, factory_project_id, title, revision, created_at, updated_at)
VALUES
  ('e6d00000-0000-4000-8000-000000000001', 'local', 'e6a00000-0000-4000-8000-000000000001', 'Delivery building', 1, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
  ('e6d00000-0000-4000-8000-000000000002', 'local', 'e6a00000-0000-4000-8000-000000000001', 'Delivery shipped', 1, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
  ('e6d00000-0000-4000-8000-000000000003', 'local', 'e6a00000-0000-4000-8000-000000000001', 'Delivery abandoned', 1, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
  ('e6d00000-0000-4000-8000-000000000004', 'local', 'e6a00000-0000-4000-8000-000000000001', 'Defaulted to work', 1, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
  ('e6d00000-0000-4000-8000-000000000005', 'local', 'e6a00000-0000-4000-8000-000000000001', 'Work done', 1, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
  ('e6d00000-0000-4000-8000-000000000006', 'local', 'e6a00000-0000-4000-8000-000000000001', 'Work canceled', 1, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
  ('e6d00000-0000-4000-8000-000000000007', 'local', 'e6a00000-0000-4000-8000-000000000001', 'Work building', 1, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
  ('e6d00000-0000-4000-8000-000000000008', 'local', 'e6a00000-0000-4000-8000-000000000001', 'Uninstalled board', 1, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
  ('e6d00000-0000-4000-8000-000000000009', 'local', 'e6a00000-0000-4000-8000-000000000001', 'Undeclared work phase', 1, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
  ('e6d00000-0000-4000-8000-00000000000a', 'local', 'e6a00000-0000-4000-8000-000000000001', 'Undeclared delivery phase', 1, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
  ('e6d00000-0000-4000-8000-00000000000b', 'local', 'e6a00000-0000-4000-8000-000000000001', 'No factory run', 1, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');

INSERT INTO factory_board_items
  (id, org_id, factory_project_id, work_item_id, board, stages, stage_history, sessions, revision, created_by, created_at, updated_at, changed_at)
VALUES
  ('e6c00000-0000-4000-8000-000000000001', 'local', 'e6a00000-0000-4000-8000-000000000001', 'e6d00000-0000-4000-8000-000000000001', 'delivery', '["build"]',
   '[{"stage":"backlog","enteredAt":"2026-01-02T08:00:00.000Z","exitedAt":"2026-01-02T09:00:00.000Z","exitedBy":"agent:worker"},{"stage":"build","enteredAt":"2026-01-02T09:00:00.000Z"}]',
   '{"run-1":{}}', 1, 'local', '2026-01-01T00:00:00Z', '2026-01-02T09:00:00Z', '2026-01-02T09:00:00Z'),
  ('e6c00000-0000-4000-8000-000000000002', 'local', 'e6a00000-0000-4000-8000-000000000001', 'e6d00000-0000-4000-8000-000000000002', 'delivery', '["shipped"]',
   '[{"stage":"backlog","enteredAt":"2026-01-02T10:00:00.000Z","exitedAt":"2026-01-02T11:00:00.000Z"},{"stage":"build","enteredAt":"2026-01-02T11:00:00.000Z","exitedAt":"2026-01-02T12:00:00.000Z","exitedBy":"agent:worker"},{"stage":"shipped","enteredAt":"2026-01-02T12:00:00.000Z"}]',
   '{"run-1":{}}', 1, 'local', '2026-01-01T00:00:00Z', '2026-01-02T12:00:00Z', '2026-01-02T12:00:00Z'),
  ('e6c00000-0000-4000-8000-000000000003', 'local', 'e6a00000-0000-4000-8000-000000000001', 'e6d00000-0000-4000-8000-000000000003', 'delivery', '["abandoned"]',
   '[{"stage":"backlog","enteredAt":"2026-01-02T13:00:00.000Z","exitedAt":"2026-01-02T14:00:00.000Z"},{"stage":"build","enteredAt":"2026-01-02T14:00:00.000Z","exitedAt":"2026-01-02T15:00:00.000Z"},{"stage":"abandoned","enteredAt":"2026-01-02T15:00:00.000Z"}]',
   '{"run-1":{}}', 1, 'local', '2026-01-01T00:00:00Z', '2026-01-02T15:00:00Z', '2026-01-02T15:00:00Z'),
  ('e6c00000-0000-4000-8000-000000000004', 'local', 'e6a00000-0000-4000-8000-000000000001', 'e6d00000-0000-4000-8000-000000000004', NULL, '["intake"]',
   '[{"stage":"intake","enteredAt":"2026-01-03T08:00:00.000Z"}]',
   '{"run-1":{}}', 1, 'local', '2026-01-01T00:00:00Z', '2026-01-03T08:00:00Z', '2026-01-03T08:00:00Z'),
  ('e6c00000-0000-4000-8000-000000000005', 'local', 'e6a00000-0000-4000-8000-000000000001', 'e6d00000-0000-4000-8000-000000000005', 'work', '["done"]',
   '[{"stage":"intake","enteredAt":"2026-01-03T09:00:00.000Z","exitedAt":"2026-01-03T10:00:00.000Z"},{"stage":"planning","enteredAt":"2026-01-03T10:00:00.000Z","exitedAt":"2026-01-03T11:00:00.000Z","exitedBy":"agent:worker"},{"stage":"execute","enteredAt":"2026-01-03T11:00:00.000Z","exitedAt":"2026-01-03T12:00:00.000Z","exitedBy":"agent:worker"},{"stage":"pr-review","enteredAt":"2026-01-03T12:00:00.000Z","exitedAt":"2026-01-03T13:00:00.000Z","exitedBy":"agent:reviewer"},{"stage":"done","enteredAt":"2026-01-03T13:00:00.000Z"}]',
   '{"run-1":{}}', 1, 'local', '2026-01-01T00:00:00Z', '2026-01-03T13:00:00Z', '2026-01-03T13:00:00Z'),
  ('e6c00000-0000-4000-8000-000000000006', 'local', 'e6a00000-0000-4000-8000-000000000001', 'e6d00000-0000-4000-8000-000000000006', 'work', '["canceled"]',
   '[{"stage":"intake","enteredAt":"2026-01-04T08:00:00.000Z","exitedAt":"2026-01-04T09:00:00.000Z","exitedBy":"factory:LocalUser"},{"stage":"canceled","enteredAt":"2026-01-04T09:00:00.000Z"}]',
   '{"run-1":{}}', 1, 'local', '2026-01-01T00:00:00Z', '2026-01-04T09:00:00Z', '2026-01-04T09:00:00Z'),
  ('e6c00000-0000-4000-8000-000000000007', 'local', 'e6a00000-0000-4000-8000-000000000001', 'e6d00000-0000-4000-8000-000000000007', 'work', '["execute"]',
   '[{"stage":"intake","enteredAt":"2026-01-04T10:00:00.000Z","exitedAt":"2026-01-04T11:00:00.000Z"},{"stage":"planning","enteredAt":"2026-01-04T11:00:00.000Z","exitedAt":"2026-01-04T12:00:00.000Z","exitedBy":"agent:planner"},{"stage":"execute","enteredAt":"2026-01-04T12:00:00.000Z"}]',
   '{"run-1":{}}', 1, 'local', '2026-01-01T00:00:00Z', '2026-01-04T12:00:00Z', '2026-01-04T12:00:00Z'),
  ('e6c00000-0000-4000-8000-000000000008', 'local', 'e6a00000-0000-4000-8000-000000000001', 'e6d00000-0000-4000-8000-000000000008', 'ghost', '["intake"]',
   '[{"stage":"intake","enteredAt":"2026-01-05T08:00:00.000Z"}]',
   '{"run-1":{}}', 1, 'local', '2026-01-01T00:00:00Z', '2026-01-05T08:00:00Z', '2026-01-05T08:00:00Z'),
  ('e6c00000-0000-4000-8000-000000000009', 'local', 'e6a00000-0000-4000-8000-000000000001', 'e6d00000-0000-4000-8000-000000000009', 'work', '["triage"]',
   '[{"stage":"triage","enteredAt":"2026-01-05T09:00:00.000Z"}]',
   '{"run-1":{}}', 1, 'local', '2026-01-01T00:00:00Z', '2026-01-05T09:00:00Z', '2026-01-05T09:00:00Z'),
  ('e6c00000-0000-4000-8000-00000000000a', 'local', 'e6a00000-0000-4000-8000-000000000001', 'e6d00000-0000-4000-8000-00000000000a', 'delivery', '["review"]',
   '[{"stage":"review","enteredAt":"2026-01-05T10:00:00.000Z"}]',
   '{"run-1":{}}', 1, 'local', '2026-01-01T00:00:00Z', '2026-01-05T10:00:00Z', '2026-01-05T10:00:00Z'),
  ('e6c00000-0000-4000-8000-00000000000b', 'local', 'e6a00000-0000-4000-8000-000000000001', 'e6d00000-0000-4000-8000-00000000000b', 'work', '["intake"]',
   '[{"stage":"intake","enteredAt":"2026-01-06T08:00:00.000Z"}]',
   '{}', 1, 'local', '2026-01-01T00:00:00Z', '2026-01-06T08:00:00Z', '2026-01-06T08:00:00Z');

INSERT INTO factory_work_item_sources
  (id, org_id, factory_project_id, work_item_id, provider, integration_id, source_type, external_id, labels, role, revision, created_at, updated_at)
VALUES
  ('e6e00000-0000-4000-8000-000000000001', 'local', 'e6a00000-0000-4000-8000-000000000001', 'e6d00000-0000-4000-8000-000000000005', 'linear', 'fixture-linear', 'issue', 'metrics-linear-5', '[]'::jsonb, 'origin', 1, '2026-01-01T00:00:01Z', '2026-01-01T00:00:01Z'),
  ('e6e00000-0000-4000-8000-000000000002', 'local', 'e6a00000-0000-4000-8000-000000000001', 'e6d00000-0000-4000-8000-000000000005', 'github', 'fixture-github', 'pull-request', 'metrics-github-5', '[]'::jsonb, 'attached', 1, '2026-01-01T00:00:02Z', '2026-01-01T00:00:02Z'),
  ('e6e00000-0000-4000-8000-000000000003', 'local', 'e6a00000-0000-4000-8000-000000000001', 'e6d00000-0000-4000-8000-000000000002', 'github', 'fixture-github', 'pull-request', 'metrics-github-2', '[]'::jsonb, 'origin', 1, '2026-01-01T00:00:03Z', '2026-01-01T00:00:03Z'),
  ('e6e00000-0000-4000-8000-000000000004', 'local', 'e6a00000-0000-4000-8000-000000000001', 'e6d00000-0000-4000-8000-000000000006', 'github', 'fixture-github', 'issue', 'metrics-github-6', '[]'::jsonb, 'attached', 1, '2026-01-01T00:00:04Z', '2026-01-01T00:00:04Z');
COMMIT;
