-- Rows as the server at commit e68f152be stored them: a thread, and a card whose funded start
-- has one settled, one held and one unknown provider call.

INSERT INTO scarlett_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt") VALUES
    ('thread-1', 'local', 'First', '{"scarlett":{"om":{"currentTask":"Fix the build"}}}', now(), now());
INSERT INTO scarlett_messages (id, thread_id, content, role, type, "createdAt", "resourceId") VALUES
    ('question', 'thread-1', '{"format":2,"parts":[{"type":"text","text":"hello"}]}',
     'user', 'v2', now(), 'local');

INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at)
    VALUES ('00000000-0000-4000-8000-000000000001', 'local', 'local', 'Project', now(), now());
INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
    VALUES ('00000000-0000-4000-8000-000000000002', 'local', '00000000-0000-4000-8000-000000000001',
            'Funded work', now(), now());
INSERT INTO factory_board_items
        (id, org_id, factory_project_id, work_item_id, board, stages, stage_history, sessions,
         created_by, created_at, updated_at, changed_at)
    VALUES ('00000000-0000-4000-8000-000000000003', 'local', '00000000-0000-4000-8000-000000000001',
            '00000000-0000-4000-8000-000000000002', 'work', '["execute"]', '[]', '{}',
            'local', now(), now(), now());
INSERT INTO factory_run_bindings
        (id, org_id, factory_project_id, work_item_id, role, thread_id, resource_id, session_id,
         branch, status, created_at)
    VALUES ('00000000-0000-4000-8000-000000000004', 'local', '00000000-0000-4000-8000-000000000001',
            '00000000-0000-4000-8000-000000000003', 'work', 'thread-1', 'local', 'thread-1',
            'work', 'active', now());
INSERT INTO factory_pending_starts
        (id, org_id, factory_project_id, binding_id, kickoff_key, message, status, attempts,
         claim_generation, available_at, created_at, updated_at, work_item_generation,
         observed_parent, attempt_ordinal)
    VALUES ('00000000-0000-4000-8000-000000000005', 'local', '00000000-0000-4000-8000-000000000001',
            '00000000-0000-4000-8000-000000000004', 'kickoff', 'start', 'retry', 1, 1, now(), now(),
            now(), 1, 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 1);

INSERT INTO factory_work_item_funding
        (org_id, factory_project_id, work_item_id, limit_microusd, reserved_microusd, spent_microusd)
    VALUES ('local', '00000000-0000-4000-8000-000000000001', '00000000-0000-4000-8000-000000000003',
            1000, 390, 10);
INSERT INTO factory_work_item_funding_reservations
        (pending_start_id, org_id, factory_project_id, work_item_id, work_item_generation,
         attempt_ordinal, parent, lease_owner, claim_generation, granted_microusd,
         remaining_microusd, next_call_number)
    VALUES ('00000000-0000-4000-8000-000000000005', 'local', '00000000-0000-4000-8000-000000000001',
            '00000000-0000-4000-8000-000000000003', 1, 1, 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
            'worker', 1, 400, 190, 4);
INSERT INTO factory_work_item_funding_tickets
        (ticket_id, pending_start_id, org_id, factory_project_id, work_item_id, work_item_generation,
         attempt_ordinal, parent, lease_owner, claim_generation, call_number, provider, model, scope,
         reserved_microusd, actual_microusd, status)
    SELECT ticket::uuid, '00000000-0000-4000-8000-000000000005', 'local',
           '00000000-0000-4000-8000-000000000001', '00000000-0000-4000-8000-000000000003', 1, 1,
           'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 'worker', 1, number, 'provider', 'model', 'scope',
           100, actual, status
    FROM (VALUES ('00000000-0000-4000-8000-0000000000a1', 1, 10, 'settled'),
                 ('00000000-0000-4000-8000-0000000000a2', 2, NULL, 'held'),
                 ('00000000-0000-4000-8000-0000000000a3', 3, NULL, 'unknown'))
         AS calls(ticket, number, actual, status);
