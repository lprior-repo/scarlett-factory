-- Run in the disposable parity DB only, before the original boots.
-- 51: unversioned; finished legacy split with legacy rows for the project; Review redundant
--     (its rows are Done/Canceled), a board-less pull-request card, a source from another scope.
-- 52: versioned; Review redundant beside the untouched Review seed.
-- 53: versioned; Review in use (an open card on it), plus a board-less pull-request card.
-- 54: versioned; the project's own board under `review` keeps its cards.
BEGIN;
SET LOCAL TIME ZONE 'UTC';
CREATE TABLE IF NOT EXISTS factory_work_item_split_state (
  id text PRIMARY KEY, legacy_updated_at timestamptz, legacy_id text, completed_at timestamptz NOT NULL
);
CREATE TABLE IF NOT EXISTS work_items (
  id uuid PRIMARY KEY, org_id text NOT NULL, factory_project_id text NOT NULL, board text,
  external_source json, source_key text, claim_key text, parent_work_item_id text, title text NOT NULL,
  description text, stages json NOT NULL, stage_history json NOT NULL, sessions json NOT NULL,
  metadata json, triage_type text, autonomy_armed_at timestamptz, plans_preapproved_at timestamptz,
  accepted_at timestamptz, comment_count integer DEFAULT 0, feed_activity_at timestamptz,
  revision integer DEFAULT 1, created_by text NOT NULL, created_at timestamptz NOT NULL,
  updated_at timestamptz NOT NULL
);
DELETE FROM work_items WHERE factory_project_id LIKE 'a1000000-0000-4000-8000-00000000005_';
DELETE FROM factory_work_item_sources WHERE factory_project_id LIKE 'a1000000-0000-4000-8000-00000000005_'
  OR work_item_id LIKE '71900000-%';
DELETE FROM factory_board_items WHERE factory_project_id LIKE 'a1000000-0000-4000-8000-00000000005_';
DELETE FROM factory_board_item_tombstones WHERE id IN ('76900000-0000-4000-8000-000000000001', '76900000-0000-4000-8000-000000000002');
DELETE FROM factory_work_items WHERE factory_project_id LIKE 'a1000000-0000-4000-8000-00000000005_';
DELETE FROM factory_board_phases WHERE factory_project_id LIKE 'a1000000-0000-4000-8000-00000000005_';
DELETE FROM factory_boards WHERE factory_project_id LIKE 'a1000000-0000-4000-8000-00000000005_';
DELETE FROM factory_board_versions WHERE factory_project_id LIKE 'a1000000-0000-4000-8000-00000000005_';
DELETE FROM factory_board_definition_versions WHERE factory_project_id LIKE 'a1000000-0000-4000-8000-00000000005_';

INSERT INTO factory_projects (id, org_id, created_by, name, environment_backfilled_at, created_at, updated_at)
SELECT ('a1000000-0000-4000-8000-0000000000' || n)::uuid, 'local', 'local', 'Legacy review fixture ' || n,
       '2026-02-01', '2026-02-01', '2026-02-01'
FROM unnest(ARRAY['51', '52', '53', '54']) n
ON CONFLICT (id) DO NOTHING;

-- Tombstoned legacy rows; the list must not read them.
INSERT INTO work_items (id, org_id, factory_project_id, board, title, stages, stage_history, sessions,
  metadata, revision, created_by, created_at, updated_at)
VALUES
 ('76900000-0000-4000-8000-000000000001', 'local', 'a1000000-0000-4000-8000-000000000051', 'review',
  'Legacy row never listed', '["review"]', '[]', '{}', '{}', 1, 'local', '2026-01-01', '2026-01-01'),
 ('76900000-0000-4000-8000-000000000002', 'local', 'a1000000-0000-4000-8000-000000000051', 'work',
  'Legacy work row never listed', '["intake"]', '[]', '{}', '{}', 1, 'local', '2026-01-02', '2026-01-02T00:00:00.123Z');
INSERT INTO factory_board_item_tombstones (id, org_id, factory_project_id, deleted_at)
SELECT id, org_id, factory_project_id, '2026-01-01'
FROM work_items WHERE id IN ('76900000-0000-4000-8000-000000000001', '76900000-0000-4000-8000-000000000002');
INSERT INTO factory_work_item_split_state (id, legacy_updated_at, legacy_id, completed_at)
SELECT 'work_item_split', updated_at, id::text, '2026-01-03'
FROM work_items ORDER BY updated_at DESC, id DESC LIMIT 1
ON CONFLICT (id) DO UPDATE SET legacy_updated_at = excluded.legacy_updated_at,
  legacy_id = excluded.legacy_id, completed_at = excluded.completed_at;

-- (project, n, board, stages, stage_history, sessions)
CREATE TEMP TABLE legacy_review_cards ON COMMIT DROP AS
SELECT * FROM (VALUES
  ('51', 1, 'review', '["done"]',
   '[{"stage":"review","enteredAt":"2026-02-02T01:00:00Z","by":"local"},{"stage":"done","enteredAt":"2026-02-02T02:00:00Z","by":"local"}]',
   '{"review":{"sessionId":"legacy-review-session","threadId":"thread-legacy"}}'),
  ('51', 2, NULL, '["review","intake"]', 'null', '{}'),
  ('51', 3, 'review', '["canceled"]', '[]', '{}'),
  ('51', 4, 'work', '["pr-review"]', '[{"stage":"review","enteredAt":"2026-02-02T03:00:00Z","by":"local"}]', '{}'),
  ('52', 1, 'review', '["done"]', '[{"stage":"review","enteredAt":"2026-02-03T01:00:00Z","by":"local"}]', '{}'),
  ('52', 2, 'work', '["intake"]', '[]', '{}'),
  ('53', 1, 'review', '["review"]', '[{"stage":"review","enteredAt":"2026-02-04T01:00:00Z","by":"local"}]',
   '{"review":{"sessionId":"kept-review-session","threadId":"thread-kept"}}'),
  ('53', 2, NULL, '["review"]', '[{"stage":"review","enteredAt":"2026-02-04T02:00:00Z","by":"local"}]', '{}'),
  ('53', 3, 'work', '["intake"]', '[]', '{}'),
  ('54', 1, 'review', '["done"]', '[{"stage":"review","enteredAt":"2026-02-05T01:00:00Z","by":"local"}]', '{}')
) cards(project, n, board, stages, stage_history, sessions);

INSERT INTO factory_work_items (id, org_id, factory_project_id, title, description, created_at, updated_at)
SELECT ('71900000-0000-4000-8000-0000000' || project || lpad(n::text, 3, '0'))::uuid, 'local',
       'a1000000-0000-4000-8000-0000000000' || project, 'Legacy review card ' || project || '-' || n,
       'legacy review fixture', '2026-02-01', '2026-02-01'
FROM legacy_review_cards;
INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages,
   stage_history, sessions, metadata, created_by, created_at, updated_at, changed_at)
SELECT ('72900000-0000-4000-8000-0000000' || project || lpad(n::text, 3, '0'))::uuid, 'local',
       'a1000000-0000-4000-8000-0000000000' || project,
       '71900000-0000-4000-8000-0000000' || project || lpad(n::text, 3, '0'), board, stages::jsonb,
       stage_history::jsonb, sessions::jsonb, json_build_object('cardNumber', n),
       'local', timestamp '2026-02-01' + n * interval '1 minute',
       timestamp '2026-02-01' + n * interval '1 minute', timestamp '2026-02-01' + n * interval '1 minute'
FROM legacy_review_cards;

-- Board-less pull-request cards: their origin source is a pull request. Card 51-4 carries a source
-- stored under another project, which the join still reads (cards.js:183-200).
INSERT INTO factory_work_item_sources (id, org_id, factory_project_id, work_item_id, provider,
   integration_id, source_type, workspace_id, external_id, key, url, labels, role, metadata,
   created_at, updated_at)
VALUES
 ('73900000-0000-4000-8000-000000051002', 'local', 'a1000000-0000-4000-8000-000000000051',
  '71900000-0000-4000-8000-000000051002', 'github', 'parity-github', 'pull-request', 'dept',
  'pull-request:dept:legacy-pr-51', 'acme/parity#510', 'https://github.com/acme/parity/pull/510',
  '[]', 'origin', '{"number":510,"headBranch":"legacy/pr-51"}', '2026-02-01', '2026-02-01'),
 ('73900000-0000-4000-8000-000000051004', 'other-org', 'a1000000-0000-4000-8000-000000000001',
  '71900000-0000-4000-8000-000000051004', 'github', 'parity-github', 'issue', 'dept',
  'issue:dept:foreign-scope-51', 'acme/parity#514', 'https://github.com/acme/parity/issues/514',
  '["Foreign"]', 'origin', '{"number":514}', '2026-02-01', '2026-02-01'),
 ('73900000-0000-4000-8000-000000053002', 'local', 'a1000000-0000-4000-8000-000000000053',
  '71900000-0000-4000-8000-000000053002', 'github', 'parity-github', 'pull-request', 'dept',
  'pull-request:dept:legacy-pr-53', 'acme/parity#530', 'https://github.com/acme/parity/pull/530',
  '[]', 'origin', '{"number":530}', '2026-02-01', '2026-02-01');

-- 52 keeps the untouched Review seed: still redundant. 54 stores a board of its own under `review`.
-- 52 and 53 store a Work board so its phase cards read the aliased rows.
INSERT INTO factory_boards (id, org_id, factory_project_id, board_key, name, position, revision,
   created_by, created_at, updated_by, updated_at)
VALUES
 ('75900000-0000-4000-8000-000000000052', 'local', 'a1000000-0000-4000-8000-000000000052', 'review',
  'Review', 1, 1, 'factory', '2026-02-01', 'factory', '2026-02-01'),
 ('75900000-0000-4000-8000-000000000054', 'local', 'a1000000-0000-4000-8000-000000000054', 'review',
  'Our review', 1, 2, 'local', '2026-02-01', 'local', '2026-02-01'),
 ('75900000-0000-4000-8000-000000001052', 'local', 'a1000000-0000-4000-8000-000000000052', 'work',
  'Work', 0, 1, 'local', '2026-02-01', 'local', '2026-02-01'),
 ('75900000-0000-4000-8000-000000001053', 'local', 'a1000000-0000-4000-8000-000000000053', 'work',
  'Work', 0, 1, 'local', '2026-02-01', 'local', '2026-02-01');
INSERT INTO factory_board_phases (id, org_id, factory_project_id, board_key, phase_key, position, name, kind)
SELECT gen_random_uuid(), 'local', 'a1000000-0000-4000-8000-0000000000' || project, 'review', key, pos,
       CASE WHEN project = '54' AND key = 'review' THEN 'Our reviewing' ELSE name END, kind
FROM unnest(ARRAY['52', '54']) project,
     (VALUES ('intake', 0, 'Intake', 'resting'), ('review', 1, 'Reviewing', 'working'),
             ('done', 2, 'Done', 'terminal'), ('canceled', 3, 'Canceled', 'terminal')) phases(key, pos, name, kind);
INSERT INTO factory_board_phases (id, org_id, factory_project_id, board_key, phase_key, position, name, kind)
SELECT gen_random_uuid(), 'local', 'a1000000-0000-4000-8000-0000000000' || project, 'work', key, pos, name, kind
FROM unnest(ARRAY['52', '53']) project,
     (VALUES ('intake', 0, 'Intake', 'resting'), ('pr-review', 1, 'PR review', 'working'),
             ('done', 2, 'Done', 'terminal'), ('canceled', 3, 'Canceled', 'terminal')) phases(key, pos, name, kind);
-- Their Work definitions are seeded and fully migrated, so neither side rewrites them.
INSERT INTO factory_board_definition_versions (id, org_id, factory_project_id, version, updated_at,
   seeded_boards, applied_migrations)
SELECT ('74900000-0000-4000-8000-0000000010' || n)::uuid, 'local', 'a1000000-0000-4000-8000-0000000000' || n,
       'legacy-review-definition-' || n, '2026-02-01', seeded::jsonb,
       '["work-phase-runners-v1","self-review-switch-v1","auto-run-switch-v1","work-phase-outcomes-v1"]'::jsonb
FROM (VALUES ('52', '["work","review"]'), ('53', '["work"]')) seeds(n, seeded);

INSERT INTO factory_board_versions (id, org_id, factory_project_id, version, updated_at)
SELECT ('74900000-0000-4000-8000-0000000000' || n)::uuid, 'local', 'a1000000-0000-4000-8000-0000000000' || n,
       'legacy-review-' || n, '2026-02-01'
FROM unnest(ARRAY['52', '53', '54']) n
ON CONFLICT (org_id, factory_project_id) DO UPDATE SET version = excluded.version, updated_at = excluded.updated_at;
COMMIT;
