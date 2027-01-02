CREATE TABLE factory_run_bindings (
    id text PRIMARY KEY,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    work_item_id text NOT NULL
);
CREATE TABLE factory_board_items (
    id uuid PRIMARY KEY,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    metadata jsonb,
    work_item_id text,
    board text
);
CREATE TABLE factory_open_runs (
    kickoff_id text NOT NULL,
    binding_id text NOT NULL,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    end_reason text
);
