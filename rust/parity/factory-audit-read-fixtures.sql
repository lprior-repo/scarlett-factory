-- After project-storage-fixtures.sql, in the disposable Factory recording database.
-- Row n has occurred_at 12:00Z minus floor(n/2) minutes, so rows 2k and 2k+1 tie on time and
-- only the id orders them. Row 191 (id ...00bf) sits at 10:25:00Z, the audit cursor under test.
BEGIN;
SET LOCAL TIME ZONE 'UTC';
DELETE FROM audit_events WHERE id::text LIKE 'e2000000-0000-4000-8000-%';

INSERT INTO audit_events (
    id, org_id, actor_id, actor_type, action, targets, metadata,
    factory_project_id, project_repository_id, context, occurred_at
)
SELECT ('e2000000-0000-4000-8000-' || lpad(to_hex(n), 12, '0'))::uuid,
    org, actor, actor_type,
    CASE n % 6
        WHEN 0 THEN 'factory.board.created'
        WHEN 1 THEN 'factory.skill.created'
        WHEN 2 THEN 'factory.work_item.created'
        WHEN 3 THEN 'factory.run.started'
        WHEN 4 THEN 'factory.board.updated'
        ELSE 'factory.skill.deleted'
    END,
    jsonb_build_array(jsonb_build_object('type', 'board', 'id', 'parity-board-' || (n % 4))),
    CASE WHEN actor = 'scarlett-parity-actor-b'
        THEN jsonb_build_object('__actorProfile', jsonb_build_object('name', 'Parity B', 'avatarUrl', 'https://example.test/b.png'))
        ELSE '{}'::jsonb END,
    project, NULL, '{}'::jsonb,
    '2026-06-01T12:00:00Z'::timestamptz - ((n / 2) * interval '1 minute')
FROM (
    SELECT n,
        CASE n % 3 WHEN 0 THEN 'scarlett-parity-actor-a' WHEN 1 THEN 'scarlett-parity-actor-b' ELSE 'factory' END AS actor,
        CASE WHEN n % 3 = 2 THEN 'automation' ELSE 'human' END AS actor_type,
        'local' AS org,
        'a1000000-0000-4000-8000-000000000001' AS project
    FROM generate_series(1, 120) AS n
) AS page;

INSERT INTO audit_events (
    id, org_id, actor_id, actor_type, action, targets, metadata,
    factory_project_id, project_repository_id, context, occurred_at
) VALUES
    ('e2000000-0000-4000-8000-000000000121', 'local', 'scarlett-parity-actor-b', 'human',
        'factory.legacy.thing', '[]', '{}', 'a1000000-0000-4000-8000-000000000001', NULL, '{}',
        '2026-06-01T11:59:00Z'),
    ('e2000000-0000-4000-8000-000000000300', 'local', 'scarlett-parity-actor-a', 'human',
        'factory.board.created', '[]', '{}', 'a1000000-0000-4000-8000-000000000004', NULL, '{}',
        '2026-06-01T11:00:00Z'),
    ('e2000000-0000-4000-8000-000000000301', 'local', 'scarlett-parity-actor-b', 'human',
        'factory.skill.created', '[]', '{}', 'a1000000-0000-4000-8000-000000000004', NULL, '{}',
        '2026-06-01T11:01:00Z'),
    ('e2000000-0000-4000-8000-000000000400', 'other-org', 'scarlett-parity-actor-a', 'human',
        'factory.board.created', '[]', '{}', 'a1000000-0000-4000-8000-000000000001', NULL, '{}',
        '2026-06-01T11:30:00Z');
COMMIT;
