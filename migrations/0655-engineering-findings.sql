CREATE TABLE IF NOT EXISTS public.engineering_finding_revisions (
    org_id text NOT NULL,
    project_id text NOT NULL,
    instance_key text NOT NULL,
    scope_id text NOT NULL,
    id uuid PRIMARY KEY,
    series uuid NOT NULL,
    version integer NOT NULL CHECK (version > 0),
    owner_id text NOT NULL CHECK (char_length(owner_id) BETWEEN 1 AND 256),
    created_by text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    state text NOT NULL CHECK (state IN ('observation','hypothesis','verified','vote')),
    summary text NOT NULL CHECK (char_length(summary) BETWEEN 1 AND 2048),
    source text NOT NULL CHECK (char_length(source) BETWEEN 1 AND 1024),
    revision text NOT NULL CHECK (char_length(revision) BETWEEN 1 AND 512),
    evidence text NOT NULL CHECK (char_length(evidence) BETWEEN 1 AND 4096),
    assumptions text NOT NULL CHECK (char_length(assumptions) BETWEEN 1 AND 2048),
    cost_micros bigint NOT NULL CHECK (cost_micros >= 0),
    invalidation text NOT NULL CHECK (char_length(invalidation) BETWEEN 1 AND 2048),
    disposition text CHECK (disposition IN ('stale','refuted')),
    ended_at timestamptz,
    ended_by text,
    reason text,
    cause uuid,
    CHECK ((disposition IS NULL AND ended_at IS NULL AND ended_by IS NULL AND reason IS NULL AND cause IS NULL)
        OR (disposition IS NOT NULL AND ended_at >= created_at AND ended_at IS NOT NULL AND ended_by IS NOT NULL AND reason IS NOT NULL AND cause IS NOT NULL)),
    UNIQUE (org_id, project_id, instance_key, scope_id, id),
    UNIQUE (series, version),
    FOREIGN KEY (org_id, project_id, instance_key, scope_id, cause)
        REFERENCES public.engineering_finding_revisions(org_id, project_id, instance_key, scope_id, id)
);
CREATE UNIQUE INDEX IF NOT EXISTS engineering_one_live_revision ON public.engineering_finding_revisions (series) WHERE ended_at IS NULL;
CREATE INDEX IF NOT EXISTS engineering_log ON public.engineering_finding_revisions (org_id, project_id, instance_key, scope_id, created_at DESC, id);
