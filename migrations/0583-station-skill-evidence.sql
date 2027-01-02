CREATE TABLE IF NOT EXISTS public.factory_station_skill_versions (
    org_id text NOT NULL,
    project_id text NOT NULL,
    skill text NOT NULL,
    version integer GENERATED ALWAYS AS IDENTITY,
    digest text NOT NULL,
    instructions text NOT NULL CHECK (octet_length(instructions) BETWEEN 1 AND 65536),
    PRIMARY KEY (org_id,project_id,skill,digest),
    UNIQUE (org_id,project_id,skill,version)
);
CREATE TABLE IF NOT EXISTS public.factory_station_skill_active (
    org_id text NOT NULL,
    project_id text NOT NULL,
    skill text NOT NULL,
    digest text NOT NULL,
    PRIMARY KEY (org_id,project_id,skill),
    FOREIGN KEY (org_id,project_id,skill,digest) REFERENCES public.factory_station_skill_versions
);
CREATE TABLE IF NOT EXISTS public.factory_station_skill_kickoffs (
    org_id text NOT NULL,
    project_id text NOT NULL,
    kickoff_key text NOT NULL,
    skill text NOT NULL,
    digest text NOT NULL,
    PRIMARY KEY (org_id,project_id,kickoff_key),
    FOREIGN KEY (org_id,project_id,skill,digest) REFERENCES public.factory_station_skill_versions
);
CREATE TABLE IF NOT EXISTS public.factory_station_skill_attempts (
    org_id text NOT NULL,
    project_id text NOT NULL,
    run_id text NOT NULL,
    skill text NOT NULL,
    version integer NOT NULL,
    digest text NOT NULL,
    replay_input text CHECK (octet_length(replay_input) <= 65536),
    PRIMARY KEY (org_id,project_id,run_id),
    FOREIGN KEY (org_id,project_id,skill,digest) REFERENCES public.factory_station_skill_versions
);
CREATE TABLE IF NOT EXISTS public.factory_station_skill_replays (
    org_id text NOT NULL,
    project_id text NOT NULL,
    skill text NOT NULL,
    baseline_digest text NOT NULL,
    candidate_digest text NOT NULL,
    run_id text NOT NULL,
    before_passed boolean NOT NULL,
    after_passed boolean NOT NULL,
    PRIMARY KEY (org_id,project_id,skill,baseline_digest,candidate_digest,run_id),
    FOREIGN KEY (org_id,project_id,skill,candidate_digest) REFERENCES public.factory_station_skill_versions,
    FOREIGN KEY (org_id,project_id,run_id) REFERENCES public.factory_station_skill_attempts
);
CREATE INDEX IF NOT EXISTS factory_station_skill_attempt_cohort ON public.factory_station_skill_attempts (org_id,project_id,skill,digest,run_id);
ALTER TABLE public.factory_station_skill_attempts ADD COLUMN IF NOT EXISTS replay_input text;
ALTER TABLE public.factory_station_skill_active ADD COLUMN IF NOT EXISTS requested_digest text;
