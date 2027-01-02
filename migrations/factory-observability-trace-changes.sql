-- scarlett_span_changes: transactional root-change outbox on public.scarlett_ai_spans.
-- Versioned, idempotent migration. Execute inside one transaction that already
-- holds ACCESS EXCLUSIVE on public.scarlett_ai_spans (see
-- observability/observability-trace-changes.rs install). Seeds current roots once;
-- reruns never re-seed because the version marker gates the backfill.

CREATE TABLE IF NOT EXISTS public.scarlett_span_changes_schema (
    version      integer PRIMARY KEY,
    installed_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS public.scarlett_span_changes (
    xact_id   xid8   NOT NULL DEFAULT pg_current_xact_id(),
    cursor_id bigint GENERATED ALWAYS AS IDENTITY,
    trace_id  text   NOT NULL,
    span_id   text   NOT NULL,
    PRIMARY KEY (xact_id, cursor_id)
);

-- Ordered tuple scan for the pinned cursor rule:
-- WHERE (xact_id, cursor_id) > (last_xid, last_cursor) AND xact_id < horizon
-- ORDER BY xact_id, cursor_id is served directly by the PK btree.
-- V2 preserves existing cursor identity and classifies only new removals;
-- historical removals cannot be mistaken for live roots because the reader
-- always joins the live span relation.
ALTER TABLE public.scarlett_span_changes ADD COLUMN IF NOT EXISTS removed boolean NOT NULL DEFAULT false;
DROP INDEX IF EXISTS public.scarlett_span_changes_trace_xact_cursor_idx;
CREATE INDEX IF NOT EXISTS scarlett_span_changes_trace_cursor_idx
    ON public.scarlett_span_changes (trace_id, cursor_id DESC);

CREATE INDEX IF NOT EXISTS scarlett_span_changes_span_cursor_idx
    ON public.scarlett_span_changes (trace_id, span_id, cursor_id DESC);

CREATE OR REPLACE FUNCTION public.scarlett_span_changes_audit() RETURNS trigger
    LANGUAGE plpgsql
    SET search_path = pg_catalog
    AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        -- Root removed: emit the OLD root key. Child-only deletes emit nothing.
        IF OLD."parentSpanId" IS NULL THEN
            INSERT INTO public.scarlett_span_changes (trace_id, span_id, removed)
            VALUES (OLD."traceId", OLD."spanId", true);
        END IF;
        RETURN OLD;
    END IF;

    -- Live root after the write: emit the NEW key. Covers plain inserts,
    -- child-to-root promotion, and root rekeys (NEW is logged once here).
    IF NEW."parentSpanId" IS NULL THEN
        INSERT INTO public.scarlett_span_changes (trace_id, span_id)
        VALUES (NEW."traceId", NEW."spanId");
    END IF;

    -- Root lost by this update: demotion (root -> child) or rekey (root key
    -- changed). Same-key root updates (e.g. guarded end updates) emit only NEW.
    IF TG_OP = 'UPDATE' THEN
        IF OLD."parentSpanId" IS NULL
           AND (NEW."parentSpanId" IS NOT NULL
                OR OLD."traceId" IS DISTINCT FROM NEW."traceId"
                OR OLD."spanId" IS DISTINCT FROM NEW."spanId") THEN
            INSERT INTO public.scarlett_span_changes (trace_id, span_id, removed)
            VALUES (OLD."traceId", OLD."spanId", true);
        END IF;
    END IF;

    RETURN NEW;
END;
$$;

DROP TRIGGER IF EXISTS scarlett_span_changes_root_audit ON public.scarlett_ai_spans;
CREATE TRIGGER scarlett_span_changes_root_audit
    AFTER INSERT OR UPDATE OR DELETE ON public.scarlett_ai_spans
    FOR EACH ROW EXECUTE FUNCTION public.scarlett_span_changes_audit();

-- Deterministic backfill of current roots, exactly once: the version marker
-- INSERT ... ON CONFLICT gates the seed, so reruns insert nothing. Order is
-- startedAt, traceId, spanId ascending; identity cursor_id follows that order.
WITH seeded AS (
    INSERT INTO public.scarlett_span_changes_schema (version)
    VALUES (1)
    ON CONFLICT (version) DO NOTHING
    RETURNING version
)
INSERT INTO public.scarlett_span_changes (trace_id, span_id)
SELECT s."traceId", s."spanId"
FROM public.scarlett_ai_spans s
WHERE s."parentSpanId" IS NULL
  AND EXISTS (SELECT 1 FROM seeded)
ORDER BY s."startedAt", s."traceId", s."spanId";

INSERT INTO public.scarlett_span_changes_schema (version) VALUES (2)
ON CONFLICT (version) DO NOTHING;