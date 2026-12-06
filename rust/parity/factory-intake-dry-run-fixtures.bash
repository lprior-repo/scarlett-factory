# Sourced by replay-factory-intake-dry-run.sh after it checks isolation.
load_dry_run_fixtures() {
    sql <<'SQL'
BEGIN;
UPDATE factory_intake_routes SET id = ('e3170000-0000-4000-8000-' ||
    right(factory_project_id,1) || lpad(position::text,11,'0'))::uuid
WHERE factory_project_id LIKE 'e3100000-%';
UPDATE factory_intake_route_locks SET intake_order_origin = 'explicit',
    intake_order = CASE right(factory_project_id,1) WHEN '2' THEN '["work","review","invalid"]'::jsonb ELSE intake_order END
WHERE factory_project_id IN ('e3100000-0000-4000-8000-000000000001','e3100000-0000-4000-8000-000000000002');
INSERT INTO factory_intake_route_locks (id, org_id, factory_project_id, locked_at, seeded_defaults, intake_order, intake_order_origin)
SELECT gen_random_uuid(), org_id, 'e3100000-0000-4000-8000-000000000007', locked_at, seeded_defaults, '["migrated"]', 'explicit'
FROM factory_intake_route_locks WHERE factory_project_id = 'e3100000-0000-4000-8000-000000000001';

-- The decision at exactly the same JS millisecond as a card loses the key to that card.
-- The one a millisecond newer wins even though the same key also exists on a card.
INSERT INTO factory_intake_decisions (id, org_id, factory_project_id, idempotency_key, outcome, evaluator,
    source_key, title, url, arrival, decided_at, resolved_at, resolved_by)
SELECT ('e3170001-0000-4000-8000-' || lpad(n::text,12,'0'))::uuid,
    org_id, 'e3100000-0000-4000-8000-000000000001', 'dry-sample-' || n, 'not_routed', 'intake-order', key,
    title, NULL,
    CASE WHEN source IS NOT NULL THEN jsonb_build_object('title', title, 'source', source, 'sourceKey', key,
        'url', CASE WHEN source = 'github-pr' THEN 'https://github.com/acme/repo/pull/4' END,
        'metadata', CASE WHEN source = 'jira-issue' THEN '{"project":"OPS","key":"TEAM-7","creator":"casey"}'::jsonb
                         ELSE '{"labels":[{"name":"triage"}],"author":"casey"}'::jsonb END,
        'closesIssue', CASE WHEN closes IS NOT NULL THEN jsonb_build_object('workItemId', 'e3120000-0000-4000-8000-' || lpad(closes::text,12,'0')) END) END,
    decided_at::timestamptz, CASE WHEN resolved THEN '2026-01-03'::timestamptz END, CASE WHEN resolved THEN 'local' END
FROM (VALUES
    (1,'local','closed-open','Closed open issue','github-pr',3,'2026-01-02 00:00:01',false),
    (2,'local','closed-terminal','Closed terminal issue','github-pr',10,'2026-01-02 00:00:02',false),
    (3,'local','closed-other-project','Closed other project issue','github-pr',204,'2026-01-02 00:00:02',false),
    (4,'local','closed-missing','Closed missing issue','github-pr',999,'2026-01-02 00:00:02',false),
    (5,'local','jira-arrival','Stored Jira arrival','jira-issue',NULL,'2026-01-02 00:00:03',false),
    (6,'local','e3110000-0000-4000-8000-000000000203','Decision on a tied card','github-issue',NULL,'2026-01-01 00:03:23.000999',false),
    (7,'local','e3110000-0000-4000-8000-000000000202','Decision newer than a card','github-issue',NULL,'2026-01-01 00:03:22.001',false),
    (8,'other-org','foreign-arrival','Foreign arrival','github-issue',NULL,'2026-01-02 00:00:04',false),
    (9,'local','resolved-arrival','Already filed','github-issue',NULL,'2026-01-02 00:00:04',true),
    (10,'local','missing-arrival','No stored arrival',NULL,NULL,'2026-01-02 00:00:04',false),
    (11,'local',NULL,'No source key','github-issue',NULL,'2026-01-02 00:00:04',false),
    (12,'local','closed-with-pr','Closed linked issue','github-pr',2,'2026-01-02 00:00:03',false),
    (13,'local','closed-with-many-stages','Closed multi-stage issue','github-pr',8,'2026-01-02 00:00:04',false)
) sample(n,org_id,key,title,source,closes,decided_at,resolved);
INSERT INTO factory_intake_decisions (id, org_id, factory_project_id, idempotency_key, outcome, evaluator,
    source_key, title, arrival, decided_at)
SELECT ('e3170001-0000-4000-8000-' || lpad(n::text,12,'0'))::uuid,
    'local', 'e3100000-0000-4000-8000-000000000001', 'linear-' || key, 'not_routed',
    'intake-order', key, title,
    jsonb_build_object('title', title, 'source', 'linear-issue', 'sourceKey', key,
        'metadata', jsonb_build_object('creator', 'alex', 'identifier', 'ENG-42',
            'teamKey', 'ENG', 'linearState', 'Todo', 'linearAssignee', 'Sam',
            'labels', jsonb_build_array('frontend'))),
    '2030-01-01'::timestamptz + (n - 14) * interval '1 second'
FROM (VALUES
    (14, 'linear-author', 'Linear author'),
    (15, 'linear-state', 'Linear state'),
    (16, 'linear-key', 'Linear key'),
    (17, 'linear-repository', 'Linear repository'),
    (18, 'linear-assignee', 'Linear assignee')
) sample(n, key, title);
INSERT INTO factory_intake_decisions (id, org_id, factory_project_id, idempotency_key, outcome, evaluator,
    board_key, route_id, source_key, title, arrival, decided_at)
VALUES ('e3170005-0000-4000-8000-000000000001','local',
    'e3100000-0000-4000-8000-000000000009','route-id-only','placed','intake-order',
    'alpha','e3170000-0000-4000-8000-900000000001','route-id-only','Route id only',
    jsonb_build_object('title','Route id only','source','github-issue','sourceKey','route-id-only',
        'url','https://github.com/acme/repo/issues/9',
        'metadata',jsonb_build_object('author','casey','authorTrusted',true)),
    '2026-01-02');


-- Pull request metadata is read from today's scoped card; even a closed attachment counts.
INSERT INTO factory_work_item_sources (id, org_id, factory_project_id, work_item_id, provider, integration_id,
    source_type, external_id, labels, role, state, metadata, created_at, updated_at)
VALUES ('e3170002-0000-4000-8000-000000000001','local','e3100000-0000-4000-8000-000000000001',
    'e3110000-0000-4000-8000-000000000003','github','github','pull-request','pull-request:closed-attachment',
    '[]','attached','closed','{"githubPullRequestNumber":7}','2026-01-02','2026-01-02'),
    ('e3170002-0000-4000-8000-000000000002','local','e3100000-0000-4000-8000-000000000001',
    'e3110000-0000-4000-8000-000000000008','github','github','pull-request','pull-request:closed-multi-stage',
    '[]','attached','closed','{"githubPullRequestNumber":8}','2026-01-02','2026-01-02'),
    ('e3170002-0000-4000-8000-000000000003','local','e3100000-0000-4000-8000-000000000009',
    'e3110000-0000-4000-8000-000000000999','github','github','issue','route-id-only',
    '[]','origin',NULL,'{"author":"casey","authorTrusted":true}','2026-01-02','2026-01-02');

INSERT INTO factory_intake_decisions (id, org_id, factory_project_id, idempotency_key, outcome, evaluator,
    board_key, route_id, title, decided_at)
SELECT ('e3170003-0000-4000-8000-' || lpad(n::text,12,'0'))::uuid, org_id,
    'e3100000-0000-4000-8000-' || lpad(project::text,12,'0'), 'dry-filed-' || n, outcome, 'intake-order',
    'alpha','e3170000-0000-4000-8000-100000000002','Historical result ' || n,
    statement_timestamp() - age
FROM (VALUES (1,'local',1,'placed',interval '2 days'), (2,'local',1,'placed',interval '28 days'),
    (3,'local',1,'placed',interval '31 days'),(4,'local',1,'rule_skipped',interval '1 day'),
    (5,'local',2,'placed',interval '1 day'),(6,'other-org',1,'placed',interval '1 day')) sample(n,org_id,project,outcome,age);

-- Limit unresolved reads before skipping a row without its arrival payload.
INSERT INTO factory_intake_decisions (id, org_id, factory_project_id, idempotency_key, outcome, evaluator,
    source_key, title, arrival, decided_at)
SELECT ('e3170004-0000-4000-8000-' || lpad(n::text,12,'0'))::uuid, 'local',
    'e3100000-0000-4000-8000-000000000007', 'dry-window-' || n, 'not_routed', 'route-list',
    'window-' || n, 'Window entry ' || n,
    CASE WHEN n < 201 THEN jsonb_build_object('title','Window entry ' || n,'source','linear-issue','sourceKey','window-' || n) END,
    '2026-01-02'::timestamptz + n * interval '1 second'
FROM generate_series(1,201) n;
COMMIT;
SQL
}
