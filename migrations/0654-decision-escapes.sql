CREATE TABLE IF NOT EXISTS public.factory_decision_escapes (
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    work_item_id text NOT NULL,
    card_id text NOT NULL,
    decision_id text NOT NULL,
    clause_id text NOT NULL,
    merge_run_id uuid NOT NULL,
    discovered_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (org_id, factory_project_id, work_item_id, decision_id)
);
CREATE OR REPLACE FUNCTION public.factory_track_decision_escape() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF jsonb_typeof(NEW.metadata->'openDecisions') IS DISTINCT FROM 'array' THEN
        RETURN NEW;
    END IF;
    INSERT INTO public.factory_decision_escapes
        (org_id,factory_project_id,work_item_id,card_id,decision_id,clause_id,merge_run_id)
    SELECT NEW.org_id,NEW.factory_project_id,NEW.work_item_id,NEW.id::text,
           d.entry->>'id',d.entry->>'clauseId',landing.run_id
      FROM (SELECT run_id FROM public.factory_work_item_landings
             WHERE org_id=NEW.org_id AND factory_project_id=NEW.factory_project_id
               AND work_item_id=NEW.work_item_id AND landed_at<=clock_timestamp()
             ORDER BY landed_at DESC,run_id LIMIT 1) landing
      CROSS JOIN LATERAL (SELECT value AS entry FROM jsonb_array_elements(NEW.metadata->'openDecisions') LIMIT 48) d
     WHERE d.entry->>'workItemId'=NEW.id::text AND length(d.entry->>'id') BETWEEN 1 AND 64
       AND length(d.entry->>'clauseId') BETWEEN 1 AND 128
       AND NOT COALESCE((OLD.metadata->'openDecisions') @> jsonb_build_array(jsonb_build_object('id',d.entry->>'id')),false)
    ON CONFLICT DO NOTHING;
    RETURN NEW;
END;
$$;
CREATE OR REPLACE TRIGGER factory_track_decision_escape
AFTER UPDATE OF metadata ON public.factory_board_items FOR EACH ROW
WHEN ((OLD.metadata->'openDecisions') IS DISTINCT FROM (NEW.metadata->'openDecisions'))
EXECUTE FUNCTION public.factory_track_decision_escape();
