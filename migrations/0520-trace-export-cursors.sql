CREATE TABLE IF NOT EXISTS public.scarlett_trace_export_cursors (
    destination text PRIMARY KEY,
    xact_id text NOT NULL,
    cursor_id bigint NOT NULL,
    updated_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
