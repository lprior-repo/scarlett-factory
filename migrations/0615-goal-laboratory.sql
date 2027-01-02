CREATE TABLE IF NOT EXISTS public.factory_studies (
    org_id text NOT NULL, project_id text NOT NULL, id uuid NOT NULL,
    registered_by text NOT NULL, registered_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    protocol jsonb NOT NULL CHECK (jsonb_typeof(protocol)='object' AND pg_column_size(protocol)<=32768),
    PRIMARY KEY (org_id,project_id,id)
);
CREATE INDEX IF NOT EXISTS factory_studies_recent ON public.factory_studies (org_id,project_id,registered_at DESC,id);
CREATE TABLE IF NOT EXISTS public.factory_study_events (
    org_id text NOT NULL, project_id text NOT NULL, study_id uuid NOT NULL,
    ordinal integer NOT NULL CHECK (ordinal BETWEEN 0 AND 1024),
    recorded_by text NOT NULL, recorded_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    event jsonb NOT NULL CHECK (jsonb_typeof(event)='object' AND pg_column_size(event)<=8192),
    PRIMARY KEY (org_id,project_id,study_id,ordinal),
    FOREIGN KEY (org_id,project_id,study_id) REFERENCES public.factory_studies (org_id,project_id,id)
);
CREATE TABLE IF NOT EXISTS public.factory_study_cases (
    org_id text NOT NULL, project_id text NOT NULL, case_key text NOT NULL,
    purpose text NOT NULL CHECK (purpose IN ('tuning','protected')),
    PRIMARY KEY (org_id,project_id,case_key)
);
CREATE TABLE IF NOT EXISTS public.factory_study_replays (
    org_id text NOT NULL, project_id text NOT NULL, study_id uuid NOT NULL,
    work_item_id text NOT NULL, version integer NOT NULL, commit_sha text NOT NULL,
    contract jsonb NOT NULL, verification_run text NOT NULL,
    PRIMARY KEY (org_id,project_id,study_id,work_item_id),
    FOREIGN KEY (org_id,project_id,study_id) REFERENCES public.factory_studies (org_id,project_id,id)
);
CREATE OR REPLACE TRIGGER factory_study_frozen BEFORE UPDATE OR DELETE OR TRUNCATE ON public.factory_studies
    FOR EACH STATEMENT EXECUTE FUNCTION public.factory_trial_immutable();
CREATE OR REPLACE TRIGGER factory_study_history_frozen BEFORE UPDATE OR DELETE OR TRUNCATE ON public.factory_study_events
    FOR EACH STATEMENT EXECUTE FUNCTION public.factory_trial_immutable();
CREATE OR REPLACE TRIGGER factory_study_replay_frozen BEFORE UPDATE OR DELETE OR TRUNCATE ON public.factory_study_replays
    FOR EACH STATEMENT EXECUTE FUNCTION public.factory_trial_immutable();
CREATE OR REPLACE TRIGGER factory_study_cases_frozen BEFORE UPDATE OR DELETE OR TRUNCATE ON public.factory_study_cases
    FOR EACH STATEMENT EXECUTE FUNCTION public.factory_trial_immutable();
