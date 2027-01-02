CREATE INDEX IF NOT EXISTS factory_monthly_routing_accepted
    ON public.factory_monthly_routing (org_id, project_id, task_type, repo_area, difficulty, month_end DESC)
    INCLUDE (starting_tier) WHERE decision='accepted';
CREATE INDEX IF NOT EXISTS factory_monthly_routing_review
    ON public.factory_monthly_routing (org_id, project_id, month_end DESC, proposal_id)
    WHERE period_start IS NOT NULL;
