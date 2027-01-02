ALTER TABLE IF EXISTS public.scarlett_api_run_stage_checkpoints
    ADD COLUMN IF NOT EXISTS stage_id text,
    ADD COLUMN IF NOT EXISTS parent_sha text,
    ADD COLUMN IF NOT EXISTS diff_hash text,
    ADD COLUMN IF NOT EXISTS diff_truncated boolean NOT NULL DEFAULT false,
    ADD COLUMN IF NOT EXISTS artifact_warning boolean NOT NULL DEFAULT false;
