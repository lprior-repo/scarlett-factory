ALTER TABLE public.factory_publication_receipts
    ADD COLUMN IF NOT EXISTS verifier_enrollment uuid,
    ADD COLUMN IF NOT EXISTS trial_origin text,
    ADD COLUMN IF NOT EXISTS trial_started_at timestamptz,
    ADD COLUMN IF NOT EXISTS trial_item text,
    ADD COLUMN IF NOT EXISTS trial_verification jsonb;

CREATE TABLE IF NOT EXISTS public.factory_trial_manifests (
    org_id text NOT NULL,
    trial_id text NOT NULL,
    observation_start timestamptz NOT NULL,
    observation_end timestamptz NOT NULL,
    frozen_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    manifest jsonb NOT NULL CHECK (pg_column_size(manifest) <= 1048576),
    PRIMARY KEY (org_id, trial_id),
    CHECK (frozen_at < observation_start AND observation_start < observation_end)
);

CREATE TABLE IF NOT EXISTS public.factory_trial_acceptances (
    org_id text NOT NULL,
    trial_id text NOT NULL,
    recorded_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    evidence jsonb NOT NULL CHECK (pg_column_size(evidence) <= 8388608),
    PRIMARY KEY (org_id, trial_id),
    FOREIGN KEY (org_id, trial_id) REFERENCES public.factory_trial_manifests (org_id, trial_id)
);

CREATE TABLE IF NOT EXISTS public.factory_trial_accepted_integrations (
    org_id text NOT NULL,
    trial_id text NOT NULL,
    project_id text NOT NULL,
    work_item_id text NOT NULL,
    run_id text NOT NULL,
    commit_sha text NOT NULL,
    effect_id text NOT NULL,
    cost_pending_start_id uuid NOT NULL,
    integrated_at timestamptz NOT NULL,
    PRIMARY KEY (org_id, trial_id, project_id, work_item_id),
    FOREIGN KEY (org_id, trial_id) REFERENCES public.factory_trial_acceptances (org_id, trial_id)
);

CREATE INDEX IF NOT EXISTS factory_trial_integrations_run_idx
    ON public.factory_trial_accepted_integrations (org_id, project_id, run_id);

CREATE OR REPLACE VIEW public.factory_trial_goal_integrations AS
SELECT i.org_id, i.trial_id, i.project_id, g.objective_id, g.key_result_id,
       i.work_item_id, i.run_id, i.commit_sha, i.effect_id, i.cost_pending_start_id, i.integrated_at
  FROM public.factory_trial_accepted_integrations i
  JOIN public.factory_accepted_goal_runs g
    ON g.org_id=i.org_id AND g.project_id=i.project_id AND g.run_id=i.run_id;
CREATE OR REPLACE FUNCTION public.factory_trial_immutable()
RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog AS $$
BEGIN
    RAISE EXCEPTION 'trial records are immutable' USING ERRCODE = '23514';
END;
$$;

CREATE OR REPLACE TRIGGER factory_trial_manifest_immutable
    BEFORE UPDATE OR DELETE OR TRUNCATE ON public.factory_trial_manifests
    FOR EACH STATEMENT EXECUTE FUNCTION public.factory_trial_immutable();

CREATE OR REPLACE TRIGGER factory_trial_acceptance_immutable
    BEFORE UPDATE OR DELETE OR TRUNCATE ON public.factory_trial_acceptances
    FOR EACH STATEMENT EXECUTE FUNCTION public.factory_trial_immutable();

CREATE OR REPLACE TRIGGER factory_trial_integration_immutable
    BEFORE UPDATE OR DELETE OR TRUNCATE ON public.factory_trial_accepted_integrations
    FOR EACH STATEMENT EXECUTE FUNCTION public.factory_trial_immutable();

CREATE OR REPLACE FUNCTION public.factory_trial_seal_origin()
RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog AS $$
BEGIN
    IF TG_OP = 'UPDATE' AND OLD.trial_verification IS NOT NULL THEN
        IF NEW.trial_verification IS DISTINCT FROM OLD.trial_verification THEN
            RAISE EXCEPTION 'sealed verification cannot change' USING ERRCODE = '23514';
        END IF;
        NEW.trial_origin := OLD.trial_origin;
        NEW.trial_started_at := OLD.trial_started_at;
        NEW.trial_item := OLD.trial_item;
        RETURN NEW;
    END IF;
    IF NEW.trial_verification IS NULL OR NEW.protected_effect_id IS NULL THEN
        NEW.trial_origin := NULL;
        NEW.trial_started_at := NULL;
        NEW.trial_item := NULL;
        RETURN NEW;
    END IF;
    SELECT CASE WHEN ((o.started_by NOT IN ('','factory-rule-dispatcher','factory','system','automation','factory-tool-result-rule')
           AND o.started_by !~ '^(agent:|github:|factory-project:)') OR EXISTS (
             SELECT 1 FROM public.factory_manual_run_consents c
              WHERE c.org_id=p.org_id AND c.factory_project_id=p.factory_project_id
                AND c.consumed_pending_start_id=p.id AND c.consumed_at IS NOT NULL
       )) THEN 'manual'
                WHEN (o.started_by='factory-rule-dispatcher' AND EXISTS (
             SELECT 1 FROM public.factory_deferred_decisions d
              WHERE d.org_id=p.org_id AND d.factory_project_id=p.factory_project_id
                AND d.work_item_id=o.work_item_id AND d.approved_by IS NULL
                AND p.kickoff_key='decision:'||d.id::text||':'||d.delivery_generation::text
       )) THEN 'autonomous'
                ELSE 'unknown' END,
           to_timestamp(o.started_at::double precision/1000),o.work_item_id
      INTO NEW.trial_origin,NEW.trial_started_at,NEW.trial_item
      FROM public.factory_open_runs o JOIN public.factory_pending_starts p
        ON p.id=NEW.pending_start_id AND p.binding_id=o.binding_id AND p.org_id=o.org_id
       AND p.factory_project_id=o.factory_project_id
     WHERE o.kickoff_id=NEW.run_id AND o.binding_id=NEW.binding_id AND o.owner_id=NEW.lease_owner
       AND o.org_id=NEW.org_id AND o.factory_project_id=NEW.factory_project_id;
    RETURN NEW;
END;
$$;

CREATE OR REPLACE TRIGGER factory_trial_seal_origin
    BEFORE INSERT OR UPDATE ON public.factory_publication_receipts
    FOR EACH ROW EXECUTE FUNCTION public.factory_trial_seal_origin();
