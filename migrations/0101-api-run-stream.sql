CREATE TABLE IF NOT EXISTS public.scarlett_api_run_stream_head (
    run_id uuid PRIMARY KEY,
    next_seq bigint NOT NULL CHECK (next_seq >= 1)
);

CREATE TABLE IF NOT EXISTS public.scarlett_api_run_stream (
    run_id uuid NOT NULL,
    first_seq bigint NOT NULL CHECK (first_seq >= 1),
    count integer NOT NULL CHECK (count >= 1),
    kind text NOT NULL CHECK (kind IN ('records', 'lifecycle')),
    execution integer CHECK (execution >= 0),
    record_first bigint CHECK (record_first >= 0),
    status text CHECK (status IN ('running', 'success', 'failed', 'cancelled', 'halted')),
    recorded_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (run_id, first_seq),
    CHECK (kind <> 'records' OR (execution IS NOT NULL AND record_first IS NOT NULL AND status IS NULL)),
    CHECK (kind <> 'lifecycle' OR (count = 1 AND status IS NOT NULL AND execution IS NULL AND record_first IS NULL))
);

CREATE OR REPLACE FUNCTION public.scarlett_api_run_stream_on_records()
RETURNS trigger
LANGUAGE plpgsql
AS $$
DECLARE
    placed_count bigint;
BEGIN
    WITH numbered AS (
        SELECT n.run_id, n.execution, n.first_seq, n.count,
               sum(n.count) OVER (PARTITION BY n.run_id ORDER BY n.execution, n.first_seq) - n.count AS before
        FROM new_rows n
    ), totals AS (
        SELECT run_id, sum(count)::bigint AS total FROM numbered GROUP BY run_id
    ), taken AS (
        INSERT INTO public.scarlett_api_run_stream_head AS h (run_id, next_seq)
        SELECT t.run_id, 1 + t.total FROM totals t ORDER BY t.run_id
        ON CONFLICT (run_id) DO UPDATE SET next_seq = h.next_seq + (EXCLUDED.next_seq - 1)
        RETURNING h.run_id, h.next_seq
    ), placed AS (
        INSERT INTO public.scarlett_api_run_stream (run_id, first_seq, count, kind, execution, record_first)
        SELECT n.run_id, k.next_seq - t.total + n.before, n.count, 'records', n.execution, n.first_seq
        FROM numbered n
        JOIN taken k ON k.run_id = n.run_id
        JOIN totals t ON t.run_id = n.run_id
        RETURNING run_id
    )
    SELECT count(*) INTO placed_count FROM placed;
    PERFORM pg_notify('scarlett_run_stream', run_id::text)
    FROM (SELECT DISTINCT n.run_id FROM new_rows n) d(run_id);
    RETURN NULL;
END;
$$;

CREATE OR REPLACE FUNCTION public.scarlett_api_run_stream_on_status()
RETURNS trigger
LANGUAGE plpgsql
AS $$
DECLARE
    taken bigint;
BEGIN
    IF TG_OP = 'UPDATE' AND NOT EXISTS (SELECT 1 FROM flow.run r WHERE r.run_id = NEW.run_id) THEN
        RETURN NULL;
    END IF;
    INSERT INTO public.scarlett_api_run_stream_head AS h (run_id, next_seq)
    VALUES (NEW.run_id, 2)
    ON CONFLICT (run_id) DO UPDATE SET next_seq = h.next_seq + 1
    RETURNING h.next_seq - 1 INTO taken;
    INSERT INTO public.scarlett_api_run_stream (run_id, first_seq, count, kind, status)
    VALUES (NEW.run_id, taken, 1, 'lifecycle', NEW.status);
    PERFORM pg_notify('scarlett_run_stream', NEW.run_id::text);
    RETURN NULL;
END;
$$;

CREATE OR REPLACE FUNCTION public.scarlett_api_run_stream_on_delete()
RETURNS trigger
LANGUAGE plpgsql
AS $$
BEGIN
    DELETE FROM public.scarlett_api_run_stream WHERE run_id = OLD.run_id;
    DELETE FROM public.scarlett_api_run_stream_head WHERE run_id = OLD.run_id;
    RETURN NULL;
END;
$$;

CREATE OR REPLACE FUNCTION public.scarlett_api_run_stream_attach()
RETURNS void
LANGUAGE plpgsql
AS $$
BEGIN
    IF to_regclass('flow.run') IS NULL OR to_regclass('flow.record') IS NULL THEN
        RETURN;
    END IF;
    IF EXISTS (
        SELECT 1 FROM pg_trigger
        WHERE tgname = 'scarlett_api_run_stream_records' AND tgrelid = 'flow.record'::regclass
    ) THEN
        RETURN;
    END IF;
    LOCK TABLE flow.run, flow.record IN SHARE ROW EXCLUSIVE MODE;
    IF EXISTS (
        SELECT 1 FROM pg_trigger
        WHERE tgname = 'scarlett_api_run_stream_records' AND tgrelid = 'flow.record'::regclass
    ) THEN
        RETURN;
    END IF;
    WITH todo AS (
        SELECT r.run_id, r.status, r.created_at, r.finished_at
        FROM flow.run r
        WHERE NOT EXISTS (
            SELECT 1 FROM public.scarlett_api_run_stream_head h WHERE h.run_id = r.run_id
        )
    ), parts AS (
        SELECT t.run_id, 0 AS a, 0 AS b, 0::bigint AS c, 1 AS count, 'lifecycle'::text AS kind,
               NULL::integer AS execution, NULL::bigint AS record_first,
               'running'::text AS status, t.created_at AS at
        FROM todo t
        UNION ALL
        SELECT k.run_id, 1, k.execution, k.first_seq, k.count, 'records', k.execution, k.first_seq,
               NULL, k.recorded_at
        FROM flow.record k JOIN todo t ON t.run_id = k.run_id
        UNION ALL
        SELECT t.run_id, 2, 0, 0, 1, 'lifecycle', NULL, NULL, t.status, t.finished_at
        FROM todo t WHERE t.status <> 'running'
    ), placed AS (
        SELECT p.*,
               1 + COALESCE(sum(p.count) OVER (
                   PARTITION BY p.run_id ORDER BY p.a, p.b, p.c
                   ROWS BETWEEN UNBOUNDED PRECEDING AND 1 PRECEDING
               ), 0) AS first_seq
        FROM parts p
    ), stored AS (
        INSERT INTO public.scarlett_api_run_stream
            (run_id, first_seq, count, kind, execution, record_first, status, recorded_at)
        SELECT run_id, first_seq, count, kind, execution, record_first, status, at FROM placed
        RETURNING run_id, first_seq, count
    )
    INSERT INTO public.scarlett_api_run_stream_head (run_id, next_seq)
    SELECT run_id, max(first_seq + count) FROM stored GROUP BY run_id;
    DROP TRIGGER IF EXISTS scarlett_api_run_stream_records ON flow.record;
    CREATE TRIGGER scarlett_api_run_stream_records
        AFTER INSERT ON flow.record
        REFERENCING NEW TABLE AS new_rows
        FOR EACH STATEMENT EXECUTE FUNCTION public.scarlett_api_run_stream_on_records();
    DROP TRIGGER IF EXISTS scarlett_api_run_stream_created ON flow.run;
    CREATE TRIGGER scarlett_api_run_stream_created
        AFTER INSERT ON flow.run
        FOR EACH ROW EXECUTE FUNCTION public.scarlett_api_run_stream_on_status();
    DROP TRIGGER IF EXISTS scarlett_api_run_stream_status ON flow.run;
    CREATE CONSTRAINT TRIGGER scarlett_api_run_stream_status
        AFTER UPDATE OF status ON flow.run
        DEFERRABLE INITIALLY DEFERRED
        FOR EACH ROW
        WHEN (OLD.status IS DISTINCT FROM NEW.status)
        EXECUTE FUNCTION public.scarlett_api_run_stream_on_status();
    DROP TRIGGER IF EXISTS scarlett_api_run_stream_deleted ON flow.run;
    CREATE TRIGGER scarlett_api_run_stream_deleted
        AFTER DELETE ON flow.run
        FOR EACH ROW EXECUTE FUNCTION public.scarlett_api_run_stream_on_delete();
END;
$$;

SELECT public.scarlett_api_run_stream_attach();
