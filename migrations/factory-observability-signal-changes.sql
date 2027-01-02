-- scarlett_signal_changes: transactional native signal-change outbox on
-- public.scarlett_observability_events (metric/log/score/feedback rows).
-- Versioned, idempotent migration. Execute inside one transaction that already
-- holds ACCESS EXCLUSIVE on public.scarlett_observability_events (see
-- observability/observability-signal-changes.rs install). Seeds current signals once;
-- reruns never re-seed because the version marker gates the backfill.

CREATE TABLE IF NOT EXISTS public.scarlett_signal_changes_schema (
    version      integer PRIMARY KEY,
    installed_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS public.scarlett_signal_changes (
    xact_id   xid8   NOT NULL DEFAULT pg_current_xact_id(),
    cursor_id bigint GENERATED ALWAYS AS IDENTITY,
    kind      text   NOT NULL,
    id        text   NOT NULL,
    PRIMARY KEY (xact_id, cursor_id)
);

-- Ordered cursor identical to the pinned listSignalDelta rule:
-- WHERE (xact_id, cursor_id) > (last_xid, last_cursor) AND xact_id < horizon
-- ORDER BY xact_id, cursor_id is served directly by the PK btree.
-- The newest committed marker is selected by write order before the xact
-- horizon is applied. XIDs need not be assigned in write order.
CREATE INDEX IF NOT EXISTS scarlett_signal_changes_key_cursor_idx
    ON public.scarlett_signal_changes (kind, id, cursor_id DESC);
CREATE INDEX IF NOT EXISTS scarlett_signal_changes_kind_xact_cursor_idx
    ON public.scarlett_signal_changes (kind, xact_id, cursor_id);

CREATE OR REPLACE FUNCTION public.scarlett_signal_changes_audit() RETURNS trigger
    LANGUAGE plpgsql
    SET search_path = pg_catalog
    AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        -- Signal removed: emit the OLD key.
        INSERT INTO public.scarlett_signal_changes (kind, id)
        VALUES (OLD.kind, OLD.id);
        RETURN OLD;
    END IF;

    -- Live signal after the write: emit the NEW key. Covers plain inserts and
    -- every update, including payload-only rewrites of the same signal key.
    INSERT INTO public.scarlett_signal_changes (kind, id)
    VALUES (NEW.kind, NEW.id);

    -- Key rekey: the row moved to a different (kind, id), so the OLD key joins
    -- the same transaction's change stream. Same-key updates emit only NEW.
    IF TG_OP = 'UPDATE'
       AND (OLD.kind IS DISTINCT FROM NEW.kind
            OR OLD.id IS DISTINCT FROM NEW.id) THEN
        INSERT INTO public.scarlett_signal_changes (kind, id)
        VALUES (OLD.kind, OLD.id);
    END IF;

    RETURN NEW;
END;
$$;

DROP TRIGGER IF EXISTS scarlett_signal_changes_audit ON public.scarlett_observability_events;
CREATE TRIGGER scarlett_signal_changes_audit
    AFTER INSERT OR UPDATE OR DELETE ON public.scarlett_observability_events
    FOR EACH ROW EXECUTE FUNCTION public.scarlett_signal_changes_audit();

-- Deterministic backfill of current signals, exactly once: the version marker
-- INSERT ... ON CONFLICT gates the seed, so reruns insert nothing. Order is
-- timestamp, kind, id ascending; identity cursor_id follows that order.
WITH seeded AS (
    INSERT INTO public.scarlett_signal_changes_schema (version)
    VALUES (1)
    ON CONFLICT (version) DO NOTHING
    RETURNING version
)
INSERT INTO public.scarlett_signal_changes (kind, id)
SELECT s.kind, s.id
FROM public.scarlett_observability_events s
WHERE EXISTS (SELECT 1 FROM seeded)
ORDER BY s.timestamp, s.kind, s.id;