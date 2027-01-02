CREATE OR REPLACE FUNCTION factory_roadmap_budget(text,text,text) RETURNS jsonb
LANGUAGE plpgsql STABLE STRICT AS $$
BEGIN
    RETURN (SELECT coalesce(jsonb_agg(jsonb_build_object('tier',tier,'unit',unit,'period',period,
      'amount',limit_amount,'revision',revision,'goal',goal_id,'id',id) ORDER BY id),'[]'::jsonb)
      FROM factory_cost_budgets WHERE org_id=$1 AND project_id::text=$2 AND (goal_id IS NULL OR goal_id=$3)
        AND unit IN ('calls','microUsd'));
END;
$$;

CREATE OR REPLACE FUNCTION factory_roadmap_started(text,text,text,text) RETURNS boolean
LANGUAGE plpgsql STABLE STRICT AS $$
BEGIN
    RETURN EXISTS (SELECT 1 FROM factory_run_bindings WHERE org_id=$1 AND factory_project_id=$2
        AND work_item_id IN ($3,$4) AND status='active') OR EXISTS (
        SELECT 1 FROM scarlett.event WHERE org_id=$1 AND factory_project_id=$2
        AND work_item_id IN ($3,$4) AND kind='run_start') OR EXISTS (
        SELECT 1 FROM factory_work_item_landings WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id IN ($3,$4));
END;
$$;

CREATE OR REPLACE FUNCTION factory_roadmap_waiting(text,text,jsonb) RETURNS text[]
LANGUAGE sql STABLE STRICT AS $$
    SELECT ARRAY(SELECT d.id FROM jsonb_array_elements_text($3) d(id) WHERE NOT EXISTS (
        SELECT 1 FROM factory_roadmap_items r JOIN factory_board_items b ON b.org_id=r.org_id
          AND b.factory_project_id=r.factory_project_id AND b.id::text=r.card_id
        JOIN factory_work_item_landings l ON l.org_id=b.org_id AND l.factory_project_id=b.factory_project_id
          AND l.work_item_id IN (b.id::text,b.work_item_id)
        WHERE r.org_id=$1 AND r.factory_project_id=$2 AND r.id::text=d.id AND r.state='approved') ORDER BY d.id);
$$;

CREATE OR REPLACE FUNCTION factory_roadmap_blocks_claim(text, text, text) RETURNS boolean
LANGUAGE sql STABLE STRICT AS $$
    SELECT EXISTS (SELECT 1 FROM factory_roadmap_items r JOIN factory_board_items b
       ON b.org_id=r.org_id AND b.factory_project_id=r.factory_project_id AND b.id::text=r.card_id
       WHERE r.org_id=$1 AND r.factory_project_id=$2 AND r.card_id=$3 AND (
         r.state <> 'approved' OR b.metadata->>'planType' IS DISTINCT FROM 'planned' OR
         (NOT factory_roadmap_started($1,$2,$3,b.work_item_id) AND (
           r.approved_budget IS DISTINCT FROM factory_roadmap_budget($1,$2,r.objective_id)
           OR cardinality(factory_roadmap_waiting($1,$2,r.dependencies)) > 0
           OR b.metadata->>'objectiveId' IS DISTINCT FROM r.objective_id
           OR b.metadata->>'keyResultId' IS DISTINCT FROM r.key_result_id
           OR b.metadata->>'hypothesis' IS DISTINCT FROM r.hypothesis
           OR b.metadata->'expectedDelta' IS DISTINCT FROM to_jsonb(r.expected_delta)
           OR b.metadata->>'flowItem' IS DISTINCT FROM r.flow_item
           OR b.metadata->>'roadmapId' IS DISTINCT FROM r.id::text))));
$$;

CREATE OR REPLACE FUNCTION factory_roadmap_close() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.metadata->>'planType' IN ('aged','canceled') AND OLD.metadata->>'planType' IS DISTINCT FROM NEW.metadata->>'planType' THEN
        WITH closed AS (UPDATE factory_roadmap_items SET state=NEW.metadata->>'planType',plan_type=NEW.metadata->>'planType',updated_at=clock_timestamp()
          WHERE org_id=NEW.org_id AND factory_project_id=NEW.factory_project_id AND card_id=NEW.id::text AND state IN ('approved','proposed') RETURNING *)
        INSERT INTO factory_roadmap_events(org_id,factory_project_id,roadmap_id,actor,action,after_value)
          SELECT org_id,factory_project_id,id,coalesce(NEW.stage_history->-1->>'by','board'),state,to_jsonb(closed) FROM closed;
    END IF;
    RETURN NEW;
END;
$$;
CREATE OR REPLACE TRIGGER factory_roadmap_close_card AFTER UPDATE OF metadata ON public.factory_board_items
    FOR EACH ROW EXECUTE FUNCTION factory_roadmap_close();
