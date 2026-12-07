# Verbatim SQL from work-item-activity-fixtures.sql. Usage: . sql/work-item-activity-fixtures.sh; work_item_activity_fixtures_sql | psql ...
work_item_activity_fixtures_sql() {
  cat <<'SQL'
-- Work-item activity oracle fixtures (GET /web/factory/projects/{id}/work-items/activity?since=).
--
-- Self-contained: needs only the Factory schema (server started once). It does not depend on
-- project-storage-fixtures.sql or replay-work-item-scopes.sh. Project a1000000-...-000000000041 is
-- disposable and synthetic. Project a1000000-...-0000000000f7 (org other-org) is the foreign project.
-- Re-runnable: fixed ids are deleted and inserted again.
--
-- Setup order (isolated parity database only):
--   1. psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f rust/parity/work-item-activity-fixtures.sql
--   2. Start the ORIGINAL server; GET /web/factory/projects/a1000000-0000-4000-8000-000000000041/boards
--      once. The vendor board seeding (storage/domains/boards seedBoards, onlyIntoEmpty for Work)
--      creates the Work board, phases and definition-version markers that the native read requires
--      (factory-metrics-storage.rs require_seeded_work). This file cannot write those rows. Seeding
--      writes only boards and phases; it does not touch the board items inserted above.
--   3. Confirm the Work board exists via the boards GET, then run each row of
--      work-item-activity-inputs.jsonl against the original and then against Rust. A row whose native
--      response is missing the seeded Work board falls back to the original, so confirm the native
--      path actually served the request.
--
-- Card scenarios (board item 72400000-...-0000000000NN, work item 71400000-...-0000000000NN, board 'work'):
--   01  done now. Last `done` entry 2026-03-12T10:00:00.000Z; an earlier done was exited.
--   02  done held WITHOUT any session (sessions {}). Activity still includes it.
--   03  canceled after a done that was exited. No doneAt (last stage is not done).
--   04  pr-review, never done. No doneAt.
--   05  planning after a done that was exited. No doneAt.
--   06  planning, never done. No doneAt.
--   07  created 2026-03-07T00:00:00.250Z; done held 2026-03-12T10:00:00.250Z (exact since boundary).
--   09  created 2026-03-09T08:00Z, tied with 0a on created_at. Ordered by id DESC. Done 10:30:00.000Z.
--   0a  tied with 09 on created_at. Done 2026-03-09T11:00:00.000Z.
--   0b  newest created 2026-03-10T08:00Z. Done 2026-03-10T08:30:00.000Z.
--
-- Expected vendor outcomes (routes/work-items.js activity route; doneAt = last stage is `done`;
--   createdAt = board row created_at; order created_at DESC, id DESC):
--   C1  since 2026-03-01T00:00:00Z        total 10. createdAt [0b,0a,09,07,06,05,04,03,02,01].
--                                         doneAt [0b 03-10T08:30:00.000Z, 0a 03-09T11:00:00.000Z,
--                                         09 03-09T10:30:00.000Z, 07 03-12T10:00:00.250Z,
--                                         02 03-11T09:00:00.000Z, 01 03-12T10:00:00.000Z].
--   C2  since 2026-03-07T00:00:00.250Z    createdAt [0b,0a,09,07]; same six doneAt.
--   C3  since 2026-03-07T00:00:00.251Z    createdAt [0b,0a,09]; same six doneAt.
--   C4  since 2026-03-12T10:00:00.250Z    createdAt []; doneAt [07].
--   C5  since 2026-03-12T10:00:00.251Z    createdAt []; doneAt [].
--   C6  since 2026-03-12T11:00:00+01:00   createdAt []; doneAt [07, 01]. Same instant as C8.
--   C7  since 2026-03-12T05:00:00-05:00   createdAt []; doneAt [07, 01]. Same instant as C8.
--   C8  since 2026-03-12T10:00:00.000Z    createdAt []; doneAt [07, 01]. 01 equals the boundary.
--   C9  since 2999-01-01T00:00:00Z        total 10; createdAt []; doneAt [].
--   C10 since 2026-03-09T08:00:00Z        createdAt [0b,0a,09]; doneAt [0b,0a,09,07,02,01].
--
-- Invalid since (project found): 400 {"error":"invalid_activity_since"}.
-- Foreign or missing project: 404 {"error":"Project not found"}, checked before since is read.

BEGIN;

-- Project rows for this fixture (children first: board items, then work items, then projects).
DELETE FROM factory_board_items WHERE id IN (
  '72400000-0000-4000-8000-000000000001', '72400000-0000-4000-8000-000000000002',
  '72400000-0000-4000-8000-000000000003', '72400000-0000-4000-8000-000000000004',
  '72400000-0000-4000-8000-000000000005', '72400000-0000-4000-8000-000000000006',
  '72400000-0000-4000-8000-000000000007', '72400000-0000-4000-8000-000000000009',
  '72400000-0000-4000-8000-00000000000a', '72400000-0000-4000-8000-00000000000b');
DELETE FROM factory_work_items WHERE id IN (
  '71400000-0000-4000-8000-000000000001', '71400000-0000-4000-8000-000000000002',
  '71400000-0000-4000-8000-000000000003', '71400000-0000-4000-8000-000000000004',
  '71400000-0000-4000-8000-000000000005', '71400000-0000-4000-8000-000000000006',
  '71400000-0000-4000-8000-000000000007', '71400000-0000-4000-8000-000000000009',
  '71400000-0000-4000-8000-00000000000a', '71400000-0000-4000-8000-00000000000b');
DELETE FROM factory_projects WHERE id IN (
  'a1000000-0000-4000-8000-000000000041', 'a1000000-0000-4000-8000-0000000000f7');

-- Local project under test. Column shape follows session-rows-fixtures.sql.
INSERT INTO factory_projects (
  id, org_id, created_by, name, description, default_model_id, model_scope, default_thinking_level,
  model_packs, default_model_pack_id, sandbox_working_directory, sandbox_settings,
  workspace_setup_command, active_template_id, active_template_heads, last_build_id,
  last_build_heads, last_build_inputs, last_build_attempted_at, last_push_build_at,
  build_start_uncertain, build_start_uncertain_since, build_on_push_enabled,
  build_push_debounce_minutes, self_review_enabled, auto_run_enabled,
  environment_backfilled_at, created_at, updated_at
) VALUES
  ('a1000000-0000-4000-8000-000000000041', 'local', 'local', 'Work activity fixtures', NULL,
   NULL, 'hybrid', 'high',
   NULL, NULL, NULL, '{}',
   NULL, NULL, NULL, NULL,
   NULL, NULL, NULL, NULL,
   false, NULL, false, 30, false, false,
   NULL, '2026-03-01 00:00:00+00', '2026-03-01 00:00:00+00'),
  -- Foreign project in another org; its activity must answer 404 for every query.
  ('a1000000-0000-4000-8000-0000000000f7', 'other-org', 'other-user', 'Work activity foreign', NULL,
   NULL, 'hybrid', 'high',
   NULL, NULL, NULL, '{}',
   NULL, NULL, NULL, NULL,
   NULL, NULL, NULL, NULL,
   false, NULL, false, 30, false, false,
   NULL, '2026-03-01 00:00:00+00', '2026-03-01 00:00:00+00');

INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
VALUES
  ('71400000-0000-4000-8000-000000000001', 'local', 'a1000000-0000-4000-8000-000000000041', 'Done then reopened to planning', '2026-03-01T00:00:00Z', '2026-03-12T10:00:00Z'),
  ('71400000-0000-4000-8000-000000000002', 'local', 'a1000000-0000-4000-8000-000000000041', 'Done without session', '2026-03-02T00:00:00Z', '2026-03-11T09:00:00Z'),
  ('71400000-0000-4000-8000-000000000003', 'local', 'a1000000-0000-4000-8000-000000000041', 'Canceled after exited done', '2026-03-03T00:00:00Z', '2026-03-03T07:00:00Z'),
  ('71400000-0000-4000-8000-000000000004', 'local', 'a1000000-0000-4000-8000-000000000041', 'Held pr-review', '2026-03-04T00:00:00Z', '2026-03-04T05:00:00Z'),
  ('71400000-0000-4000-8000-000000000005', 'local', 'a1000000-0000-4000-8000-000000000041', 'Planning after exited done', '2026-03-05T00:00:00Z', '2026-03-05T07:00:00Z'),
  ('71400000-0000-4000-8000-000000000006', 'local', 'a1000000-0000-4000-8000-000000000041', 'Planning only', '2026-03-06T00:00:00Z', '2026-03-06T01:00:00Z'),
  ('71400000-0000-4000-8000-000000000007', 'local', 'a1000000-0000-4000-8000-000000000041', 'Done at boundary', '2026-03-07T00:00:00.250Z', '2026-03-12T10:00:00.250Z'),
  ('71400000-0000-4000-8000-000000000009', 'local', 'a1000000-0000-4000-8000-000000000041', 'Tie with 0a, id order', '2026-03-09T08:00:00Z', '2026-03-09T10:30:00Z'),
  ('71400000-0000-4000-8000-00000000000a', 'local', 'a1000000-0000-4000-8000-000000000041', 'Tie with 09, done later', '2026-03-09T08:00:00Z', '2026-03-09T11:00:00Z'),
  ('71400000-0000-4000-8000-00000000000b', 'local', 'a1000000-0000-4000-8000-000000000041', 'Newest created', '2026-03-10T08:00:00Z', '2026-03-10T08:30:00Z');

INSERT INTO factory_board_items (
  id, org_id, factory_project_id, work_item_id, board, stages, stage_history, sessions,
  created_by, created_at, updated_at
) VALUES
  -- 01: done held; an earlier done was exited; last done 2026-03-12T10:00:00.000Z.
  ('72400000-0000-4000-8000-000000000001', 'local', 'a1000000-0000-4000-8000-000000000041',
   '71400000-0000-4000-8000-000000000001', 'work', '["done"]',
   '[{"stage":"planning","enteredAt":"2026-03-01T00:00:00Z","by":"local","exitedAt":"2026-03-02T10:00:00Z","exitedBy":"local"},
     {"stage":"done","enteredAt":"2026-03-02T11:00:00Z","by":"local","exitedAt":"2026-03-02T12:00:00Z","exitedBy":"local"},
     {"stage":"planning","enteredAt":"2026-03-02T12:00:00Z","by":"local","exitedAt":"2026-03-12T09:59:00.000Z","exitedBy":"local"},
     {"stage":"done","enteredAt":"2026-03-12T10:00:00.000Z","by":"local"}]',
   '{"planning":{"sessionId":"s-activity-01","branch":"feature/activity-01","threadId":"thread-activity-01","startedBy":"local"}}',
   'local', '2026-03-01T00:00:00Z', '2026-03-12T10:00:00Z'),
  -- 02: done held with no session.
  ('72400000-0000-4000-8000-000000000002', 'local', 'a1000000-0000-4000-8000-000000000041',
   '71400000-0000-4000-8000-000000000002', 'work', '["done"]',
   '[{"stage":"done","enteredAt":"2026-03-11T09:00:00.000Z","by":"local"}]',
   '{}',
   'local', '2026-03-02T00:00:00Z', '2026-03-11T09:00:00Z'),
  -- 03: canceled; the done was exited, so no doneAt.
  ('72400000-0000-4000-8000-000000000003', 'local', 'a1000000-0000-4000-8000-000000000041',
   '71400000-0000-4000-8000-000000000003', 'work', '["canceled"]',
   '[{"stage":"done","enteredAt":"2026-03-03T06:00:00Z","by":"local","exitedAt":"2026-03-03T07:00:00Z","exitedBy":"local"},
     {"stage":"canceled","enteredAt":"2026-03-03T07:00:00Z","by":"local"}]',
   '{"execute":{"sessionId":"s-activity-03","branch":"feature/activity-03","threadId":"thread-activity-03","startedBy":"local"}}',
   'local', '2026-03-03T00:00:00Z', '2026-03-03T07:00:00Z'),
  -- 04: pr-review, never done.
  ('72400000-0000-4000-8000-000000000004', 'local', 'a1000000-0000-4000-8000-000000000041',
   '71400000-0000-4000-8000-000000000004', 'work', '["pr-review"]',
   '[{"stage":"pr-review","enteredAt":"2026-03-04T05:00:00Z","by":"local"}]',
   '{"pr-review":{"sessionId":"s-activity-04","branch":"feature/activity-04","threadId":"thread-activity-04","startedBy":"local"}}',
   'local', '2026-03-04T00:00:00Z', '2026-03-04T05:00:00Z'),
  -- 05: planning; the done was exited.
  ('72400000-0000-4000-8000-000000000005', 'local', 'a1000000-0000-4000-8000-000000000041',
   '71400000-0000-4000-8000-000000000005', 'work', '["planning"]',
   '[{"stage":"done","enteredAt":"2026-03-05T06:00:00Z","by":"local","exitedAt":"2026-03-05T07:00:00Z","exitedBy":"local"},
     {"stage":"planning","enteredAt":"2026-03-05T07:00:00Z","by":"local"}]',
   '{"planning":{"sessionId":"s-activity-05","branch":"feature/activity-05","threadId":"thread-activity-05","startedBy":"local"}}',
   'local', '2026-03-05T00:00:00Z', '2026-03-05T07:00:00Z'),
  -- 06: planning, never done.
  ('72400000-0000-4000-8000-000000000006', 'local', 'a1000000-0000-4000-8000-000000000041',
   '71400000-0000-4000-8000-000000000006', 'work', '["planning"]',
   '[{"stage":"planning","enteredAt":"2026-03-06T01:00:00Z","by":"local"}]',
   '{"planning":{"sessionId":"s-activity-06","branch":"feature/activity-06","threadId":"thread-activity-06","startedBy":"local"}}',
   'local', '2026-03-06T00:00:00Z', '2026-03-06T01:00:00Z'),
  -- 07: done held exactly at the .250 boundary.
  ('72400000-0000-4000-8000-000000000007', 'local', 'a1000000-0000-4000-8000-000000000041',
   '71400000-0000-4000-8000-000000000007', 'work', '["done"]',
   '[{"stage":"planning","enteredAt":"2026-03-07T01:00:00Z","by":"local","exitedAt":"2026-03-12T09:00:00Z","exitedBy":"local"},
     {"stage":"done","enteredAt":"2026-03-12T10:00:00.250Z","by":"local"}]',
   '{"planning":{"sessionId":"s-activity-07","branch":"feature/activity-07","threadId":"thread-activity-07","startedBy":"local"}}',
   'local', '2026-03-07T00:00:00.250Z', '2026-03-12T10:00:00.250Z'),
  -- 09: done 2026-03-09T10:30:00.000Z; created tie with 0a.
  ('72400000-0000-4000-8000-000000000009', 'local', 'a1000000-0000-4000-8000-000000000041',
   '71400000-0000-4000-8000-000000000009', 'work', '["done"]',
   '[{"stage":"execute","enteredAt":"2026-03-09T08:00:00Z","by":"local","exitedAt":"2026-03-09T10:30:00Z","exitedBy":"local"},
     {"stage":"done","enteredAt":"2026-03-09T10:30:00.000Z","by":"local"}]',
   '{"execute":{"sessionId":"s-activity-09","branch":"feature/activity-09","threadId":"thread-activity-09","startedBy":"local"}}',
   'local', '2026-03-09T08:00:00Z', '2026-03-09T10:30:00Z'),
  -- 0a: done 2026-03-09T11:00:00.000Z; created tie with 09.
  ('72400000-0000-4000-8000-00000000000a', 'local', 'a1000000-0000-4000-8000-000000000041',
   '71400000-0000-4000-8000-00000000000a', 'work', '["done"]',
   '[{"stage":"execute","enteredAt":"2026-03-09T08:00:00Z","by":"local","exitedAt":"2026-03-09T11:00:00Z","exitedBy":"local"},
     {"stage":"done","enteredAt":"2026-03-09T11:00:00.000Z","by":"local"}]',
   '{"execute":{"sessionId":"s-activity-0a","branch":"feature/activity-0a","threadId":"thread-activity-0a","startedBy":"local"}}',
   'local', '2026-03-09T08:00:00Z', '2026-03-09T11:00:00Z'),
  -- 0b: done 2026-03-10T08:30:00.000Z; newest created.
  ('72400000-0000-4000-8000-00000000000b', 'local', 'a1000000-0000-4000-8000-000000000041',
   '71400000-0000-4000-8000-00000000000b', 'work', '["done"]',
   '[{"stage":"execute","enteredAt":"2026-03-10T08:00:00Z","by":"local","exitedAt":"2026-03-10T08:30:00Z","exitedBy":"local"},
     {"stage":"done","enteredAt":"2026-03-10T08:30:00.000Z","by":"local"}]',
   '{"execute":{"sessionId":"s-activity-0b","branch":"feature/activity-0b","threadId":"thread-activity-0b","startedBy":"local"}}',
   'local', '2026-03-10T08:00:00Z', '2026-03-10T08:30:00Z');

COMMIT;
SQL
}
