CREATE TABLE IF NOT EXISTS public.scarlett_api_workflow_versions (
    org text NOT NULL CHECK (octet_length(org) BETWEEN 1 AND 256),
    project_id uuid NOT NULL,
    workflow_version_id bytea NOT NULL CHECK (octet_length(workflow_version_id) = 32),
    entrypoint text NOT NULL CHECK (octet_length(entrypoint) BETWEEN 1 AND 240),
    workflow_name text NOT NULL CHECK (octet_length(workflow_name) BETWEEN 1 AND 512),
    workflow_slug text NOT NULL CHECK (octet_length(workflow_slug) BETWEEN 1 AND 512),
    canonical_bytes bytea NOT NULL CHECK (octet_length(canonical_bytes) BETWEEN 1 AND 2097152),
    dependencies jsonb NOT NULL CHECK (jsonb_typeof(dependencies) = 'object'),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (org, project_id, workflow_version_id)
);

CREATE INDEX IF NOT EXISTS scarlett_api_workflow_versions_page
    ON public.scarlett_api_workflow_versions
    (org, project_id, created_at DESC, workflow_version_id DESC);

CREATE INDEX IF NOT EXISTS scarlett_api_workflow_versions_workflow
    ON public.scarlett_api_workflow_versions
    (org, project_id, workflow_slug, created_at DESC, workflow_version_id DESC);

CREATE TABLE IF NOT EXISTS public.scarlett_api_run_definitions (
    org text NOT NULL,
    project_id uuid NOT NULL,
    run_id text NOT NULL,
    workflow_version_id bytea NOT NULL,
    workflow_name text NOT NULL,
    workflow_slug text NOT NULL,
    entrypoint text NOT NULL,
    source text NOT NULL,
    graph_name text NOT NULL,
    node_count bigint NOT NULL CHECK (node_count >= 0),
    edge_count bigint NOT NULL CHECK (edge_count >= 0),
    title text NOT NULL,
    goal text NOT NULL DEFAULT '',
    target jsonb NOT NULL,
    environment_id text NOT NULL,
    parent_id text,
    labels jsonb NOT NULL DEFAULT '{}'::jsonb,
    created_by jsonb NOT NULL DEFAULT '{"kind":"system","system_kind":"engine"}'::jsonb,
    created_at timestamptz NOT NULL DEFAULT now(),
    native_run_id uuid,
    started_at timestamptz,
    request_digest bytea,
    PRIMARY KEY (org, project_id, run_id),
    FOREIGN KEY (org, project_id, workflow_version_id)
        REFERENCES public.scarlett_api_workflow_versions(org, project_id, workflow_version_id) ON DELETE RESTRICT
);

ALTER TABLE public.scarlett_api_run_definitions
    ADD COLUMN IF NOT EXISTS created_by jsonb NOT NULL
    DEFAULT '{"kind":"system","system_kind":"engine"}'::jsonb;

ALTER TABLE public.scarlett_api_run_definitions
    ADD COLUMN IF NOT EXISTS native_run_id uuid;

ALTER TABLE public.scarlett_api_run_definitions
    ADD COLUMN IF NOT EXISTS started_at timestamptz;

ALTER TABLE public.scarlett_api_run_definitions
    ADD COLUMN IF NOT EXISTS request_digest bytea;

ALTER TABLE public.scarlett_api_run_definitions
    DROP CONSTRAINT IF EXISTS scarlett_api_run_definitions_request_digest_length;
ALTER TABLE public.scarlett_api_run_definitions
    ADD CONSTRAINT scarlett_api_run_definitions_request_digest_length
    CHECK (request_digest IS NULL OR octet_length(request_digest) = 32);

CREATE OR REPLACE FUNCTION public.scarlett_api_run_definition_ulid_uuid(value text)
RETURNS uuid
LANGUAGE plpgsql
IMMUTABLE
STRICT
AS $$
DECLARE
    decoded bytea = decode(repeat('00', 16), 'hex');
    alphabet constant text = '0123456789ABCDEFGHJKMNPQRSTVWXYZ';
    symbol integer;
    digit integer;
    bit integer;
    target integer;
BEGIN
    IF length(value) <> 26 THEN
        RAISE EXCEPTION 'invalid ULID';
    END IF;
    FOR symbol IN 0..25 LOOP
        digit := strpos(alphabet, upper(substr(value, symbol + 1, 1))) - 1;
        IF digit < 0 THEN
            RAISE EXCEPTION 'invalid ULID';
        END IF;
        FOR bit IN 0..4 LOOP
            target := symbol * 5 + bit - 2;
            IF target >= 0 AND (digit & (1 << (4 - bit))) <> 0 THEN
                decoded := set_byte(
                    decoded,
                    target / 8,
                    get_byte(decoded, target / 8) | (1 << (7 - target % 8))
                );
            END IF;
        END LOOP;
    END LOOP;
    RETURN encode(decoded, 'hex')::uuid;
END
$$;

DO $$
DECLARE
    malformed bigint;
BEGIN
    SELECT count(*) INTO malformed
    FROM public.scarlett_api_run_definitions d
    WHERE d.native_run_id IS NULL
      AND d.run_id !~* '^[0-7][0-9A-HJKMNP-TV-Z]{25}$';
    IF malformed > 0 THEN
        RAISE WARNING 'skipping % malformed API run definition id(s) during workflow-version backfill', malformed;
    END IF;
END
$$;

UPDATE public.scarlett_api_run_definitions d
SET native_run_id = n.run_id, started_at = n.created_at, request_digest = n.request_digest
FROM public.scarlett_api_runs n
WHERE n.org = d.org AND n.project_id = d.project_id::text
  AND d.native_run_id IS NULL
  AND CASE
      WHEN d.run_id ~* '^[0-7][0-9A-HJKMNP-TV-Z]{25}$'
      THEN public.scarlett_api_run_definition_ulid_uuid(d.run_id)
  END IS NOT NULL
  AND n.run_id = CASE
      WHEN d.run_id ~* '^[0-7][0-9A-HJKMNP-TV-Z]{25}$'
      THEN public.scarlett_api_run_definition_ulid_uuid(d.run_id)
  END;

DROP FUNCTION public.scarlett_api_run_definition_ulid_uuid(text);

CREATE INDEX IF NOT EXISTS scarlett_api_run_definitions_workflow
    ON public.scarlett_api_run_definitions(org, project_id, workflow_slug, created_at DESC, run_id DESC);

CREATE INDEX IF NOT EXISTS scarlett_api_run_definitions_parent
    ON public.scarlett_api_run_definitions(org, project_id, parent_id);

CREATE INDEX IF NOT EXISTS scarlett_api_run_definitions_native
    ON public.scarlett_api_run_definitions(org, project_id, native_run_id)
    WHERE native_run_id IS NOT NULL;

CREATE OR REPLACE FUNCTION public.reject_scarlett_api_workflow_version_mutation()
RETURNS trigger
LANGUAGE plpgsql
AS $$
BEGIN
    RAISE EXCEPTION 'workflow versions are immutable';
END
$$;

DROP TRIGGER IF EXISTS scarlett_api_workflow_versions_immutable
    ON public.scarlett_api_workflow_versions;
CREATE TRIGGER scarlett_api_workflow_versions_immutable
    BEFORE UPDATE OR DELETE ON public.scarlett_api_workflow_versions
    FOR EACH ROW EXECUTE FUNCTION public.reject_scarlett_api_workflow_version_mutation();
