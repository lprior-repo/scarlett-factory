CREATE TABLE IF NOT EXISTS factory_planning_deferrals (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    work_item_id text NOT NULL,
    deferred_by text NOT NULL,
    deferred_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    reason text NOT NULL CHECK (char_length(reason) BETWEEN 1 AND 2048),
    until_date date,
    ended_at timestamptz,
    ended_by text,
    end_reason text CHECK (end_reason IN ('expired', 'resumed')),
    CHECK ((ended_at IS NULL) = (end_reason IS NULL)),
    CHECK ((ended_by IS NOT NULL) = (end_reason IS NOT DISTINCT FROM 'resumed'))
);

CREATE UNIQUE INDEX IF NOT EXISTS factory_planning_deferrals_current_idx
    ON factory_planning_deferrals (org_id, factory_project_id, work_item_id)
    WHERE ended_at IS NULL;

CREATE OR REPLACE FUNCTION factory_planning_item_id(text, text, text) RETURNS text
LANGUAGE sql STABLE STRICT AS $$
    SELECT COALESCE((SELECT id::text FROM factory_board_items
        WHERE org_id=$1 AND factory_project_id=$2 AND (id::text=$3 OR work_item_id=$3)
        ORDER BY (id::text=$3) DESC, id LIMIT 1), $3);
$$;

CREATE OR REPLACE FUNCTION factory_planning_item_lock(text, text, text) RETURNS bigint
LANGUAGE sql IMMUTABLE STRICT AS $$
    SELECT hashtextextended(jsonb_build_array('factory-planning-item'::text, $1, $2, $3)::text, 0);
$$;

CREATE OR REPLACE FUNCTION factory_planning_expire(text, text, text) RETURNS void
LANGUAGE sql VOLATILE STRICT AS $$
    UPDATE factory_planning_deferrals
       SET ended_at = until_date::timestamp AT TIME ZONE 'UTC', end_reason = 'expired'
     WHERE org_id = $1 AND factory_project_id = $2 AND work_item_id = $3
       AND ended_at IS NULL AND until_date <= (clock_timestamp() AT TIME ZONE 'UTC')::date;
$$;

CREATE OR REPLACE FUNCTION factory_planning_blocks_claim(text, text, text) RETURNS boolean
LANGUAGE plpgsql VOLATILE STRICT AS $$
DECLARE item text := factory_planning_item_id($1, $2, $3);
BEGIN
    IF NOT pg_try_advisory_xact_lock(factory_planning_item_lock($1, $2, item)) THEN
        RETURN true;
    END IF;
    PERFORM factory_planning_expire($1, $2, item);
    RETURN EXISTS (
        SELECT 1 FROM factory_planning_deferrals
         WHERE org_id = $1 AND factory_project_id = $2 AND work_item_id = item AND ended_at IS NULL
    );
END;
$$;
