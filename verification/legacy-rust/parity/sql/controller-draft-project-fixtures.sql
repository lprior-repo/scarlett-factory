INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at)
VALUES
    ('5c000000-0000-4000-8000-0000000000c1', 'local', 'local', 'First project', now(), now()),
    ('5c000000-0000-4000-8000-0000000000c2', 'local', 'local', 'Bare project', now(), now()),
    ('5c000000-0000-4000-8000-0000000000c3', 'other-org', 'other-user', 'Foreign project', now(), now()),
    ('5c000000-0000-4000-8000-0000000000c4', 'local', 'local', 'Second project', now(), now());

INSERT INTO source_control_installations (
    id, integration_id, org_id, connected_by_user_id, external_id, provider_metadata, created_at
) VALUES
    ('5c000000-0000-4000-8000-0000000000a1', 'github', 'local', 'local', '9001', '{}', now()),
    ('5c000000-0000-4000-8000-0000000000a2', 'gitlab', 'local', 'local', 'gl-77', '{}', now()),
    ('5c000000-0000-4000-8000-0000000000a3', 'github', 'other-org', 'other-user', '9009', '{}', now());

INSERT INTO source_control_repositories (
    id, installation_id, external_id, slug, default_branch, provider_metadata, created_at, updated_at
) VALUES
    ('5c000000-0000-4000-8000-0000000000b1', '5c000000-0000-4000-8000-0000000000a1', '7001', 'acme/alpha', 'main', '{}', now(), now()),
    ('5c000000-0000-4000-8000-0000000000b2', '5c000000-0000-4000-8000-0000000000a1', '7002', 'acme/beta', 'develop', '{}', now(), now()),
    ('5c000000-0000-4000-8000-0000000000b3', '5c000000-0000-4000-8000-0000000000a2', '8101', 'acme-group/gamma', 'main', '{}', now(), now()),
    ('5c000000-0000-4000-8000-0000000000b4', '5c000000-0000-4000-8000-0000000000a3', '7009', 'other/foreign', 'main', '{}', now(), now()),
    ('5c000000-0000-4000-8000-0000000000b5', '5c000000-0000-4000-8000-0000000000a1', '7005', 'acme/secondary', 'main', '{}', now(), now());

INSERT INTO factory_project_source_control_connections (
    id, factory_project_id, integration_id, installation_id, created_by_user_id, created_at
) VALUES
    ('5c000000-0000-4000-8000-0000000000d1', '5c000000-0000-4000-8000-0000000000c1', 'github',
     '5c000000-0000-4000-8000-0000000000a1', 'local', now()),
    ('5c000000-0000-4000-8000-0000000000d2', '5c000000-0000-4000-8000-0000000000c1', 'gitlab',
     '5c000000-0000-4000-8000-0000000000a2', 'local', now()),
    ('5c000000-0000-4000-8000-0000000000d4', '5c000000-0000-4000-8000-0000000000c4', 'github',
     '5c000000-0000-4000-8000-0000000000a1', 'local', now()),
    ('5c000000-0000-4000-8000-0000000000d5', '5c000000-0000-4000-8000-0000000000c1', 'github',
     '5c000000-0000-4000-8000-0000000000a3', 'local', now()),
    ('5c000000-0000-4000-8000-0000000000d6', '5c000000-0000-4000-8000-0000000000c1', 'github',
     '5c000000-0000-4000-8000-0000000000a2', 'local', now());

INSERT INTO factory_project_repositories (
    id, connection_id, repository_id, branch, position, in_environment, created_at, updated_at
) VALUES
    ('5c000000-0000-4000-8000-0000000000e1', '5c000000-0000-4000-8000-0000000000d1',
     '5c000000-0000-4000-8000-0000000000b1', 'release/stable', 1, true, now(), now()),
    ('5c000000-0000-4000-8000-0000000000e2', '5c000000-0000-4000-8000-0000000000d2',
     '5c000000-0000-4000-8000-0000000000b3', NULL, -5, true, now(), now()),
    ('5c000000-0000-4000-8000-0000000000e3', '5c000000-0000-4000-8000-0000000000d4',
     '5c000000-0000-4000-8000-0000000000b2', NULL, 1, true, now(), now()),
    ('5c000000-0000-4000-8000-0000000000e4', '5c000000-0000-4000-8000-0000000000d5',
     '5c000000-0000-4000-8000-0000000000b4', NULL, -4, true, now(), now()),
    ('5c000000-0000-4000-8000-0000000000e5', '5c000000-0000-4000-8000-0000000000d1',
     '5c000000-0000-4000-8000-0000000000b4', NULL, -3, true, now(), now()),
    ('5c000000-0000-4000-8000-0000000000e6', '5c000000-0000-4000-8000-0000000000d1',
     '5c000000-0000-4000-8000-0000000000b2', NULL, -2, false, now(), now()),
    ('5c000000-0000-4000-8000-0000000000e7', '5c000000-0000-4000-8000-0000000000d6',
     '5c000000-0000-4000-8000-0000000000b3', NULL, -1, true, now(), now()),
    ('5c000000-0000-4000-8000-0000000000e8', '5c000000-0000-4000-8000-0000000000d1',
     '5c000000-0000-4000-8000-0000000000b5', NULL, 2, true, now(), now());

INSERT INTO source_control_sessions (
    id, session_id, project_repository_id, factory_project_id, org_id, user_id, branch, base_branch,
    visibility, created_at, updated_at
) VALUES (
    '5c000000-0000-4000-8000-0000000000fa', 'existing-project-session',
    '5c000000-0000-4000-8000-0000000000e1', '5c000000-0000-4000-8000-0000000000c1',
    'local', 'local', 'feature/one', 'main', 'org', now(), now()
);
