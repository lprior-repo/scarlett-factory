-- Legacy dry-run reroute apply scenario seed.
-- Runs via psql with ON_ERROR_STOP=1 after the whole-schema DDL files;
-- the app's ensure_public_schema then finds every expected table present.

CREATE TABLE IF NOT EXISTS work_items (
    id uuid NOT NULL PRIMARY KEY,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    board text,
    external_source jsonb,
    source_key text,
    claim_key text,
    parent_work_item_id text,
    title text NOT NULL,
    description text,
    stages jsonb NOT NULL,
    stage_history jsonb NOT NULL,
    sessions jsonb NOT NULL,
    metadata jsonb,
    triage_type text,
    autonomy_armed_at timestamp with time zone,
    plans_preapproved_at timestamp with time zone,
    accepted_at timestamp with time zone,
    comment_count integer DEFAULT 0 NOT NULL,
    feed_activity_at timestamp with time zone,
    revision integer DEFAULT 1 NOT NULL,
    created_by text NOT NULL,
    created_at timestamp with time zone NOT NULL,
    updated_by text NOT NULL,
    updated_at timestamp with time zone NOT NULL
);

INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at)
VALUES ('a1000000-0000-4000-8000-000000000001', 'local', 'factory', 'Reroute Parity', now(), now())
ON CONFLICT (id) DO NOTHING;

INSERT INTO factory_board_definition_versions
    (id, org_id, factory_project_id, version, updated_at, seeded_boards, applied_migrations)
VALUES (gen_random_uuid(), 'local', 'a1000000-0000-4000-8000-000000000001', gen_random_uuid()::text, now(),
        '["work"]',
        '["work-phase-runners-v1","self-review-switch-v1","auto-run-switch-v1","work-phase-outcomes-v1"]')
ON CONFLICT (org_id, factory_project_id) DO UPDATE
SET seeded_boards = EXCLUDED.seeded_boards,
    applied_migrations = EXCLUDED.applied_migrations,
    updated_at = now();

INSERT INTO factory_boards
    (id, org_id, factory_project_id, board_key, name, position, revision, created_by, created_at, updated_by, updated_at)
VALUES (gen_random_uuid(), 'local', 'a1000000-0000-4000-8000-000000000001', 'work', 'Work', 0, 1, 'factory', now(), 'factory', now()),
       (gen_random_uuid(), 'local', 'a1000000-0000-4000-8000-000000000001', 'review', 'Code Review', 1, 1, 'factory', now(), 'factory', now())
ON CONFLICT (org_id, factory_project_id, board_key) DO UPDATE
SET name = EXCLUDED.name,
    position = EXCLUDED.position,
    revision = EXCLUDED.revision,
    updated_at = now();

INSERT INTO factory_board_phases
    (id, org_id, factory_project_id, board_key, phase_key, position, name, kind)
VALUES (gen_random_uuid(), 'local', 'a1000000-0000-4000-8000-000000000001', 'work', 'intake', 0, 'Intake', 'resting'),
       (gen_random_uuid(), 'local', 'a1000000-0000-4000-8000-000000000001', 'review', 'intake', 0, 'Intake', 'resting')
ON CONFLICT (org_id, factory_project_id, board_key, phase_key) DO UPDATE
SET position = EXCLUDED.position,
    name = EXCLUDED.name,
    kind = EXCLUDED.kind;

INSERT INTO factory_intake_route_locks
    (id, org_id, factory_project_id, locked_at, seeded_defaults)
VALUES (gen_random_uuid(), 'local', 'a1000000-0000-4000-8000-000000000001', now(),
        '["outside-authors","outside-author-pull-requests","pull-requests","closed-completed","closed-canceled","reopened","pull-request-merged","pull-request-closed","pull-request-closed-issue","pull-request-updated","pull-request-review-requested","linked-pull-request","everything-else"]')
ON CONFLICT (org_id, factory_project_id) DO UPDATE
SET seeded_defaults = EXCLUDED.seeded_defaults,
    locked_at = now();

INSERT INTO factory_intake_routes
    (id, org_id, factory_project_id, name, enabled, position, when_condition, board_key, phase_key, on_events, join_closed_issue, opened_files_pull_requests, outsider_pull_requests_gated, move_to_board_key, revision, created_by, created_at, updated_by, updated_at)
VALUES ('44444444-4444-4444-8444-444444444444', 'local', 'a1000000-0000-4000-8000-000000000001',
        'Intake issues go to Review', TRUE, 0, NULL, 'review', 'intake', '["work_item.opened"]',
        FALSE, TRUE, FALSE, NULL, 1, 'factory', now(), 'factory', now())
ON CONFLICT (org_id, factory_project_id, position) DO UPDATE
SET name = EXCLUDED.name,
    enabled = TRUE,
    when_condition = NULL,
    board_key = EXCLUDED.board_key,
    phase_key = EXCLUDED.phase_key,
    on_events = EXCLUDED.on_events,
    join_closed_issue = EXCLUDED.join_closed_issue,
    opened_files_pull_requests = EXCLUDED.opened_files_pull_requests,
    outsider_pull_requests_gated = EXCLUDED.outsider_pull_requests_gated,
    move_to_board_key = NULL,
    revision = EXCLUDED.revision,
    updated_at = now();

INSERT INTO work_items
    (id, org_id, factory_project_id, board, external_source, title, stages, stage_history, sessions, revision, created_by, created_at, updated_by, updated_at)
VALUES ('33333333-3333-4333-8333-333333333333', 'local', 'a1000000-0000-4000-8000-000000000001', 'work',
        '{"type":"issue","integrationId":"github","url":"https://github.com/acme/repo/issues/1"}',
        'Reroute me to review', '["intake"]', '[]', '{}', 1, 'factory', now(), 'factory', now())
ON CONFLICT (id) DO UPDATE
SET board = 'work',
    external_source = EXCLUDED.external_source,
    title = EXCLUDED.title,
    stages = '["intake"]',
    stage_history = '[]',
    sessions = '{}',
    revision = 1,
    updated_at = now();