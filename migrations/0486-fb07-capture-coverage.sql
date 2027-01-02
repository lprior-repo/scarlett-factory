ALTER TABLE public.scarlett_api_run_changes
    ADD COLUMN IF NOT EXISTS final_patch_cut boolean,
    ADD COLUMN IF NOT EXISTS final_content_unavailable boolean,
    ADD COLUMN IF NOT EXISTS final_ignored_content_present boolean;
