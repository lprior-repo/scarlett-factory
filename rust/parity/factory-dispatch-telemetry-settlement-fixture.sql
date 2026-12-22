INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at)
VALUES ('a1000000-0000-4000-8000-000000000001', 'local', 'local', 'Fixture project', now(), now());

INSERT INTO factory_project_source_control_connections
    (id, factory_project_id, integration_id, installation_id, created_by_user_id, created_at)
VALUES ('a1000000-0000-4000-8000-000000000002', 'a1000000-0000-4000-8000-000000000001',
        'github', 'fixture-installation', 'local', now());

INSERT INTO factory_project_repositories (id, connection_id, repository_id, created_at, updated_at)
VALUES ('a1000000-0000-4000-8000-000000000003', 'a1000000-0000-4000-8000-000000000002',
        'fixture-repository', now(), now());

INSERT INTO source_control_sessions
    (id, session_id, project_repository_id, factory_project_id, org_id, user_id,
     branch, base_branch, title, visibility, created_at, updated_at)
VALUES ('a1000000-0000-4000-8000-000000000004', 'fixture-session',
        'a1000000-0000-4000-8000-000000000003', 'a1000000-0000-4000-8000-000000000001',
        'local', 'local', 'fixture-branch', 'main', 'Fixture session', 'private', now(), now());

INSERT INTO scarlett_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt")
VALUES ('fixture-session', 'a1000000-0000-4000-8000-000000000001', '',
        '{"factorySessionId":"fixture-session"}', now(), now());

INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
VALUES ('a1000000-0000-4000-8000-000000000005', 'local', 'a1000000-0000-4000-8000-000000000001',
        'raw-fixture-content-must-not-be-telemetry', now(), now());

INSERT INTO factory_board_items
    (id, org_id, factory_project_id, work_item_id, board, stages, stage_history, sessions,
     created_by, created_at, updated_at, changed_at)
VALUES ('a1000000-0000-4000-8000-000000000006', 'local', 'a1000000-0000-4000-8000-000000000001',
        'a1000000-0000-4000-8000-000000000005', 'work', '["backlog"]', '[]',
        '{"build":{"sessionId":"fixture-session","startedBy":"local"}}',
        'local', now(), now(), now());

INSERT INTO factory_run_bindings
    (id, org_id, factory_project_id, work_item_id, role, thread_id, resource_id, session_id,
     branch, status, created_at)
VALUES ('a1000000-0000-4000-8000-000000000008', 'local', 'a1000000-0000-4000-8000-000000000001',
        'a1000000-0000-4000-8000-000000000006', 'build', 'fixture-session',
        'a1000000-0000-4000-8000-000000000001', 'fixture-session', 'fixture-branch', 'active', now());

INSERT INTO factory_deferred_decisions
    (id, org_id, factory_project_id, work_item_id, evaluation_id, idempotency_key, causal_chain,
     actor, decision, status, attempts, available_at, created_at, updated_at)
VALUES ('a1000000-0000-4000-8000-000000000007', 'local', 'a1000000-0000-4000-8000-000000000001',
        'a1000000-0000-4000-8000-000000000006', 'fixture-evaluation', 'fixture-decision', '[]',
        '{"type":"human","id":"raw-fixture-content-must-not-be-telemetry"}',
        '{"type":"sendMessage","role":"build","untrustedPullRequestEvent":true,
           "message":"raw-fixture-content-must-not-be-telemetry"}', 'proposed', 0, now(), now(), now());
