ALTER TABLE public.scarlett_post_merge_checks ADD COLUMN IF NOT EXISTS verified_repository text;
ALTER TABLE public.scarlett_post_merge_checks ADD COLUMN IF NOT EXISTS verified_branch text;
ALTER TABLE public.scarlett_post_merge_checks ADD COLUMN IF NOT EXISTS station_lane text;

CREATE TABLE IF NOT EXISTS public.factory_station_external_leases (
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    lane text NOT NULL,
    station text NOT NULL CHECK (station IN ('merge','outcome')),
    work_id uuid NOT NULL,
    token uuid NOT NULL DEFAULT gen_random_uuid(),
    expires_at timestamptz NOT NULL,
    PRIMARY KEY (org_id,factory_project_id,station,work_id)
);
CREATE INDEX IF NOT EXISTS factory_station_external_lane
    ON public.factory_station_external_leases (org_id,factory_project_id,lane,station,expires_at);
