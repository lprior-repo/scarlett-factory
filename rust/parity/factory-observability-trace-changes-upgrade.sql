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
        IF OLD."parentSpanId" IS NULL THEN
            INSERT INTO public.scarlett_span_changes (trace_id, span_id, removed)
            VALUES (OLD."traceId", OLD."spanId", true);
        END IF;
        RETURN OLD;
    END IF;
    IF NEW."parentSpanId" IS NULL THEN
        INSERT INTO public.scarlett_span_changes (trace_id, span_id)
        VALUES (NEW."traceId", NEW."spanId");
    END IF;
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
DROP TRIGGER IF EXISTS scarlett_span_changes_root_audit ON public.mastra_ai_spans;
CREATE TRIGGER scarlett_span_changes_root_audit
    AFTER INSERT OR UPDATE OR DELETE ON public.mastra_ai_spans
    FOR EACH ROW EXECUTE FUNCTION public.scarlett_span_changes_audit();
INSERT INTO public.scarlett_span_changes_schema (version) VALUES (2)
ON CONFLICT (version) DO NOTHING;
