ALTER TABLE public.scarlett_ai_spans ADD COLUMN IF NOT EXISTS "projectId" text;
CREATE INDEX IF NOT EXISTS scarlett_ai_spans_project_trace_span_idx
    ON public.scarlett_ai_spans ("projectId", "traceId", "spanId");
