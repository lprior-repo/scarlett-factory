ALTER TABLE public.scarlett_api_run_stage_checkpoints
    ADD COLUMN IF NOT EXISTS base_sha text,
    ADD COLUMN IF NOT EXISTS run_diff_hash text,
    ADD COLUMN IF NOT EXISTS run_diff_truncated boolean;
