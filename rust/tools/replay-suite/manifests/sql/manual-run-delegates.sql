BEGIN;
INSERT INTO factory_project_repositories (id,connection_id,repository_id,in_environment,created_at,updated_at)
VALUES ('e4100000-0000-4000-8000-000000000005','d1000000-0000-4000-8000-000000000004','c1000000-0000-4000-8000-000000000005',false,'2026-01-01','2026-01-01');
INSERT INTO source_control_sessions (id,session_id,project_repository_id,factory_project_id,org_id,user_id,branch,base_branch,visibility,created_at,updated_at) VALUES
    ('e4100000-0000-4000-8000-000000000001','e4200000-0000-4000-8000-000000000001','e1000000-0000-4000-8000-000000000001','a1000000-0000-4000-8000-000000000001','local','local','fixture/run-preflight-owner','main','org','2026-01-01','2026-01-01'),
    ('e4100000-0000-4000-8000-000000000002','e4200000-0000-4000-8000-000000000002','e1000000-0000-4000-8000-000000000001','a1000000-0000-4000-8000-000000000001','local','not-owner','fixture/run-preflight-peer','main','org','2026-01-01','2026-01-01'),
    ('e4100000-0000-4000-8000-000000000003','e4200000-0000-4000-8000-000000000003','e4100000-0000-4000-8000-000000000005','a1000000-0000-4000-8000-000000000001','local','local','fixture/run-preflight-foreign-link','main','org','2026-01-01','2026-01-01'),
    ('e4100000-0000-4000-8000-000000000004','e4200000-0000-4000-8000-000000000004','e1000000-0000-4000-8000-000000000005','a1000000-0000-4000-8000-000000000001','other-org','local','fixture/run-preflight-foreign-org','main','org','2026-01-01','2026-01-01'),
    ('e4100000-0000-4000-8000-000000000006','e4200000-0000-4000-8000-000000000006','e1000000-0000-4000-8000-000000000003','a1000000-0000-4000-8000-000000000001','local','local','fixture/run-preflight-unreadable-repository','main','org','2026-01-01','2026-01-01');
-- Loaded sessions have already undergone the original's startup migrations.
UPDATE source_control_sessions SET resources_migrated_at=created_at, visibility_checked_at=created_at
WHERE id BETWEEN 'e4100000-0000-4000-8000-000000000001' AND 'e4100000-0000-4000-8000-000000000006';
INSERT INTO scarlett_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
VALUES
    ('e4200000-0000-4000-8000-000000000001','a1000000-0000-4000-8000-000000000001','Shared memory','{}','2026-01-01','2026-01-01','2026-01-01','2026-01-01'),
    ('e4200000-0000-4000-8000-000000000006','a1000000-0000-4000-8000-000000000001','Shared memory, unreadable repository','{}','2026-01-01','2026-01-01','2026-01-01','2026-01-01');
INSERT INTO factory_work_items (id,org_id,factory_project_id,title,created_at,updated_at)
VALUES ('e4500000-0000-4000-8000-000000000002','local','a1000000-0000-4000-8000-000000000001','Stored card','2026-01-01','2026-01-01');
INSERT INTO factory_board_items
    (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,metadata,created_by,created_at,updated_at)
VALUES ('e4400000-0000-4000-8000-000000000002','local','a1000000-0000-4000-8000-000000000001',
    'e4500000-0000-4000-8000-000000000002','work','["intake"]','[]','{}',
    '{"repository":"acme/gamma","repositoryChoice":{"slug":"acme/beta"}}','local','2026-01-01','2026-01-01');
INSERT INTO factory_boards (id,org_id,factory_project_id,board_key,name,position,revision,created_by,created_at,updated_by,updated_at)
VALUES ('e4700000-0000-4000-8000-000000000001','local','a1000000-0000-4000-8000-000000000001',
    'preflight-review','Preflight review fixture',1,1,'local','2026-01-01','local','2026-01-01');
INSERT INTO factory_board_phases (id,org_id,factory_project_id,board_key,phase_key,position,name,kind,runner,next_phases,auto_start,tools)
VALUES
    ('e4800000-0000-4000-8000-000000000002','local','a1000000-0000-4000-8000-000000000001',
     'preflight-review','intake',0,'Intake','resting',NULL,'["pr-review"]',false,NULL),
    ('e4800000-0000-4000-8000-000000000001','local','a1000000-0000-4000-8000-000000000001',
     'preflight-review','pr-review',1,'PR review','working',
     '{"context":"review","skill":"factory-review"}','[]',false,'["factory_review_source"]');
INSERT INTO factory_board_definition_versions (id,org_id,factory_project_id,version,seeded_boards,applied_migrations,updated_at)
VALUES ('e4900000-0000-4000-8000-000000000001','local','a1000000-0000-4000-8000-000000000001',
    'manual-preflight-seed','["work","preflight-review"]',
    '["work-phase-runners-v1","self-review-switch-v1","auto-run-switch-v1","work-phase-outcomes-v1"]','2026-01-01')
ON CONFLICT (org_id,factory_project_id) DO NOTHING;
INSERT INTO factory_work_items (id,org_id,factory_project_id,title,created_at,updated_at)
VALUES
    ('e4500000-0000-4000-8000-000000000003','local','a1000000-0000-4000-8000-000000000001','External GitHub issue','2026-01-01','2026-01-01'),
    ('e4500000-0000-4000-8000-000000000004','local','a1000000-0000-4000-8000-000000000001','External GitLab issue','2026-01-01','2026-01-01'),
    ('e4500000-0000-4000-8000-000000000005','local','a1000000-0000-4000-8000-000000000001','Authored issue with attached PR','2026-01-01','2026-01-01');
INSERT INTO factory_board_items
    (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,metadata,created_by,created_at,updated_at)
VALUES
    ('e4400000-0000-4000-8000-000000000003','local','a1000000-0000-4000-8000-000000000001','e4500000-0000-4000-8000-000000000003','work','["intake"]','[]','{}','{"repository":"acme/alpha","authorTrusted":true}','local','2026-01-01','2026-01-01'),
    ('e4400000-0000-4000-8000-000000000004','local','a1000000-0000-4000-8000-000000000001','e4500000-0000-4000-8000-000000000004','work','["intake"]','[]','{}','{"repository":"acme/alpha","authorTrusted":"true"}','local','2026-01-01','2026-01-01'),
    ('e4400000-0000-4000-8000-000000000005','local','a1000000-0000-4000-8000-000000000001','e4500000-0000-4000-8000-000000000005','preflight-review','["pr-review"]','[]','{}','{"repository":"acme/alpha","factoryAuthored":true}','local','2026-01-01','2026-01-01');
-- A recent missing-source check prevents the periodic GitLab reconciler from
-- changing the fixture while the recorder is comparing explicit starts.
INSERT INTO factory_work_item_sources
    (id,org_id,factory_project_id,work_item_id,provider,integration_id,source_type,workspace_id,external_id,source_key,url,labels,role,state,metadata,created_at,updated_at)
VALUES
    ('e4600000-0000-4000-8000-000000000003','local','a1000000-0000-4000-8000-000000000001','e4500000-0000-4000-8000-000000000003','github','github','issue','5001','issue:5001:81','github:issue:5001:81','https://github.com/acme/alpha/issues/81','[]','origin','open','{"authorTrusted":null}','2026-01-01','2026-01-01'),
    ('e4600000-0000-4000-8000-000000000004','local','a1000000-0000-4000-8000-000000000001','e4500000-0000-4000-8000-000000000004','gitlab','gitlab','issue','6001','issue:6001:82','gitlab:issue:6001:82','https://gitlab.com/acme/alpha/-/issues/82','[]','origin','open',jsonb_build_object('externalSourceMissingAt',now()),'2026-01-01','2026-01-01'),
    ('e4600000-0000-4000-8000-000000000005','local','a1000000-0000-4000-8000-000000000001','e4500000-0000-4000-8000-000000000005','github','github','pull-request','5001','pull-request:5001:83','github:pull-request:5001:83','https://github.com/acme/alpha/pull/83','[]','attached','open','{}','2026-01-01','2026-01-01'),
    ('e4600000-0000-4000-8000-000000000006','local','a1000000-0000-4000-8000-000000000001','e4500000-0000-4000-8000-000000000005','github','github','issue','5001','issue:5001:83','github:issue:5001:83','https://github.com/acme/alpha/issues/83','[]','origin','open','{}','2026-01-02','2026-01-02');

COMMIT;

BEGIN;
-- A board item whose work item row is gone: the session-repository read sees it unjoined.
INSERT INTO factory_board_items
    (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,metadata,created_by,created_at,updated_at)
VALUES ('e4400000-0000-4000-8000-000000000006','local','a1000000-0000-4000-8000-000000000001',
    'e4500000-0000-4000-8000-000000000006','work','["intake"]','[]','{}',
    '{"repository":"acme/alpha"}','local','2026-01-01','2026-01-01');
CREATE TABLE IF NOT EXISTS work_items (
  id uuid PRIMARY KEY, org_id text NOT NULL, factory_project_id text NOT NULL, board text,
  external_source json, source_key text, claim_key text, parent_work_item_id text, title text NOT NULL,
  description text, stages json NOT NULL, stage_history json NOT NULL, sessions json NOT NULL,
  metadata json, triage_type text, autonomy_armed_at timestamptz, plans_preapproved_at timestamptz,
  accepted_at timestamptz, comment_count integer DEFAULT 0, feed_activity_at timestamptz,
  revision integer DEFAULT 1, created_by text NOT NULL, created_at timestamptz NOT NULL,
  updated_at timestamptz NOT NULL
);
-- Legacy rows with neither a board item nor a tombstone: copying each one declines.
INSERT INTO work_items (
  id, org_id, factory_project_id, board, external_source, source_key, parent_work_item_id,
  title, description, stages, stage_history, sessions, metadata, triage_type,
  revision, created_by, created_at, updated_at
) VALUES
  ('e4500000-0000-4000-8000-0000000000a1', 'local', 'a1000000-0000-4000-8000-000000000001',
   'work', '{"type":"issue","integrationId":"github","workspaceId":"5001","externalId":"81","url":"https://github.com/acme/alpha/issues/81"}',
   NULL, NULL, 'Legacy conflicting issue', NULL, '["intake"]', '[]', '{}', '{"repository":"acme/alpha"}',
   NULL, 1, 'local', '2026-01-15T00:00:00Z', '2026-01-15T00:00:00Z'),
  ('e4500000-0000-4000-8000-0000000000a2', 'local', 'a1000000-0000-4000-8000-000000000001',
   'work', '{"type":"issue","integrationId":"github","workspaceId":"5001"}',
   NULL, NULL, 'Legacy malformed source', NULL, '["intake"]', '[]', '{}', '{"repository":"acme/alpha"}',
   NULL, 1, 'local', '2026-01-16T00:00:00Z', '2026-01-16T00:00:00Z');
COMMIT;

SELECT jsonb_build_object(
    'threads', (SELECT jsonb_agg(to_jsonb(t) ORDER BY id) FROM scarlett_threads t),
    'sourceSessions', (SELECT jsonb_agg(to_jsonb(s) ORDER BY id) FROM source_control_sessions s),
    'cards', (SELECT jsonb_agg(to_jsonb(c) ORDER BY id) FROM factory_board_items c),
    'work', (SELECT jsonb_agg(to_jsonb(w) ORDER BY id) FROM factory_work_items w),
    'sources', (SELECT jsonb_agg(to_jsonb(s) ORDER BY id) FROM factory_work_item_sources s),
    'boards', (SELECT jsonb_agg(to_jsonb(b) ORDER BY id) FROM factory_boards b
               WHERE factory_project_id = 'a1000000-0000-4000-8000-000000000001'),
    'phases', (SELECT jsonb_agg(to_jsonb(p) ORDER BY id) FROM factory_board_phases p
               WHERE factory_project_id = 'a1000000-0000-4000-8000-000000000001'),
    'registry', (SELECT jsonb_agg(to_jsonb(v) ORDER BY id) FROM factory_board_definition_versions v
                 WHERE factory_project_id = 'a1000000-0000-4000-8000-000000000001'),
    'pending', (SELECT jsonb_agg(to_jsonb(p) ORDER BY id) FROM factory_pending_starts p),
    'bindings', (SELECT jsonb_agg(to_jsonb(b) ORDER BY id) FROM factory_run_bindings b)
);
