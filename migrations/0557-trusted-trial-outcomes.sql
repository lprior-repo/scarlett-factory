ALTER TABLE public.factory_publication_receipts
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
