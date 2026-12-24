CREATE TABLE public.factory_board_item_tombstones (
    id uuid NOT NULL,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    deleted_at timestamp with time zone
);

CREATE TABLE public.factory_board_items (
    id uuid NOT NULL,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    work_item_id text NOT NULL,
    triage_type text,
    accepted_at timestamp with time zone,
    autonomy_armed_at timestamp with time zone,
    plans_preapproved_at timestamp with time zone,
    board text,
    parent_board_item_id text,
    stages jsonb NOT NULL,
    stage_history jsonb NOT NULL,
    sessions jsonb NOT NULL,
    metadata jsonb,
    revision integer DEFAULT 1 NOT NULL,
    created_by text NOT NULL,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL,
    migrated_from_updated_at timestamp with time zone,
    migrated_from_hash text,
    changed_at timestamp with time zone
);

CREATE TABLE public.factory_open_runs (
    kickoff_id text PRIMARY KEY,
    closed_at bigint
);

CREATE TABLE IF NOT EXISTS public.factory_board_phases (
    id uuid NOT NULL,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    board_key text NOT NULL,
    phase_key text NOT NULL,
    "position" integer NOT NULL,
    name text NOT NULL,
    description text,
    kind text NOT NULL,
    runner jsonb,
    next_phases jsonb,
    auto_start boolean DEFAULT false NOT NULL,
    auto_start_when jsonb,
    exit_tool jsonb,
    tools jsonb,
    outcomes jsonb
);
