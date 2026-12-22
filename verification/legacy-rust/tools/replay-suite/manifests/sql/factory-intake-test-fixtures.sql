BEGIN;
UPDATE factory_intake_route_locks SET intake_order = '["work","review"]'
WHERE org_id = 'local' AND factory_project_id = 'e3100000-0000-4000-8000-000000000005';
UPDATE factory_board_items SET metadata = '{"intakeRouteId":"previous-route"}'
WHERE id = 'e3120000-0000-4000-8000-000000000003';
UPDATE factory_work_item_sources SET url = 'https://github.com/Acme/Widget/issues/82'
WHERE work_item_id = 'e3110000-0000-4000-8000-000000000003' AND role = 'attached';
UPDATE factory_work_item_sources SET url = 'https://github.com/Acme/Widget/pull/12'
WHERE work_item_id = 'e3110000-0000-4000-8000-000000000003' AND role = 'origin';
UPDATE factory_intake_decisions SET url = 'https://gitlab.example/group/nested/repo/-/merge_requests/91'
WHERE id = 'e3170001-0000-4000-8000-000000000001';
UPDATE factory_intake_decisions SET url = 'https://gitlab.example/group/nested/repo/-/issues/91', outcome = 'placed'
WHERE id = 'e3170001-0000-4000-8000-000000000009';
UPDATE factory_intake_decisions SET url = 'https://example.net/window/items/' || split_part(source_key, '-', 2)
WHERE id::text LIKE 'e3170004-%';

INSERT INTO factory_rule_ingress (id, org_id, factory_project_id, identity, result, created_at)
VALUES ('e3190002-0000-4000-8000-000000000001', 'local', 'e3100000-0000-4000-8000-000000000001', 'event-route:intake-test-103', '{}', '2026-01-03'),
       ('e3190002-0000-4000-8000-000000000003', 'other-org', 'e3100000-0000-4000-8000-000000000001', 'event-route:intake-test-104', '{}', '2026-01-03');
INSERT INTO factory_rule_evaluations (id, ingress_id, created_at)
VALUES ('e3190002-0000-4000-8000-000000000002', 'e3190002-0000-4000-8000-000000000001', '2026-01-03');
INSERT INTO factory_deferred_decisions (id, org_id, factory_project_id, work_item_id, evaluation_id, idempotency_key,
    causal_chain, decision, status, attempts, failure_occurrence, available_at, created_at, updated_at)
SELECT ('e3190001-0000-4000-8000-' || lpad(n::text,12,'0'))::uuid,
    org, 'e3100000-0000-4000-8000-000000000001', 'e3120000-0000-4000-8000-' || lpad(card::text,12,'0'),
    'e3190002-0000-4000-8000-000000000002', 'intake-test-' || n, '[]', decision::jsonb,
    status, 0, 0, '2099-01-01', at::timestamptz, at::timestamptz
FROM (VALUES
 (101,3,'local','pending','2026-01-03 00:00:01','{"type":"routeEvent","event":{"type":"work_item.updated","labels":{"added":["BUG"],"removed":[]}}}'),
 (102,3,'local','retry','2026-01-03 00:00:02','{"type":"routeEvent","event":{"type":"work_item.updated","labels":{"added":[],"removed":["bug"]}}}'),
 (103,3,'local','pending','2026-01-03 00:00:03','{"type":"routeEvent","event":{"type":"pull_request.updated","pullRequest":"112","labels":{"added":["pre-receipt"],"removed":[]},"actorTrusted":true,"pullRequestTrusted":true}}'),
 (104,3,'local','pending','2026-01-03 00:00:04.000999','{"type":"routeEvent","event":{"type":"pull_request.updated","pullRequest":"112","labels":{"added":["kept","status: auto-triaged"],"removed":[]},"actorTrusted":true,"pullRequestTrusted":true}}'),
 (105,3,'local','pending','2026-01-03 00:00:04.000001','{"type":"routeEvent","event":{"type":"pull_request.updated","pullRequest":"112","labels":{"added":["KEPT","fresh"],"removed":[]},"actorTrusted":true,"pullRequestTrusted":false}}'),
 (106,3,'local','dismissed','2026-01-03 00:00:05','{"type":"routeEvent","event":{"type":"pull_request.updated","pullRequest":"112","labels":{"added":[],"removed":["fresh"]}}}'),
 (107,3,'local','succeeded','2026-01-03 00:00:06','{"type":"transition","stage":"done","event":{"type":"pull_request.merged","pullRequest":"112"}}'),
 (108,3,'other-org','succeeded','2026-01-03 00:00:07','{"type":"routeEvent","event":{"type":"work_item.closed"}}'),
 (201,2,'local','pending','2026-01-03 00:00:01','{"type":"routeEvent","event":{"type":"work_item.updated","labels":{"added":["unread"],"removed":[]}}}'),
 (202,2,'local','pending','2026-01-03 00:20:00','{"type":"routeEvent","event":{"type":"work_item.updated","labels":{"added":["still-unread"],"removed":[]}}}')
) v(n,card,org,status,at,decision);

INSERT INTO factory_deferred_decisions (id, org_id, factory_project_id, work_item_id, evaluation_id, idempotency_key,
    causal_chain, decision, status, attempts, failure_occurrence, available_at, created_at, updated_at)
SELECT ('e3190001-0000-4000-8000-' || lpad(n::text,12,'0'))::uuid,
    'local', 'e3100000-0000-4000-8000-000000000001',
    CASE WHEN n < 1000 THEN 'e3120000-0000-4000-8000-000000000002' ELSE 'e3120000-0000-4000-8000-000000000008' END,
    'e3190002-0000-4000-8000-000000000002', 'intake-test-' || n, '[]',
    CASE WHEN n < 1000 THEN '{"type":"invokeSkill","skillName":"fixture","role":"work"}'::jsonb
        ELSE '{"type":"routeEvent","event":{"type":"work_item.reopened"}}'::jsonb END,
    'succeeded', 0, 0, '2099-01-01', '2026-01-03'::timestamptz + n * interval '1 second', '2026-01-03'
FROM (SELECT generate_series(301,500) AS n UNION ALL SELECT generate_series(1001,1012)) fixture;
COMMIT;
