INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
VALUES ('f5000000-0000-4000-8000-000000000002', 'local', 'a1000000-0000-4000-8000-000000000001',
        'migrated split fixture', now(), now());
INSERT INTO factory_board_items
    (id, org_id, factory_project_id, work_item_id, stages, stage_history, sessions,
     created_by, created_at, updated_at)
VALUES ('f5000000-0000-4000-8000-000000000001', 'local', 'a1000000-0000-4000-8000-000000000001',
        'f5000000-0000-4000-8000-000000000002', '[]', '[]', '{}', 'local', now(), now());
