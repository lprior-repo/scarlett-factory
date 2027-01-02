CREATE TABLE IF NOT EXISTS public.scarlett_api_run_changes (
    org text NOT NULL,
    project_id text NOT NULL,
    run_id uuid NOT NULL,
    base_commit text,
    base_state text NOT NULL DEFAULT 'pending'
        CHECK (base_state IN ('pending', 'captured', 'unavailable')),
    base_detail text,
    final_sha text,
    final_diff_hash text,
    final_state text NOT NULL DEFAULT 'pending'
        CHECK (final_state IN ('pending', 'captured', 'unavailable')),
    final_detail text,
    concluded_at timestamptz,
    final_truncated boolean NOT NULL DEFAULT false,
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (org, project_id, run_id),
    CONSTRAINT scarlett_api_run_changes_run_fk
        FOREIGN KEY (org, project_id, run_id)
        REFERENCES public.scarlett_api_runs (org, project_id, run_id) ON DELETE CASCADE,
    CHECK (base_commit IS NULL OR octet_length(base_commit) BETWEEN 4 AND 128),
    CHECK (final_sha IS NULL OR octet_length(final_sha) BETWEEN 4 AND 128),
    CHECK (final_diff_hash IS NULL OR final_diff_hash ~ '^[0-9a-f]{64}$'),
    CHECK (base_state <> 'captured' OR base_commit IS NOT NULL),
    CHECK (base_state <> 'unavailable' OR base_detail IS NOT NULL),
    CHECK (final_state <> 'captured'
        OR (final_sha IS NOT NULL AND final_diff_hash IS NOT NULL AND concluded_at IS NOT NULL)),
    CHECK (final_state <> 'unavailable' OR final_detail IS NOT NULL),
    CHECK (final_diff_hash IS NULL OR final_state = 'captured')
);

CREATE INDEX IF NOT EXISTS scarlett_api_run_changes_run
    ON public.scarlett_api_run_changes (run_id);

ALTER TABLE public.scarlett_api_run_changes
    ADD COLUMN IF NOT EXISTS final_truncated boolean NOT NULL DEFAULT false;

ALTER TABLE public.scarlett_api_blob_owners
    ADD COLUMN IF NOT EXISTS org text NOT NULL DEFAULT '',
    ADD COLUMN IF NOT EXISTS project_id text NOT NULL DEFAULT '';
ALTER TABLE public.scarlett_api_artifact_captures
    ADD COLUMN IF NOT EXISTS org text NOT NULL DEFAULT '',
    ADD COLUMN IF NOT EXISTS project_id text NOT NULL DEFAULT '';
ALTER TABLE public.scarlett_api_blob_captures
    ADD COLUMN IF NOT EXISTS org text NOT NULL DEFAULT '',
    ADD COLUMN IF NOT EXISTS project_id text NOT NULL DEFAULT '';
ALTER TABLE public.scarlett_api_artifact_objects
    ADD COLUMN IF NOT EXISTS org text NOT NULL DEFAULT '',
    ADD COLUMN IF NOT EXISTS project_id text NOT NULL DEFAULT '';
ALTER TABLE public.scarlett_api_artifact_deleted_runs
    ADD COLUMN IF NOT EXISTS org text NOT NULL DEFAULT '',
    ADD COLUMN IF NOT EXISTS project_id text NOT NULL DEFAULT '';

UPDATE public.scarlett_api_blob_owners o
SET org = r.org, project_id = r.project_id
FROM public.scarlett_api_runs r
WHERE r.run_id = o.run_id AND o.org = '';
UPDATE public.scarlett_api_artifact_captures c
SET org = r.org, project_id = r.project_id
FROM public.scarlett_api_runs r
WHERE r.run_id = c.run_id AND c.org = '';
UPDATE public.scarlett_api_blob_captures c
SET org = r.org, project_id = r.project_id
FROM public.scarlett_api_runs r
WHERE r.run_id = c.run_id AND c.org = '';
UPDATE public.scarlett_api_artifact_objects o
SET org = r.org, project_id = r.project_id
FROM public.scarlett_api_runs r
WHERE r.run_id = o.run_id AND o.org = '';
UPDATE public.scarlett_api_artifact_deleted_runs d
SET org = r.org, project_id = r.project_id
FROM public.scarlett_api_runs r
WHERE r.run_id = d.run_id AND d.org = '';

CREATE INDEX IF NOT EXISTS scarlett_api_blob_owners_scope
    ON public.scarlett_api_blob_owners (org, project_id, run_id, hash);
CREATE INDEX IF NOT EXISTS scarlett_api_artifact_captures_scope
    ON public.scarlett_api_artifact_captures (org, project_id, run_id, hash);
CREATE INDEX IF NOT EXISTS scarlett_api_blob_captures_scope
    ON public.scarlett_api_blob_captures (org, project_id, run_id);
CREATE INDEX IF NOT EXISTS scarlett_api_artifact_objects_scope
    ON public.scarlett_api_artifact_objects (org, project_id, run_id);
CREATE INDEX IF NOT EXISTS scarlett_api_artifact_deleted_scope
    ON public.scarlett_api_artifact_deleted_runs (org, project_id, run_id);
