ALTER TABLE public.factory_work_item_landings ADD COLUMN IF NOT EXISTS route_variant text;
CREATE INDEX IF NOT EXISTS factory_routing_landings_window ON public.factory_work_item_landings
    (org_id, factory_project_id, landed_at, work_item_id) WHERE costs_complete;
CREATE INDEX IF NOT EXISTS factory_routing_landings_history ON public.factory_work_item_landings
    (org_id, factory_project_id, work_item_id, landed_at DESC);
