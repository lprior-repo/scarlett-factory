-- Only for the isolated, vendor-initialized Scarlett replay database.
BEGIN;
DELETE FROM audit_events WHERE org_id = 'local' AND action = 'factory.work_item.updated'
  AND targets::jsonb @> '[{"type":"work_item"}]'
  AND (targets::jsonb -> 0 ->> 'id') IN (
    '72000000-0000-4000-8000-000000000011', '72000000-0000-4000-8000-000000000012');
DELETE FROM factory_work_item_sources WHERE id = '73000000-0000-4000-8000-000000000011';
DELETE FROM factory_board_items WHERE id IN (
  '72000000-0000-4000-8000-000000000011', '72000000-0000-4000-8000-000000000012',
  '72000000-0000-4000-8000-00000000001a', '72000000-0000-4000-8000-00000000001b',
  '72000000-0000-4000-8000-00000000001c');
DELETE FROM factory_work_items WHERE id IN (
  '71000000-0000-4000-8000-000000000011', '71000000-0000-4000-8000-000000000012',
  '71000000-0000-4000-8000-00000000001a', '71000000-0000-4000-8000-00000000001b',
  '71000000-0000-4000-8000-00000000001c');
INSERT INTO factory_work_items (id, org_id, factory_project_id, title, description, created_at, updated_at)
VALUES
  ('71000000-0000-4000-8000-000000000011', 'local', 'a1000000-0000-4000-8000-000000000001',
   'Manual patch card', 'Before', '2026-01-10 00:00:00+00', '2026-01-10 00:00:00+00'),
  ('71000000-0000-4000-8000-000000000012', 'local', 'a1000000-0000-4000-8000-000000000001',
   'Sourced patch card', 'Source description', '2026-01-10 00:00:00+00', '2026-01-10 00:00:00+00');
INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages, stage_history,
  sessions, metadata, revision, created_by, created_at, updated_at, changed_at)
VALUES
  ('72000000-0000-4000-8000-000000000011', 'local', 'a1000000-0000-4000-8000-000000000001',
   '71000000-0000-4000-8000-000000000011', 'work', '["planning"]', '[]',
   '{"planning":{"sessionId":"old-session","branch":"before","threadId":"thread-before","startedBy":"local"}}',
   '{"untouched":true,"keep":"old","factoryPullRequestReconciliation":"open"}',
   7, 'local', '2026-01-10 00:00:00+00', '2026-01-10 00:00:00+00', '2026-01-10 00:00:00+00'),
  ('72000000-0000-4000-8000-000000000012', 'local', 'a1000000-0000-4000-8000-000000000001',
   '71000000-0000-4000-8000-000000000012', 'work', '["planning"]', '[]', '{}', '{"keep":true}',
   3, 'local', '2026-01-10 00:00:00+00', '2026-01-10 00:00:00+00', '2026-01-10 00:00:00+00');
INSERT INTO factory_work_item_sources (id, org_id, factory_project_id, work_item_id, provider,
  integration_id, source_type, external_id, source_key, labels, metadata, role, synced_at, created_at, updated_at)
VALUES ('73000000-0000-4000-8000-000000000011', 'local', 'a1000000-0000-4000-8000-000000000001',
  '71000000-0000-4000-8000-000000000012', 'github', 'github', 'issue', 'issue:patch-source',
  'github:issue:patch-source', '["test"]', '{"author":"fixture"}', 'origin',
  '2026-01-10 00:00:00+00', '2026-01-10 00:00:00+00', '2026-01-10 00:00:00+00');
-- Two cards already in a malformed loop, and a valid card in another local project.
INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
SELECT ('71000000-0000-4000-8000-00000000001' || suffix)::uuid, 'local',
       'a1000000-0000-4000-8000-00000000000' || project, title,
       '2026-01-09T00:00:00Z'::timestamptz, '2026-01-09T00:00:00Z'::timestamptz
FROM (VALUES ('a','1','Existing loop A'), ('b','1','Existing loop B'), ('c','2','Other project card'))
     AS fixture (suffix, project, title);
INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, parent_board_item_id,
  board, stages, stage_history, sessions, revision, created_by, created_at, updated_at, changed_at)
SELECT ('72000000-0000-4000-8000-00000000001' || suffix)::uuid, 'local',
       'a1000000-0000-4000-8000-00000000000' || project,
       '71000000-0000-4000-8000-00000000001' || suffix,
       '72000000-0000-4000-8000-00000000001' || parent,
       'work', '["planning"]'::jsonb, '[]'::jsonb, '{}'::jsonb, 1, 'local',
       '2026-01-09T00:00:00Z'::timestamptz, '2026-01-09T00:00:00Z'::timestamptz, '2026-01-09T00:00:00Z'::timestamptz
FROM (VALUES ('a','1','b'), ('b','1','a'), ('c','2',NULL)) AS fixture (suffix, project, parent);
COMMIT;
