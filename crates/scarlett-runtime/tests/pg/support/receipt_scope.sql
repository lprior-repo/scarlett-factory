CREATE TABLE IF NOT EXISTS factory_pending_starts (
    id uuid PRIMARY KEY,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    binding_id text NOT NULL
);

CREATE TABLE IF NOT EXISTS factory_run_bindings (
    id uuid PRIMARY KEY,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    work_item_id text NOT NULL
);

CREATE TABLE IF NOT EXISTS factory_board_items (
    id uuid PRIMARY KEY,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    work_item_id text NOT NULL
);
