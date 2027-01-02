ALTER TABLE public.factory_work_item_landings ADD COLUMN IF NOT EXISTS lane text;
ALTER TABLE public.factory_work_item_landings ADD COLUMN IF NOT EXISTS size text;
ALTER TABLE public.factory_work_item_landings ADD COLUMN IF NOT EXISTS planned boolean;
CREATE INDEX IF NOT EXISTS factory_work_item_landings_capacity_idx ON public.factory_work_item_landings (org_id, factory_project_id, lane, landing_tier, size, landed_at) WHERE planned AND lane IS NOT NULL AND size IS NOT NULL AND landing_tier IS NOT NULL;
