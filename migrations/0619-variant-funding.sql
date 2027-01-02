CREATE UNIQUE INDEX IF NOT EXISTS factory_study_observation_slot ON public.factory_study_observations
    (org_id,project_id,study_id,((environment->>'ordinal')::integer));
CREATE UNIQUE INDEX IF NOT EXISTS factory_improvement_one_interruption ON public.factory_improvement_capacity_interruptions
    (org_id,project_id) WHERE restored_at IS NULL;
CREATE INDEX IF NOT EXISTS factory_variant_ticket_scope ON public.factory_work_item_funding_tickets(org_id,factory_project_id,work_item_id);
CREATE OR REPLACE FUNCTION public.factory_variant_funding_guard() RETURNS trigger LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE arm record; charged numeric;
BEGIN
    SELECT a.card_id,a.work_item_id,g.decided_at,g.winner,g.per_arm INTO arm
        FROM public.factory_variant_arms a JOIN public.factory_variant_groups g ON (a.org_id,a.project_id,a.group_id)=(g.org_id,g.project_id,g.id)
        WHERE a.org_id=NEW.org_id AND a.project_id=NEW.factory_project_id AND NEW.work_item_id IN (a.card_id::text,a.work_item_id)
        FOR UPDATE OF g;
    IF NOT FOUND THEN RETURN NEW; END IF;
    IF arm.decided_at IS NOT NULL THEN
        IF arm.winner=arm.card_id THEN RETURN NEW; END IF;
        RAISE EXCEPTION 'closed variant' USING ERRCODE='23514';
    END IF;
    SELECT coalesce(sum(coalesce(r.true_microusd,t.actual_microusd,t.reserved_microusd)),0) INTO charged
        FROM public.factory_work_item_funding_tickets t LEFT JOIN public.factory_work_item_funding_reconciliations r USING(ticket_id)
        WHERE t.org_id=NEW.org_id AND t.factory_project_id=NEW.factory_project_id AND t.work_item_id IN (arm.card_id::text,arm.work_item_id);
    IF charged + NEW.reserved_microusd > arm.per_arm THEN
        RAISE EXCEPTION 'variant budget exhausted' USING ERRCODE='23514';
    END IF;
    RETURN NEW;
END;
$$;
CREATE OR REPLACE TRIGGER factory_variant_funding_guard BEFORE INSERT ON public.factory_work_item_funding_tickets
    FOR EACH ROW EXECUTE FUNCTION public.factory_variant_funding_guard();
CREATE OR REPLACE TRIGGER factory_variant_arms_frozen BEFORE UPDATE OR DELETE OR TRUNCATE ON public.factory_variant_arms
    FOR EACH STATEMENT EXECUTE FUNCTION public.factory_trial_immutable();
