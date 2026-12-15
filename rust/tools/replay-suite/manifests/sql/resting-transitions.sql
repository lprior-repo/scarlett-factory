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
CREATE UNIQUE INDEX work_items_project_source_key_unique
    ON work_items (factory_project_id, source_key);
CREATE UNIQUE INDEX work_items_org_claim_key_unique
    ON work_items (org_id, claim_key);
INSERT INTO factory_projects (id,org_id,created_by,name,description,model_scope,default_thinking_level,auto_run_enabled,created_at,updated_at)
VALUES ('$project','local','local','Move parity','isolated fixture','hybrid','low',false,now(),now());
INSERT INTO factory_boards (id,org_id,factory_project_id,board_key,name,position,revision,created_by,created_at,updated_by,updated_at)
VALUES (gen_random_uuid(),'local','$project','triage-lab','Triage Lab',0,1,'local',now(),'local',now());
INSERT INTO factory_board_phases (id,org_id,factory_project_id,board_key,phase_key,position,name,kind,next_phases,auto_start)
VALUES (gen_random_uuid(),'local','$project','triage-lab','queued',0,'Queued','resting','["held","finish"]',false),
       (gen_random_uuid(),'local','$project','triage-lab','held',1,'Held','resting',NULL,false),
       (gen_random_uuid(),'local','$project','triage-lab','finish',2,'Finish','terminal',NULL,false);
INSERT INTO factory_boards (id,org_id,factory_project_id,board_key,name,position,revision,created_by,created_at,updated_by,updated_at)
VALUES (gen_random_uuid(),'local','$project','work','Work',1,1,'local',now(),'local',now());
INSERT INTO factory_board_phases (id,org_id,factory_project_id,board_key,phase_key,position,name,kind,next_phases,auto_start)
VALUES (gen_random_uuid(),'local','$project','work','intake',0,'Intake','resting','["done"]',false),
       (gen_random_uuid(),'local','$project','work','done',1,'Done','terminal',NULL,false),
       (gen_random_uuid(),'local','$project','work','canceled',2,'Canceled','terminal',NULL,false);

INSERT INTO factory_work_items (id, org_id, factory_project_id, title, revision, created_at, updated_at)
SELECT ('71000000-0000-4000-8000-00000000009'||n)::uuid, 'local', '$project', 'Fixture '||n, 3, '2026-01-02T00:00:00Z', '2026-01-02T00:00:00Z' FROM generate_series(1,5) AS n;
INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages, stage_history,
    sessions, metadata, revision, autonomy_armed_at, created_by, created_at, updated_at, changed_at)
SELECT ('$ids'||n)::uuid, 'local', '$project', '71000000-0000-4000-8000-00000000009'||n,
    'triage-lab', '["queued"]', '[{"stage":"queued","enteredAt":"2026-01-02T00:00:00.000Z","by":"fixture"}]',
    '{}', CASE WHEN n=2 THEN '{"label":"preserve"}'::jsonb ELSE NULL END,
    5, '2026-01-02T00:00:00Z', 'local', '2026-01-02T00:00:00Z', '2026-01-02T00:00:00Z', '2026-01-02T00:00:00Z' FROM generate_series(1,5) AS n;

INSERT INTO work_items (
    id, org_id, factory_project_id, board, external_source, source_key, parent_work_item_id,
    title, description, stages, stage_history, sessions, metadata, triage_type,
    revision, created_by, created_at, updated_at
) VALUES (
    '${ids}6', 'local', '$project', 'triage-lab', NULL, NULL, NULL,
    'Legacy transition fixture', NULL, '["queued"]',
    '[{"stage":"queued","enteredAt":"2026-01-02T00:00:00.000Z","by":"fixture"}]',
    '{}', '{}', NULL, 5, 'local', '2026-01-02T00:00:00Z', '2026-01-02T00:00:00Z'
);

WITH i AS (SELECT * FROM factory_rule_ingress WHERE org_id='local' AND factory_project_id='$project'),
e AS (SELECT e.*, i.identity, i.result, e.created_at=i.created_at AS same_time
      FROM factory_rule_evaluations e JOIN i ON e.ingress_id=i.id::text),
d AS (SELECT d.*, e.identity, d.created_at=e.created_at AND d.available_at=e.created_at AS same_time,
             d.idempotency_key='factory-stage:'||(e.result->>'transitionId') AND d.decision=e.result->'decisions'->0 AS matches_receipt
      FROM factory_deferred_decisions d JOIN e ON d.evaluation_id=e.id::text),
c AS (SELECT b.*, updated_at > '2026-01-02T00:00:00Z'::timestamptz AS advanced_updated,
       changed_at > '2026-01-02T00:00:00Z'::timestamptz AS advanced_changed,
       CASE WHEN jsonb_array_length(stage_history)>1 THEN ((stage_history->1->>'enteredAt')::timestamptz=updated_at)
          AND (stage_history->0->>'exitedAt')::timestamptz=updated_at ELSE true END AS history_pinned
      FROM factory_board_items b WHERE factory_project_id='$project')
SELECT jsonb_build_object(
  'cards',(SELECT jsonb_agg(to_jsonb(c) ORDER BY c.id) FROM c),
  'work',(SELECT jsonb_agg(to_jsonb(w) ORDER BY w.id) FROM factory_work_items w WHERE factory_project_id='$project'),
  'receipts',(SELECT jsonb_agg(to_jsonb(i) ORDER BY i.identity) FROM i),
  'evaluations',(SELECT jsonb_agg(to_jsonb(e) - 'result' ORDER BY e.identity) FROM e),
  'decisions',(SELECT jsonb_agg(to_jsonb(d) ORDER BY d.identity) FROM d),
  'audit',(SELECT jsonb_agg(to_jsonb(a) ORDER BY a.metadata->>'cause', a.action) FROM audit_events a WHERE factory_project_id='$project'),
  'legacy',(SELECT jsonb_agg(to_jsonb(w) ORDER BY w.id) FROM work_items w WHERE w.id='${ids}6'));

INSERT INTO factory_work_items (id, org_id, factory_project_id, title, revision, created_at, updated_at)
VALUES ('71000000-0000-4000-8000-000000000097', 'local', '$project', 'Terminal move fixture', 5, '2026-01-02T00:00:00Z', '2026-01-02T00:00:00Z');
INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages, stage_history,
    sessions, revision, created_by, created_at, updated_at, changed_at)
VALUES ('${ids}7', 'local', '$project', '71000000-0000-4000-8000-000000000097', 'work', '["intake"]',
    '[{"stage":"intake","enteredAt":"2026-01-02T00:00:00.000Z","by":"fixture"}]',
    '{}', 5, 'local', '2026-01-02T00:00:00Z', '2026-01-02T00:00:00Z', '2026-01-02T00:00:00Z');

CREATE FUNCTION parity_abort_resting_move() RETURNS trigger LANGUAGE plpgsql AS \$\$
BEGIN RAISE EXCEPTION 'late transition ledger fault'; END \$\$;
CREATE TRIGGER parity_abort_resting_move BEFORE INSERT ON factory_deferred_decisions FOR EACH ROW
    WHEN (NEW.work_item_id='${ids}5') EXECUTE FUNCTION parity_abort_resting_move();

UPDATE factory_deferred_decisions SET status='leased', lease_owner='old-worker',
    lease_expires_at=now()-interval '1 minute', completed_at=NULL WHERE work_item_id='${ids}1';
UPDATE factory_deferred_decisions SET status='pending', attempts=0, completed_at=NULL WHERE work_item_id='${ids}4';
INSERT INTO factory_run_bindings (id,org_id,factory_project_id,work_item_id,role,thread_id,resource_id,session_id,branch,status,created_at)
VALUES (gen_random_uuid(),'local','$project','${ids}4','builder','no-live-session','$project','no-live-session','fixture','active',now());

CREATE FUNCTION parity_pause_stage_settlement() RETURNS trigger LANGUAGE plpgsql AS \$\$
BEGIN PERFORM pg_advisory_xact_lock(177019325); RETURN NEW; END \$\$;
CREATE TRIGGER parity_pause_stage_settlement BEFORE UPDATE ON factory_deferred_decisions FOR EACH ROW
    WHEN (NEW.work_item_id='${ids}1' AND NEW.status='succeeded')
    EXECUTE FUNCTION parity_pause_stage_settlement();
UPDATE factory_deferred_decisions SET status='pending', completed_at=NULL WHERE work_item_id='${ids}1';
