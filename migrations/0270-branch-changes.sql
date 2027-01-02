CREATE TABLE IF NOT EXISTS public.scarlett_branch_changes_schema (
    version      integer PRIMARY KEY,
    installed_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS public.scarlett_branch_changes (
    xact_id   xid8   NOT NULL DEFAULT pg_current_xact_id(),
    cursor_id bigint GENERATED ALWAYS AS IDENTITY,
    trace_id  text   NOT NULL,
    span_id   text   NOT NULL,
    PRIMARY KEY (xact_id, cursor_id)
);

CREATE INDEX IF NOT EXISTS scarlett_branch_changes_trace_xact_cursor_idx
    ON public.scarlett_branch_changes (trace_id, xact_id, cursor_id);

CREATE INDEX IF NOT EXISTS scarlett_branch_changes_branch_xact_cursor_idx
    ON public.scarlett_branch_changes (trace_id, span_id, xact_id, cursor_id);

CREATE OR REPLACE FUNCTION public.scarlett_branch_changes_audit() RETURNS trigger
    LANGUAGE plpgsql
    SET search_path = pg_catalog
    AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        INSERT INTO public.scarlett_branch_changes (trace_id, span_id)
        VALUES (OLD."traceId", OLD."spanId");
        RETURN OLD;
    END IF;

    INSERT INTO public.scarlett_branch_changes (trace_id, span_id)
    VALUES (NEW."traceId", NEW."spanId");

    IF TG_OP = 'UPDATE' THEN
        IF OLD."traceId" IS DISTINCT FROM NEW."traceId"
           OR OLD."spanId" IS DISTINCT FROM NEW."spanId" THEN
            INSERT INTO public.scarlett_branch_changes (trace_id, span_id)
            VALUES (OLD."traceId", OLD."spanId");
        END IF;
    END IF;

    RETURN NEW;
END;
$$;

DROP TRIGGER IF EXISTS scarlett_branch_changes_audit ON public.scarlett_ai_spans;
CREATE TRIGGER scarlett_branch_changes_audit
    AFTER INSERT OR UPDATE OR DELETE ON public.scarlett_ai_spans
    FOR EACH ROW EXECUTE FUNCTION public.scarlett_branch_changes_audit();

WITH seeded AS (
    INSERT INTO public.scarlett_branch_changes_schema (version)
    VALUES (1)
    ON CONFLICT (version) DO NOTHING
    RETURNING version
)
INSERT INTO public.scarlett_branch_changes (trace_id, span_id)
SELECT s."traceId", s."spanId"
FROM public.scarlett_ai_spans s
WHERE EXISTS (SELECT 1 FROM seeded)
ORDER BY s."startedAt", s."traceId", s."spanId";

INSERT INTO public.scarlett_branch_changes_schema (version) VALUES (1)
ON CONFLICT (version) DO NOTHING;
