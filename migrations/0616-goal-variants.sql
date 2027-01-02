CREATE TABLE IF NOT EXISTS public.factory_variant_groups (
    org_id text NOT NULL, project_id text NOT NULL, id uuid NOT NULL,
    objective text NOT NULL, key_result text NOT NULL, hypothesis text NOT NULL, expected_delta double precision NOT NULL,
    source_item text NOT NULL, contract_version integer NOT NULL, clause integer NOT NULL,
    budget_id uuid NOT NULL, per_arm bigint NOT NULL CHECK (per_arm>0),
    started_by text NOT NULL, started_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    decided_at timestamptz, decided_by text, winner uuid, evidence jsonb,
    PRIMARY KEY (org_id,project_id,id),
    CHECK ((decided_at IS NULL)=(decided_by IS NULL) AND (decided_at IS NULL)=(evidence IS NULL))
);
CREATE UNIQUE INDEX IF NOT EXISTS factory_variant_one_active ON public.factory_variant_groups(org_id,project_id,objective) WHERE decided_at IS NULL;
CREATE INDEX IF NOT EXISTS factory_variant_recent ON public.factory_variant_groups(org_id,project_id,started_at DESC,id);
CREATE TABLE IF NOT EXISTS public.factory_variant_arms (
    org_id text NOT NULL, project_id text NOT NULL, group_id uuid NOT NULL,
    card_id uuid NOT NULL, work_item_id text NOT NULL, branch text NOT NULL, approach text NOT NULL,
    PRIMARY KEY (org_id,project_id,card_id),
    UNIQUE (org_id,project_id,work_item_id), UNIQUE (org_id,project_id,group_id,branch),
    UNIQUE (org_id,project_id,group_id,approach),
    FOREIGN KEY (org_id,project_id,group_id) REFERENCES public.factory_variant_groups(org_id,project_id,id)
);
CREATE OR REPLACE FUNCTION public.factory_variant_origin(tenant text, project text, card uuid, item text)
RETURNS text LANGUAGE sql STABLE SET search_path=pg_catalog AS $$
    SELECT coalesce((SELECT g.source_item FROM public.factory_variant_arms a JOIN public.factory_variant_groups g
        ON (g.org_id,g.project_id,g.id)=(a.org_id,a.project_id,a.group_id)
        WHERE a.org_id=tenant AND a.project_id=project AND a.card_id=card AND a.work_item_id=item),item)
$$;
CREATE OR REPLACE FUNCTION public.factory_variant_guard() RETURNS trigger LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE arm record;
BEGIN
    IF OLD.metadata ? 'variantGroup' OR NEW.metadata ? 'variantGroup' THEN
        SELECT a.group_id,a.work_item_id,a.approach,g.winner,g.decided_at,g.objective,g.key_result,g.expected_delta,g.hypothesis,g.contract_version,g.clause,
          g.evidence->>'head' AS head INTO arm FROM public.factory_variant_arms a JOIN public.factory_variant_groups g
          ON (g.org_id,g.project_id,g.id)=(a.org_id,a.project_id,a.group_id)
          WHERE a.org_id=OLD.org_id AND a.project_id=OLD.factory_project_id AND a.card_id=OLD.id;
        IF FOUND AND (NEW.work_item_id IS DISTINCT FROM arm.work_item_id OR NEW.id<>OLD.id OR NEW.org_id<>OLD.org_id
            OR NEW.factory_project_id<>OLD.factory_project_id OR NEW.metadata->>'startTier' IS DISTINCT FROM OLD.metadata->>'startTier'
            OR NEW.metadata->>'variantBranch' IS DISTINCT FROM OLD.metadata->>'variantBranch' OR
            NOT coalesce(NEW.metadata @> jsonb_build_object('variantGroup',arm.group_id,'approach',arm.approach,'objectiveId',arm.objective,
                'keyResultId',arm.key_result,'hypothesis',arm.hypothesis,'expectedDelta',arm.expected_delta,'contractVersion',arm.contract_version,
                'clause',arm.clause,'language','rust'),false) OR
            (NEW.metadata->>'variantWinnerHead') IS DISTINCT FROM (CASE WHEN arm.winner=OLD.id THEN arm.head END) OR
            (arm.decided_at IS NOT NULL AND arm.winner IS DISTINCT FROM OLD.id AND
              (NEW.stages IS DISTINCT FROM '["canceled"]'::jsonb OR NEW.metadata->>'closeReason' IS DISTINCT FROM 'canceled-by-design'))) THEN
            RAISE EXCEPTION 'variant contract or disposition changed' USING ERRCODE='23514';
        END IF;
    END IF;
    RETURN NEW;
END;
$$;
CREATE OR REPLACE TRIGGER factory_variant_guard BEFORE UPDATE ON public.factory_board_items
    FOR EACH ROW EXECUTE FUNCTION public.factory_variant_guard();
