DO $scope$
BEGIN
    IF to_regclass('public.scarlett_observability_events') IS NOT NULL THEN
        IF NOT EXISTS (
            SELECT 1 FROM pg_attribute
            WHERE attrelid = 'public.scarlett_observability_events'::regclass
              AND attname = 'project_id' AND NOT attisdropped
        ) THEN
            ALTER TABLE public.scarlett_observability_events ADD COLUMN project_id uuid;
        END IF;
        IF to_regclass('public.scarlett_observability_events_by_project') IS NULL THEN
            CREATE INDEX scarlett_observability_events_by_project
                ON public.scarlett_observability_events (project_id, kind, timestamp DESC, id DESC);
        END IF;
    END IF;
    IF to_regclass('public.scarlett_ai_spans') IS NOT NULL THEN
        IF NOT EXISTS (
            SELECT 1 FROM pg_attribute
            WHERE attrelid = 'public.scarlett_ai_spans'::regclass
              AND attname = 'project_id' AND NOT attisdropped
        ) THEN
            ALTER TABLE public.scarlett_ai_spans ADD COLUMN project_id uuid;
        END IF;
        IF to_regclass('public.scarlett_ai_spans_by_project') IS NULL THEN
            CREATE INDEX scarlett_ai_spans_by_project
                ON public.scarlett_ai_spans (project_id, (COALESCE("endedAt", "startedAt")) DESC);
        END IF;
    END IF;
END
$scope$;
