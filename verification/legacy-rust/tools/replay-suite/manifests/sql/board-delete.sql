BEGIN;
INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
VALUES ('71000000-0000-4000-8000-000000000101', 'local', 'a5100000-0000-4000-8000-000000000001',
        'Board delete occupied fixture', '2026-02-03T10:00:00Z', '2026-02-03T10:00:00Z')
ON CONFLICT (id) DO NOTHING;
INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages,
                                stage_history, sessions, created_by, created_at, updated_at)
VALUES ('72000000-0000-4000-8000-000000000101', 'local', 'a5100000-0000-4000-8000-000000000001',
        '71000000-0000-4000-8000-000000000101', 'custom-occupied', '["open"]', '[]', '{}', 'local',
        '2026-02-03T10:00:00Z', '2026-02-03T10:00:00Z');
COMMIT;

INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages,
                                stage_history, sessions, created_by, created_at, updated_at)
VALUES ('72000000-0000-4000-8000-000000000201', 'local', '$orphan_project',
        '71000000-0000-4000-8000-000000000299', 'custom-orphan', '["open"]', '[]', '{}', 'local',
        '2026-02-03T10:00:00Z', '2026-02-03T10:00:00Z');

SELECT 'board', to_jsonb(t) FROM factory_boards t
  WHERE org_id = 'local' AND factory_project_id = '$project' ORDER BY board_key;
SELECT 'phase', to_jsonb(t) FROM factory_board_phases t
  WHERE org_id = 'local' AND factory_project_id = '$project' ORDER BY board_key, position;
SELECT 'route', to_jsonb(t) FROM factory_intake_routes t
  WHERE org_id = 'local' AND factory_project_id = '$project' ORDER BY id;
SELECT 'lock', to_jsonb(t) FROM factory_intake_route_locks t
  WHERE org_id = 'local' AND factory_project_id = '$project';
SELECT 'version', to_jsonb(t) FROM factory_board_definition_versions t
  WHERE org_id = 'local' AND factory_project_id = '$project';
SELECT 'audit', to_jsonb(t) FROM audit_events t
  WHERE org_id = 'local' AND factory_project_id = '$project' ORDER BY occurred_at, id;

CREATE FUNCTION fail_delete_version_fixture() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  IF NEW.org_id = 'local' AND NEW.factory_project_id = 'a5100000-0000-4000-8000-000000000001' THEN
    RAISE EXCEPTION 'board-delete parity rollback fixture';
  END IF;
  RETURN NEW;
END
$$;

DELETE FROM factory_intake_routes WHERE org_id='local' AND factory_project_id='$project' AND board_key='work';
UPDATE factory_intake_route_locks
  SET seeded_defaults='[]', intake_order_origin=NULL, intake_order='["custom-empty","custom-occupied","work"]'
  WHERE org_id='local' AND factory_project_id='$project';

SELECT 'version', version <> '$version' FROM factory_board_definition_versions
  WHERE org_id='local' AND factory_project_id='$project';
SELECT 'board', board_key, revision, position FROM factory_boards
  WHERE org_id='local' AND factory_project_id='$project' ORDER BY board_key;
SELECT 'phase', board_key, phase_key, position FROM factory_board_phases
  WHERE org_id='local' AND factory_project_id='$project' ORDER BY board_key, position;
SELECT 'route', name, board_key, position, revision FROM factory_intake_routes
  WHERE org_id='local' AND factory_project_id='$project' ORDER BY position, name;
SELECT 'lock', intake_order, intake_order_origin, seeded_defaults FROM factory_intake_route_locks
  WHERE org_id='local' AND factory_project_id='$project';
SELECT 'audit', action, actor_id, actor_type, targets->0->>'name', metadata, context,
       CASE WHEN action='factory.board.deleted' THEN targets->0->>'id'
         ELSE ((targets->0->>'id') = ('$ids'::jsonb ->> (targets->0->>'name')))::text END
  FROM audit_events WHERE org_id='local' AND factory_project_id='$project'
    AND action IN ('factory.board.deleted','factory.intake_route.deleted')
  ORDER BY action, targets->0->>'name';

DROP TABLE IF EXISTS work_items;
DELETE FROM audit_events WHERE org_id='local' AND factory_project_id='$pending_project';
DELETE FROM factory_board_items WHERE org_id='local' AND factory_project_id='$pending_project';
DELETE FROM factory_intake_routes WHERE org_id='local' AND factory_project_id='$pending_project';
DELETE FROM factory_intake_route_locks WHERE org_id='local' AND factory_project_id='$pending_project';
DELETE FROM factory_board_phases WHERE org_id='local' AND factory_project_id='$pending_project';
DELETE FROM factory_boards WHERE org_id='local' AND factory_project_id='$pending_project';
DELETE FROM factory_board_definition_versions WHERE org_id='local' AND factory_project_id='$pending_project';
INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at)
  VALUES ('$pending_project', 'local', 'local', 'Board deletion pending replay', now(), now())
  ON CONFLICT (id) DO NOTHING;

CREATE TABLE work_items (
    id uuid PRIMARY KEY, org_id text NOT NULL, factory_project_id text NOT NULL,
    board text, external_source json, source_key text, claim_key text,
    parent_work_item_id text, title text NOT NULL, description text,
    stages json NOT NULL, stage_history json NOT NULL, sessions json NOT NULL,
    metadata json, triage_type text, autonomy_armed_at timestamptz,
    plans_preapproved_at timestamptz, accepted_at timestamptz,
    comment_count integer NOT NULL DEFAULT 0, feed_activity_at timestamptz,
    revision integer NOT NULL DEFAULT 1, created_by text NOT NULL,
    created_at timestamptz NOT NULL, updated_at timestamptz NOT NULL
);
INSERT INTO work_items (id, org_id, factory_project_id, board, title, stages, stage_history, sessions,
                        created_by, created_at, updated_at)
VALUES ('71000000-0000-4000-8000-000000000301', 'local', '$pending_project', 'custom-pending',
        'Board delete pending legacy fixture', '["open"]', '[]', '{}', 'local',
        '2026-02-03T10:00:00Z', '2026-02-03T10:00:00Z');

SELECT 'version', version <> '$pending_version' FROM factory_board_definition_versions
  WHERE org_id='local' AND factory_project_id='$pending_project';
SELECT 'board', board_key, revision, position FROM factory_boards
  WHERE org_id='local' AND factory_project_id='$pending_project' ORDER BY board_key;
SELECT 'phase', board_key, phase_key, position FROM factory_board_phases
  WHERE org_id='local' AND factory_project_id='$pending_project' ORDER BY board_key, position;
SELECT 'route', name, board_key, position, revision FROM factory_intake_routes
  WHERE org_id='local' AND factory_project_id='$pending_project' ORDER BY position, name;
SELECT 'lock', intake_order, intake_order_origin, seeded_defaults FROM factory_intake_route_locks
  WHERE org_id='local' AND factory_project_id='$pending_project';
SELECT 'legacy', id, board, title, revision FROM work_items
  WHERE factory_project_id='$pending_project' ORDER BY id;
SELECT 'item', count(*) FROM factory_board_items
  WHERE org_id='local' AND factory_project_id='$pending_project';
SELECT 'audit', action, actor_id, actor_type, targets->0->>'name', metadata, context FROM audit_events
  WHERE org_id='local' AND factory_project_id='$pending_project'
    AND action IN ('factory.board.deleted','factory.intake_route.deleted')
  ORDER BY action, targets->0->>'name';
