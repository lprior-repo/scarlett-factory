CREATE OR REPLACE FUNCTION public.factory_planning_blocks_claim(text, text, text) RETURNS boolean
LANGUAGE plpgsql VOLATILE STRICT AS $$
DECLARE item text := public.factory_planning_item_id($1, $2, $3);
BEGIN
    IF NOT pg_try_advisory_xact_lock(public.factory_planning_item_lock($1, $2, item)) THEN
        RETURN true;
    END IF;
    PERFORM public.factory_planning_expire($1, $2, item);
    RETURN EXISTS (SELECT 1 FROM public.engineering_work WHERE org_id=$1 AND project_id=$2
        AND card_id::text=item AND paused_at IS NOT NULL AND replaced_at IS NULL)
        OR EXISTS (SELECT 1 FROM public.factory_planning_deferrals
            WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=item AND ended_at IS NULL)
        OR public.factory_roadmap_blocks_claim($1, $2, item)
        OR public.clarity_waiting($1, $2, item);
END;
$$;
