ALTER TABLE public.scarlett_remote_sandboxes
    ADD COLUMN IF NOT EXISTS id uuid;
ALTER TABLE public.scarlett_remote_sandboxes
    ADD COLUMN IF NOT EXISTS machine text;
ALTER TABLE public.scarlett_remote_sandboxes
    ADD COLUMN IF NOT EXISTS environment jsonb;
ALTER TABLE public.scarlett_remote_sandboxes
    ADD COLUMN IF NOT EXISTS state text;
ALTER TABLE public.scarlett_remote_sandboxes
    ADD COLUMN IF NOT EXISTS provisioning_claimed_at timestamptz;
ALTER TABLE public.scarlett_remote_sandboxes
    ADD COLUMN IF NOT EXISTS provisioning_token uuid;

UPDATE public.scarlett_remote_sandboxes SET id = gen_random_uuid() WHERE id IS NULL;
UPDATE public.scarlett_remote_sandboxes
SET state = CASE
    WHEN native_id IS NOT NULL AND working_directory IS NOT NULL THEN 'ready'
    ELSE 'creating'
END
WHERE state IS NULL;

UPDATE public.scarlett_remote_sandboxes s
SET delete_requested_at = COALESCE(s.delete_requested_at, now()),
    next_attempt_at = COALESCE(s.next_attempt_at, now())
WHERE s.deleted_at IS NULL
  AND s.delete_requested_at IS NULL
  AND EXISTS (
    SELECT 1
    FROM public.scarlett_remote_sandboxes o
    WHERE o.org_id = s.org_id
      AND o.project_id = s.project_id
      AND o.run_id = s.run_id
      AND o.deleted_at IS NULL
      AND o.delete_requested_at IS NULL
      AND o.state = 'ready'
      AND s.state = 'creating'
  );

WITH active AS (
    SELECT id,
           row_number() OVER (
               PARTITION BY org_id, project_id, run_id
               ORDER BY created_at, id
           ) AS position
    FROM public.scarlett_remote_sandboxes
    WHERE deleted_at IS NULL
      AND delete_requested_at IS NULL
)
UPDATE public.scarlett_remote_sandboxes s
SET delete_requested_at = now(),
    next_attempt_at = COALESCE(s.next_attempt_at, now())
FROM active
WHERE s.id = active.id
  AND active.position > 1
  AND s.deleted_at IS NULL
  AND s.delete_requested_at IS NULL;

ALTER TABLE public.scarlett_remote_sandboxes ALTER COLUMN working_directory DROP NOT NULL;
ALTER TABLE public.scarlett_remote_sandboxes ALTER COLUMN id SET DEFAULT gen_random_uuid();
ALTER TABLE public.scarlett_remote_sandboxes ALTER COLUMN id SET NOT NULL;
ALTER TABLE public.scarlett_remote_sandboxes ALTER COLUMN state SET DEFAULT 'ready';
ALTER TABLE public.scarlett_remote_sandboxes ALTER COLUMN state SET NOT NULL;

DO $migration$
DECLARE
    stale text;
BEGIN
    SELECT c.conname INTO stale
    FROM pg_constraint c
    JOIN pg_class t ON t.oid = c.conrelid
    JOIN pg_namespace n ON n.oid = t.relnamespace
    WHERE n.nspname = 'public'
      AND t.relname = 'scarlett_remote_sandboxes'
      AND c.contype = 'p'
      AND c.conkey <> ARRAY[
          (SELECT a.attnum FROM pg_attribute a
           WHERE a.attrelid = t.oid AND a.attname = 'id')
      ]::smallint[]
    LIMIT 1;
    IF stale IS NOT NULL THEN
        EXECUTE format(
            'ALTER TABLE public.scarlett_remote_sandboxes DROP CONSTRAINT %I',
            stale
        );
    END IF;
    IF NOT EXISTS (
        SELECT 1
        FROM pg_constraint c
        JOIN pg_class t ON t.oid = c.conrelid
        JOIN pg_namespace n ON n.oid = t.relnamespace
        WHERE n.nspname = 'public'
          AND t.relname = 'scarlett_remote_sandboxes'
          AND c.contype = 'p'
    ) THEN
        ALTER TABLE public.scarlett_remote_sandboxes
            ADD CONSTRAINT scarlett_remote_sandboxes_pkey PRIMARY KEY (id);
    END IF;
END
$migration$;

ALTER TABLE public.scarlett_remote_sandboxes ALTER COLUMN native_id DROP NOT NULL;

DO $migration$
BEGIN
    IF NOT EXISTS (
        SELECT 1
        FROM pg_constraint c
        JOIN pg_class t ON t.oid = c.conrelid
        JOIN pg_namespace n ON n.oid = t.relnamespace
        WHERE n.nspname = 'public'
          AND t.relname = 'scarlett_remote_sandboxes'
          AND c.conname = 'scarlett_remote_sandboxes_provisioning_shape'
    ) THEN
        ALTER TABLE public.scarlett_remote_sandboxes
            ADD CONSTRAINT scarlett_remote_sandboxes_provisioning_shape CHECK (
                (state = 'creating' AND native_id IS NULL AND working_directory IS NULL)
                OR (state = 'ready' AND native_id IS NOT NULL AND working_directory IS NOT NULL)
            );
    END IF;
END
$migration$;

DROP INDEX IF EXISTS public.scarlett_remote_sandboxes_run;

CREATE UNIQUE INDEX IF NOT EXISTS scarlett_remote_sandboxes_active_run
    ON public.scarlett_remote_sandboxes (org_id, project_id, run_id)
    WHERE deleted_at IS NULL AND delete_requested_at IS NULL;

CREATE INDEX IF NOT EXISTS scarlett_remote_sandboxes_run
    ON public.scarlett_remote_sandboxes (org_id, project_id, run_id)
    WHERE deleted_at IS NULL AND delete_requested_at IS NULL AND state = 'ready';

CREATE INDEX IF NOT EXISTS scarlett_remote_sandboxes_cleanup
    ON public.scarlett_remote_sandboxes (next_attempt_at, created_at)
    WHERE deleted_at IS NULL AND delete_requested_at IS NOT NULL;

CREATE INDEX IF NOT EXISTS scarlett_remote_sandboxes_provisioning_lease
    ON public.scarlett_remote_sandboxes (provisioning_claimed_at)
    WHERE state = 'creating' AND deleted_at IS NULL;
