ALTER TABLE public.scarlett_post_merge_checks ADD COLUMN IF NOT EXISTS before_value double precision;
ALTER TABLE public.scarlett_post_merge_checks ADD COLUMN IF NOT EXISTS after_value double precision;
ALTER TABLE public.scarlett_post_merge_checks ADD COLUMN IF NOT EXISTS verdict text;
ALTER TABLE public.scarlett_post_merge_checks ADD COLUMN IF NOT EXISTS link_status text NOT NULL DEFAULT 'linked';
ALTER TABLE public.scarlett_post_merge_checks ADD COLUMN IF NOT EXISTS failure_reason text;
DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conrelid='public.scarlett_post_merge_checks'::regclass AND conname='scarlett_post_merge_checks_link_status_check') THEN
        ALTER TABLE public.scarlett_post_merge_checks ADD CONSTRAINT scarlett_post_merge_checks_link_status_check CHECK (link_status IN ('linked','missing_work_item','missing_goal','missing_key_result','missing_telemetry'));
    END IF;
END $$;
