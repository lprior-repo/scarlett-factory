DO $scope$
BEGIN
    IF to_regclass('public.scarlett_ai_spans') IS NOT NULL THEN
        DROP TABLE IF EXISTS pg_temp.scarlett_observability_project_links;
        CREATE TEMP TABLE scarlett_observability_project_links (
            trace_id text NOT NULL,
            span_id text NOT NULL,
            organization_id text NOT NULL,
            project_id uuid NOT NULL
        ) ON COMMIT DROP;
        IF to_regclass('public.scarlett_threads') IS NOT NULL THEN
            INSERT INTO scarlett_observability_project_links
            SELECT DISTINCT s."traceId", s."spanId", COALESCE(s."organizationId", 'local'), t.project_id
            FROM public.scarlett_ai_spans s
            JOIN public.scarlett_threads t
              ON t.id = s."threadId"
             AND t.org_id IS NOT DISTINCT FROM COALESCE(s."organizationId", 'local')
            WHERE s.project_id IS NULL AND t.project_id IS NOT NULL;
        END IF;
        IF to_regclass('public.factory_open_runs') IS NOT NULL THEN
            INSERT INTO scarlett_observability_project_links
            SELECT DISTINCT s."traceId", s."spanId", COALESCE(s."organizationId", 'local'), r.factory_project_id::uuid
            FROM public.scarlett_ai_spans s
            JOIN public.factory_open_runs r
              ON r.kickoff_id = s."runId"
             AND r.org_id IS NOT DISTINCT FROM COALESCE(s."organizationId", 'local')
            WHERE s.project_id IS NULL
              AND r.factory_project_id ~* '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$';
        END IF;
        IF to_regclass('public.scarlett_api_runs') IS NOT NULL THEN
            INSERT INTO scarlett_observability_project_links
            SELECT DISTINCT s."traceId", s."spanId", COALESCE(s."organizationId", 'local'), r.project_id::uuid
            FROM public.scarlett_ai_spans s
             JOIN public.scarlett_api_runs r
              ON r.run_id::text = s."runId"
             AND r.org IS NOT DISTINCT FROM COALESCE(s."organizationId", 'local')
            WHERE s.project_id IS NULL
              AND r.project_id ~* '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$';
        END IF;
        IF to_regclass('public.scarlett_scorers') IS NOT NULL THEN
            INSERT INTO scarlett_observability_project_links
            SELECT DISTINCT s."traceId", s."spanId", COALESCE(s."organizationId", 'local'), sc."projectId"::uuid
            FROM public.scarlett_ai_spans s
            JOIN public.scarlett_scorers sc
              ON sc."traceId" = s."traceId"
             AND sc."spanId" = s."spanId"
             AND sc."organizationId" IS NOT DISTINCT FROM COALESCE(s."organizationId", 'local')
            WHERE s.project_id IS NULL
              AND sc."projectId" ~* '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$';
        END IF;
        WITH proven AS (
            SELECT trace_id, span_id, organization_id, MIN(project_id) AS project_id
            FROM scarlett_observability_project_links
            GROUP BY trace_id, span_id, organization_id
            HAVING COUNT(DISTINCT project_id) = 1
        )
        UPDATE public.scarlett_ai_spans s
        SET project_id = proven.project_id
        FROM proven
        WHERE proven.trace_id = s."traceId"
          AND proven.span_id = s."spanId"
          AND proven.organization_id = COALESCE(s."organizationId", 'local')
          AND s.project_id IS NULL;
        IF to_regclass('public.factory_projects') IS NOT NULL THEN
            UPDATE public.scarlett_ai_spans s
            SET project_id = proven.project_id
            FROM (
                SELECT s2."traceId" AS trace_id,
                       COALESCE(s2."organizationId", 'local') AS organization_id,
                       MIN(s2.project_id) AS project_id
                FROM public.scarlett_ai_spans s2
                WHERE s2.project_id IS NOT NULL
                GROUP BY s2."traceId", COALESCE(s2."organizationId", 'local')
                HAVING COUNT(DISTINCT s2.project_id) = 1
            ) proven
            WHERE proven.trace_id = s."traceId"
              AND proven.organization_id = COALESCE(s."organizationId", 'local')
              AND s.project_id IS NULL;
            UPDATE public.scarlett_ai_spans s
            SET project_id = (
                SELECT p.id FROM public.factory_projects p
                WHERE p.org_id = COALESCE(s."organizationId", 'local')
            )
            WHERE s.project_id IS NULL
              AND (SELECT COUNT(*) FROM public.factory_projects p
                   WHERE p.org_id = COALESCE(s."organizationId", 'local')) = 1;
        END IF;
    END IF;
    IF to_regclass('public.scarlett_observability_events') IS NOT NULL THEN
        DROP TABLE IF EXISTS pg_temp.scarlett_observability_event_links;
        CREATE TEMP TABLE scarlett_observability_event_links (
            kind text NOT NULL,
            id text NOT NULL,
            organization_id text NOT NULL,
            project_id uuid NOT NULL
        ) ON COMMIT DROP;
        IF to_regclass('public.scarlett_ai_spans') IS NOT NULL THEN
            INSERT INTO scarlett_observability_event_links
            SELECT DISTINCT e.kind, e.id, COALESCE(e.payload->>'organizationId', 'local'), s.project_id
            FROM public.scarlett_observability_events e
            JOIN public.scarlett_ai_spans s
              ON s."traceId" = e.payload->>'traceId'
             AND s."spanId" = e.payload->>'spanId'
             AND COALESCE(s."organizationId", 'local') = COALESCE(e.payload->>'organizationId', 'local')
            WHERE e.project_id IS NULL AND s.project_id IS NOT NULL;
        END IF;
        WITH proven AS (
            SELECT kind, id, organization_id, MIN(project_id) AS project_id
            FROM scarlett_observability_event_links
            GROUP BY kind, id, organization_id
            HAVING COUNT(DISTINCT project_id) = 1
        )
        UPDATE public.scarlett_observability_events e
        SET project_id = proven.project_id
        FROM proven
        WHERE proven.kind = e.kind AND proven.id = e.id
          AND proven.organization_id = COALESCE(e.payload->>'organizationId', 'local')
          AND e.project_id IS NULL;
        IF to_regclass('public.factory_projects') IS NOT NULL THEN
            UPDATE public.scarlett_observability_events e
            SET project_id = (
                SELECT MIN(s.project_id) FROM public.scarlett_ai_spans s
                WHERE s."traceId" = e.payload->>'traceId' AND s.project_id IS NOT NULL
                  AND COALESCE(s."organizationId", 'local') = COALESCE(e.payload->>'organizationId', 'local')
            )
            WHERE e.project_id IS NULL
              AND (SELECT COUNT(DISTINCT s.project_id) FROM public.scarlett_ai_spans s
                   WHERE s."traceId" = e.payload->>'traceId' AND s.project_id IS NOT NULL
                     AND COALESCE(s."organizationId", 'local') = COALESCE(e.payload->>'organizationId', 'local')) = 1;
            UPDATE public.scarlett_observability_events e
            SET project_id = (
                SELECT p.id FROM public.factory_projects p
                WHERE p.org_id = COALESCE(e.payload->>'organizationId', 'local')
            )
            WHERE e.project_id IS NULL
              AND (SELECT COUNT(*) FROM public.factory_projects p
                   WHERE p.org_id = COALESCE(e.payload->>'organizationId', 'local')) = 1;
        END IF;
        CREATE INDEX IF NOT EXISTS scarlett_observability_events_by_org_project
            ON public.scarlett_observability_events (
                (COALESCE(payload->>'organizationId', 'local')),
                project_id, kind, timestamp DESC, id DESC
            );
    END IF;
    IF to_regclass('public.scarlett_ai_spans') IS NOT NULL THEN
        CREATE INDEX IF NOT EXISTS scarlett_ai_spans_by_org_project_trace
            ON public.scarlett_ai_spans (
                (COALESCE("organizationId", 'local')),
                project_id, "traceId",
                (COALESCE("endedAt", "startedAt")) DESC, "spanId"
            );
    END IF;
END
$scope$;

DO $tenant$
DECLARE
    pk record;
BEGIN
    IF to_regclass('public.scarlett_span_changes') IS NOT NULL THEN
        ALTER TABLE public.scarlett_span_changes ADD COLUMN IF NOT EXISTS organization_id text;
        ALTER TABLE public.scarlett_span_changes ADD COLUMN IF NOT EXISTS project_id uuid;
        UPDATE public.scarlett_span_changes c
        SET organization_id = b.organization_id, project_id = b.project_id
        FROM (
            SELECT DISTINCT ON (s."traceId", s."spanId")
                   s."traceId" AS trace_id, s."spanId" AS span_id,
                   COALESCE(s."organizationId", 'local') AS organization_id,
                   s.project_id
            FROM public.scarlett_ai_spans s
            ORDER BY s."traceId", s."spanId", s.project_id NULLS LAST
        ) b
        WHERE b.trace_id = c.trace_id AND b.span_id = c.span_id
          AND c.organization_id IS NULL AND c.project_id IS NULL;
        CREATE INDEX IF NOT EXISTS scarlett_span_changes_tenant_cursor_idx
            ON public.scarlett_span_changes
               (organization_id, project_id, trace_id, span_id, cursor_id DESC);
    END IF;
    IF to_regclass('public.scarlett_branch_changes') IS NOT NULL THEN
        ALTER TABLE public.scarlett_branch_changes ADD COLUMN IF NOT EXISTS organization_id text;
        ALTER TABLE public.scarlett_branch_changes ADD COLUMN IF NOT EXISTS project_id uuid;
        UPDATE public.scarlett_branch_changes c
        SET organization_id = b.organization_id, project_id = b.project_id
        FROM (
            SELECT DISTINCT ON (s."traceId", s."spanId")
                   s."traceId" AS trace_id, s."spanId" AS span_id,
                   COALESCE(s."organizationId", 'local') AS organization_id,
                   s.project_id
            FROM public.scarlett_ai_spans s
            ORDER BY s."traceId", s."spanId", s.project_id NULLS LAST
        ) b
        WHERE b.trace_id = c.trace_id AND b.span_id = c.span_id
          AND c.organization_id IS NULL AND c.project_id IS NULL;
        CREATE INDEX IF NOT EXISTS scarlett_branch_changes_tenant_cursor_idx
            ON public.scarlett_branch_changes
               (organization_id, project_id, trace_id, span_id, cursor_id DESC);
    END IF;
    IF to_regclass('public.scarlett_signal_changes') IS NOT NULL THEN
        ALTER TABLE public.scarlett_signal_changes ADD COLUMN IF NOT EXISTS organization_id text;
        ALTER TABLE public.scarlett_signal_changes ADD COLUMN IF NOT EXISTS project_id uuid;
        UPDATE public.scarlett_signal_changes c
        SET organization_id = b.organization_id, project_id = b.project_id
        FROM (
            SELECT DISTINCT ON (e.kind, e.id)
                   e.kind, e.id,
                   COALESCE(e.payload->>'organizationId', 'local') AS organization_id,
                   e.project_id
            FROM public.scarlett_observability_events e
            ORDER BY e.kind, e.id, e.project_id NULLS LAST
        ) b
        WHERE b.kind = c.kind AND b.id = c.id
          AND c.organization_id IS NULL AND c.project_id IS NULL;
        CREATE INDEX IF NOT EXISTS scarlett_signal_changes_tenant_cursor_idx
            ON public.scarlett_signal_changes
               (organization_id, project_id, kind, id, cursor_id DESC);
    END IF;

    IF to_regclass('public.scarlett_observability_events') IS NOT NULL THEN
        FOR pk IN
            SELECT conname FROM pg_constraint
            WHERE conrelid = 'public.scarlett_observability_events'::regclass
              AND contype = 'p'
        LOOP
            EXECUTE format(
                'ALTER TABLE public.scarlett_observability_events DROP CONSTRAINT %I',
                pk.conname
            );
        END LOOP;
        CREATE UNIQUE INDEX IF NOT EXISTS scarlett_observability_events_tenant_key
            ON public.scarlett_observability_events (
                (COALESCE(payload->>'organizationId', 'local')), project_id, kind, id
            ) WHERE project_id IS NOT NULL;
        CREATE UNIQUE INDEX IF NOT EXISTS scarlett_observability_events_legacy_key
            ON public.scarlett_observability_events (kind, id)
            WHERE project_id IS NULL;
    END IF;
    IF to_regclass('public.scarlett_ai_spans') IS NOT NULL THEN
        FOR pk IN
            SELECT conname FROM pg_constraint
            WHERE conrelid = 'public.scarlett_ai_spans'::regclass
              AND contype = 'p'
        LOOP
            EXECUTE format(
                'ALTER TABLE public.scarlett_ai_spans DROP CONSTRAINT %I',
                pk.conname
            );
        END LOOP;
        CREATE UNIQUE INDEX IF NOT EXISTS scarlett_ai_spans_tenant_key
            ON public.scarlett_ai_spans (
                (COALESCE("organizationId", 'local')), project_id, "traceId", "spanId"
            ) WHERE project_id IS NOT NULL;
        CREATE UNIQUE INDEX IF NOT EXISTS scarlett_ai_spans_legacy_key
            ON public.scarlett_ai_spans ("traceId", "spanId")
            WHERE project_id IS NULL;
    END IF;
END
$tenant$;

DO $tenant_functions$
BEGIN
    IF to_regclass('public.scarlett_span_changes') IS NOT NULL THEN
        EXECUTE $function$
CREATE OR REPLACE FUNCTION public.scarlett_span_changes_audit() RETURNS trigger
    LANGUAGE plpgsql
    SET search_path = pg_catalog
    AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        IF OLD."parentSpanId" IS NULL THEN
            INSERT INTO public.scarlett_span_changes
                (trace_id, span_id, removed, organization_id, project_id)
            VALUES (
                OLD."traceId", OLD."spanId", true,
                COALESCE(OLD."organizationId", 'local'), OLD.project_id
            );
        END IF;
        RETURN OLD;
    END IF;

    IF NEW."parentSpanId" IS NULL THEN
        INSERT INTO public.scarlett_span_changes
            (trace_id, span_id, organization_id, project_id)
        VALUES (
            NEW."traceId", NEW."spanId",
            COALESCE(NEW."organizationId", 'local'), NEW.project_id
        );
    END IF;

    IF TG_OP = 'UPDATE' THEN
        IF OLD."parentSpanId" IS NULL
           AND (NEW."parentSpanId" IS NOT NULL
                OR OLD."traceId" IS DISTINCT FROM NEW."traceId"
                OR OLD."spanId" IS DISTINCT FROM NEW."spanId"
                OR COALESCE(OLD."organizationId", 'local')
                   IS DISTINCT FROM COALESCE(NEW."organizationId", 'local')
                OR OLD.project_id IS DISTINCT FROM NEW.project_id) THEN
            INSERT INTO public.scarlett_span_changes
                (trace_id, span_id, removed, organization_id, project_id)
            VALUES (
                OLD."traceId", OLD."spanId", true,
                COALESCE(OLD."organizationId", 'local'), OLD.project_id
            );
        END IF;
    END IF;

    RETURN NEW;
END;
$$;
$function$;
    END IF;
    IF to_regclass('public.scarlett_branch_changes') IS NOT NULL THEN
        EXECUTE $function$
CREATE OR REPLACE FUNCTION public.scarlett_branch_changes_audit() RETURNS trigger
    LANGUAGE plpgsql
    SET search_path = pg_catalog
    AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        INSERT INTO public.scarlett_branch_changes
            (trace_id, span_id, organization_id, project_id)
        VALUES (
            OLD."traceId", OLD."spanId",
            COALESCE(OLD."organizationId", 'local'), OLD.project_id
        );
        RETURN OLD;
    END IF;

    INSERT INTO public.scarlett_branch_changes
        (trace_id, span_id, organization_id, project_id)
    VALUES (
        NEW."traceId", NEW."spanId",
        COALESCE(NEW."organizationId", 'local'), NEW.project_id
    );

    IF TG_OP = 'UPDATE' THEN
        IF OLD."traceId" IS DISTINCT FROM NEW."traceId"
           OR OLD."spanId" IS DISTINCT FROM NEW."spanId"
           OR COALESCE(OLD."organizationId", 'local')
              IS DISTINCT FROM COALESCE(NEW."organizationId", 'local')
           OR OLD.project_id IS DISTINCT FROM NEW.project_id THEN
            INSERT INTO public.scarlett_branch_changes
                (trace_id, span_id, organization_id, project_id)
            VALUES (
                OLD."traceId", OLD."spanId",
                COALESCE(OLD."organizationId", 'local'), OLD.project_id
            );
        END IF;
    END IF;

    RETURN NEW;
END;
$$;
$function$;
    END IF;
    IF to_regclass('public.scarlett_signal_changes') IS NOT NULL THEN
        EXECUTE $function$
CREATE OR REPLACE FUNCTION public.scarlett_signal_changes_audit() RETURNS trigger
    LANGUAGE plpgsql
    SET search_path = pg_catalog
    AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        INSERT INTO public.scarlett_signal_changes (kind, id, organization_id, project_id)
        VALUES (
            OLD.kind, OLD.id,
            COALESCE(OLD.payload->>'organizationId', 'local'), OLD.project_id
        );
        RETURN OLD;
    END IF;

    INSERT INTO public.scarlett_signal_changes (kind, id, organization_id, project_id)
    VALUES (
        NEW.kind, NEW.id,
        COALESCE(NEW.payload->>'organizationId', 'local'), NEW.project_id
    );

    IF TG_OP = 'UPDATE'
       AND (OLD.kind IS DISTINCT FROM NEW.kind
            OR OLD.id IS DISTINCT FROM NEW.id
            OR COALESCE(OLD.payload->>'organizationId', 'local')
               IS DISTINCT FROM COALESCE(NEW.payload->>'organizationId', 'local')
            OR OLD.project_id IS DISTINCT FROM NEW.project_id) THEN
        INSERT INTO public.scarlett_signal_changes (kind, id, organization_id, project_id)
        VALUES (
            OLD.kind, OLD.id,
            COALESCE(OLD.payload->>'organizationId', 'local'), OLD.project_id
        );
    END IF;

    RETURN NEW;
END;
$$;
$function$;
    END IF;
END
$tenant_functions$;
