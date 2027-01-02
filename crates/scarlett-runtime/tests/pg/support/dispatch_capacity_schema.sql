CREATE TABLE factory_run_bindings (
    id uuid PRIMARY KEY,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    work_item_id text NOT NULL
);
CREATE TABLE factory_board_items (
    id uuid PRIMARY KEY,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    metadata jsonb
);
