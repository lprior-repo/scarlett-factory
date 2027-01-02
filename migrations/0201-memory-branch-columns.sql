-- Adds the branch lineage columns required by the memory branch contract to
-- databases that already applied the original 0200-memory-branches.sql, and
-- backfills them from the metadata keys the first implementation wrote.
-- Idempotent; applied at every server startup by schema/fresh-schema.rs.
ALTER TABLE public.scarlett_threads
    ADD COLUMN IF NOT EXISTS "parentThreadId" text,
    ADD COLUMN IF NOT EXISTS "branchPointMessageId" text,
    ADD COLUMN IF NOT EXISTS "branchPointCreatedAt" timestamptz,
    ADD COLUMN IF NOT EXISTS "branchCreatedAt" timestamptz;

CREATE OR REPLACE FUNCTION pg_temp.scarlett_memory_branch_timestamp(value text)
RETURNS timestamptz LANGUAGE plpgsql IMMUTABLE STRICT
SET search_path = pg_catalog
AS $fn$
BEGIN
    RETURN value::timestamptz;
EXCEPTION WHEN data_exception THEN
    RETURN NULL;
END;
$fn$;

UPDATE public.scarlett_threads
SET "parentThreadId" = metadata->'__scarlett_thread_branch'->>'parentThreadId',
    "branchPointMessageId" = metadata->'__scarlett_thread_branch'->>'branchPointMessageId',
    "branchPointCreatedAt" = pg_temp.scarlett_memory_branch_timestamp(metadata->'__scarlett_thread_branch'->>'branchPointCreatedAt'),
    "branchCreatedAt" = pg_temp.scarlett_memory_branch_timestamp(metadata->'__scarlett_thread_branch'->>'branchCreatedAt')
WHERE metadata->'__scarlett_thread_branch' IS NOT NULL
  AND "parentThreadId" IS NULL;

CREATE INDEX IF NOT EXISTS scarlett_threads_parent_thread_id_idx
    ON public.scarlett_threads ("parentThreadId")
    WHERE "parentThreadId" IS NOT NULL;
