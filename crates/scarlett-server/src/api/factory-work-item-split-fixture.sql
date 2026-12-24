CREATE TABLE work_items (
    id uuid PRIMARY KEY, org_id text NOT NULL, factory_project_id text NOT NULL, board text,
    title text NOT NULL, external_source jsonb, stages jsonb NOT NULL, stage_history jsonb NOT NULL,
    sessions jsonb NOT NULL, created_by text NOT NULL, revision integer NOT NULL,
    created_at timestamptz NOT NULL, updated_at timestamptz NOT NULL, metadata jsonb
);
CREATE TABLE factory_work_item_split_state (
    id text PRIMARY KEY, legacy_updated_at timestamptz, legacy_id text, completed_at timestamptz NOT NULL
);
INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at)
VALUES ('bb193bc0-e112-4f28-88a0-bd904be90aa8', 'local', 'owner', 'Split queue', '2026-01-01', '2026-01-01');
INSERT INTO work_items (id, org_id, factory_project_id, board, title, external_source, stages,
    stage_history, sessions, created_by, revision, created_at, updated_at)
SELECT ('35000000-0000-4000-8000-' || lpad(n::text, 12, '0'))::uuid, 'local',
    'bb193bc0-e112-4f28-88a0-bd904be90aa8', 'work', 'Legacy ' || n,
    CASE WHEN n IN (1, 2, 203) THEN '{"type":"issue","integrationId":"github","externalId":"held"}'::jsonb
         WHEN n = 204 THEN '{"type":"issue","integrationId":"github","externalId":"last","url":"https://github.com/example/repo/issues/42"}'::jsonb END,
    '["done"]', '[]', '{}', 'owner', 1, '2026-01-01', '2026-01-02T00:00:00.123456Z'
FROM generate_series(1, 204) n;
INSERT INTO factory_work_item_split_state (id, legacy_updated_at, legacy_id, completed_at)
SELECT 'work_item_split', updated_at, id::text, '2026-01-03'
FROM work_items ORDER BY updated_at DESC, id DESC LIMIT 1;
INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
VALUES ('36000000-0000-4000-8000-000000000001', 'local', 'bb193bc0-e112-4f28-88a0-bd904be90aa8',
    'Current title', '2026-01-01', '2026-01-04');
INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board,
    stages, stage_history, sessions, created_by, created_at, updated_at)
VALUES ('35000000-0000-4000-8000-000000000001', 'local', 'bb193bc0-e112-4f28-88a0-bd904be90aa8',
    '36000000-0000-4000-8000-000000000001', 'work', '["planning"]', '[]', '{}', 'owner', '2026-01-01', '2026-01-04');
INSERT INTO factory_work_item_sources (id, org_id, factory_project_id, work_item_id, provider,
    integration_id, source_type, external_id, key, labels, created_at, updated_at)
VALUES ('36000000-0000-4000-8000-000000000001', 'local', 'bb193bc0-e112-4f28-88a0-bd904be90aa8',
    '36000000-0000-4000-8000-000000000001', 'github', 'github', 'issue', 'issue:held', '#91', '[]', '2026-01-01', '2026-01-04');
INSERT INTO factory_board_item_tombstones (id, org_id, factory_project_id, deleted_at)
VALUES ('35000000-0000-4000-8000-000000000002', 'local', 'bb193bc0-e112-4f28-88a0-bd904be90aa8', '2026-01-01');
INSERT INTO factory_deferred_decisions (id, org_id, factory_project_id, work_item_id,
    evaluation_id, idempotency_key, causal_chain, decision, status, attempts, available_at, created_at, updated_at)
SELECT ('37000000-0000-4000-8000-' || lpad(n::text, 12, '0'))::uuid, 'local',
    'bb193bc0-e112-4f28-88a0-bd904be90aa8', '35000000-0000-4000-8000-' || lpad(n::text, 12, '0'),
    'eval-' || n, 'job-' || n, '[]', '{"type":"invokeSkill","skillName":"test"}', 'pending', 0,
    '2026-01-01'::timestamptz, '2026-01-01'::timestamptz + n * interval '1 second', '2026-01-01'::timestamptz
FROM unnest(ARRAY[1, 2, 203, 204]) n;
