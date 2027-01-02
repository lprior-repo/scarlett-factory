CREATE INDEX IF NOT EXISTS factory_station_escalations_history
    ON public.factory_station_escalations (org_id, project_id, created_at DESC, run_id);
CREATE INDEX IF NOT EXISTS factory_station_escalations_claim
    ON public.factory_station_escalations (org_id, project_id, pending_start_id, created_at DESC);
