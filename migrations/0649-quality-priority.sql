CREATE TABLE IF NOT EXISTS public.factory_quality_priority_claims (
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    decision_id uuid NOT NULL,
    generation bigint NOT NULL,
    priority_class text NOT NULL CHECK (priority_class IN ('verify_merge','planned','speculative')),
    queued_at timestamptz NOT NULL,
    claimed_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    preempted_at timestamptz,
    PRIMARY KEY (org_id,factory_project_id,decision_id,generation)
);
CREATE INDEX IF NOT EXISTS factory_quality_priority_claims_daily ON public.factory_quality_priority_claims
    (org_id,factory_project_id,claimed_at DESC);
CREATE OR REPLACE FUNCTION public.factory_quality_priority_record() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.status='leased' AND (TG_OP='INSERT' OR OLD.claim_generation IS DISTINCT FROM NEW.claim_generation) THEN
        INSERT INTO public.factory_quality_priority_claims
            (org_id,factory_project_id,decision_id,generation,priority_class,queued_at)
        VALUES (NEW.org_id,NEW.factory_project_id,NEW.id,NEW.claim_generation,
            CASE WHEN NEW.decision->>'priorityClass'='speculative' THEN 'speculative'
                 WHEN NEW.decision->>'priorityClass'='verify_merge' OR NEW.decision->>'role' IN ('verify','merge','review') THEN 'verify_merge'
                 ELSE 'planned' END, NEW.available_at)
        ON CONFLICT DO NOTHING;
    END IF;
    IF NEW.status IN ('pending','retry') AND NEW.available_at<=clock_timestamp()
        AND NEW.decision->>'priorityClass' IS DISTINCT FROM 'speculative' THEN
        WITH yielded AS (
            UPDATE public.factory_deferred_decisions SET status='retry',lease_owner=NULL,lease_expires_at=NULL,
                available_at=clock_timestamp(),updated_at=clock_timestamp()
             WHERE org_id=NEW.org_id AND factory_project_id=NEW.factory_project_id AND status='leased'
               AND decision->>'priorityClass'='speculative' AND lease_expires_at>clock_timestamp()
            RETURNING id,claim_generation
        ) UPDATE public.factory_quality_priority_claims q SET preempted_at=clock_timestamp()
            FROM yielded y WHERE q.org_id=NEW.org_id AND q.factory_project_id=NEW.factory_project_id
              AND q.decision_id=y.id AND q.generation=y.claim_generation;
    END IF;
    RETURN NEW;
END $$;
DO $$ BEGIN
    IF to_regclass('public.factory_deferred_decisions') IS NOT NULL THEN
        CREATE OR REPLACE TRIGGER factory_quality_priority_record
            AFTER INSERT OR UPDATE OF status,available_at,lease_owner ON public.factory_deferred_decisions
            FOR EACH ROW EXECUTE FUNCTION public.factory_quality_priority_record();
    END IF;
END $$;
