ALTER TABLE public.scarlett_api_run_pull_requests ADD COLUMN IF NOT EXISTS requested_by text;
ALTER TABLE public.scarlett_api_github_webhook_deliveries
    ADD COLUMN IF NOT EXISTS repository_slug text,
    ADD COLUMN IF NOT EXISTS pull_number bigint,
    ADD COLUMN IF NOT EXISTS pull_updated_at timestamptz,
    ADD COLUMN IF NOT EXISTS pull_payload jsonb;
CREATE INDEX IF NOT EXISTS scarlett_pull_delivery_latest
    ON public.scarlett_api_github_webhook_deliveries
    (org_id,project_id,repository_slug,pull_number,pull_updated_at DESC,received_at DESC)
    WHERE pull_number IS NOT NULL;
