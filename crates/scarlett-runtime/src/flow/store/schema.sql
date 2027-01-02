CREATE SCHEMA IF NOT EXISTS flow;

CREATE TABLE IF NOT EXISTS flow.graph (
    digest bytea PRIMARY KEY CHECK (octet_length(digest) = 32),
    source text NOT NULL,
    body bytea NOT NULL,
    admitted_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS flow.shard (
    shard smallint PRIMARY KEY CONSTRAINT shard_nonnegative CHECK (shard >= 0),
    slot smallint NOT NULL,
    engine_version integer NOT NULL,
    accepting boolean NOT NULL DEFAULT true,
    lease_no bigint NOT NULL DEFAULT 0 CHECK (lease_no >= 0),
    lease_owner text,
    lease_until timestamptz,
    UNIQUE (slot, engine_version),
    UNIQUE (shard, engine_version)
);

ALTER TABLE flow.shard
    DROP CONSTRAINT IF EXISTS shard_shard_check,
    DROP CONSTRAINT IF EXISTS shard_placement,
    DROP COLUMN IF EXISTS versions,
    ADD COLUMN IF NOT EXISTS slot smallint,
    ADD COLUMN IF NOT EXISTS engine_version integer,
    ADD COLUMN IF NOT EXISTS accepting boolean NOT NULL DEFAULT true;

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conrelid = 'flow.shard'::regclass AND conname = 'shard_nonnegative'
    ) THEN
        ALTER TABLE flow.shard ADD CONSTRAINT shard_nonnegative CHECK (shard >= 0);
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conrelid = 'flow.shard'::regclass AND conname = 'shard_slot_engine_version_key'
    ) THEN
        ALTER TABLE flow.shard ADD CONSTRAINT shard_slot_engine_version_key
            UNIQUE (slot, engine_version);
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conrelid = 'flow.shard'::regclass AND conname = 'shard_shard_engine_version_key'
    ) THEN
        ALTER TABLE flow.shard ADD CONSTRAINT shard_shard_engine_version_key
            UNIQUE (shard, engine_version);
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conrelid = 'flow.shard'::regclass AND conname = 'shard_slot_version_valid'
    ) THEN
        ALTER TABLE flow.shard ADD CONSTRAINT shard_slot_version_valid
            CHECK (slot BETWEEN 0 AND 63 AND (engine_version > 0 OR NOT accepting));
    END IF;
END
$$;

CREATE TABLE IF NOT EXISTS flow.run (
    run_id uuid PRIMARY KEY,
    shard smallint NOT NULL,
    project_id text NOT NULL,
    start_key text NOT NULL,
    graph_digest bytea NOT NULL REFERENCES flow.graph,
    engine_version integer NOT NULL,
    parent_run uuid REFERENCES flow.run,
    execution integer NOT NULL DEFAULT 0 CHECK (execution >= 0),
    next_seq bigint NOT NULL DEFAULT 0 CHECK (next_seq >= 0),
    log_bytes bigint NOT NULL DEFAULT 0 CHECK (log_bytes >= 0 AND log_bytes <= 67108864),
    status text NOT NULL DEFAULT 'running'
        CHECK (status IN ('running', 'success', 'failed', 'cancelled', 'halted', 'waiting-budget')),
    result bytea,
    created_at timestamptz NOT NULL DEFAULT now(),
    finished_at timestamptz,
    UNIQUE (project_id, start_key),
    CHECK ((status IN ('running', 'waiting-budget')) = (finished_at IS NULL))
) WITH (fillfactor = 70);

ALTER TABLE flow.run
    ADD COLUMN IF NOT EXISTS budget_needed_microusd bigint NOT NULL DEFAULT 0 CHECK (budget_needed_microusd >= 0);

CREATE INDEX IF NOT EXISTS run_live ON flow.run (shard) WHERE status IN ('running', 'waiting-budget');
CREATE UNIQUE INDEX IF NOT EXISTS run_id_shard ON flow.run (run_id, shard);
CREATE INDEX IF NOT EXISTS run_project_created ON flow.run
    (project_id, created_at DESC, run_id DESC);
CREATE INDEX IF NOT EXISTS run_project_status_created ON flow.run
    (project_id, status, created_at DESC, run_id DESC);

CREATE TABLE IF NOT EXISTS flow.record (
    run_id uuid NOT NULL REFERENCES flow.run ON DELETE CASCADE,
    execution integer NOT NULL CHECK (execution >= 0),
    first_seq bigint NOT NULL CHECK (first_seq >= 0),
    count integer NOT NULL CHECK (count > 0),
    body bytea NOT NULL,
    recorded_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (run_id, execution, first_seq)
);

ALTER TABLE flow.record
    ADD COLUMN IF NOT EXISTS reserved_microusd bigint NOT NULL DEFAULT 0 CHECK (reserved_microusd >= 0);

ALTER TABLE flow.record
    ADD COLUMN IF NOT EXISTS settled_microusd bigint CHECK (settled_microusd >= 0);

CREATE INDEX IF NOT EXISTS record_cost ON flow.record (run_id) WHERE reserved_microusd > 0;

CREATE TABLE IF NOT EXISTS flow.snapshot (
    run_id uuid NOT NULL REFERENCES flow.run ON DELETE CASCADE,
    execution integer NOT NULL CHECK (execution >= 0),
    next_seq bigint NOT NULL CHECK (next_seq >= 0),
    engine_version integer NOT NULL,
    state bytea NOT NULL,
    log_bytes bigint NOT NULL CHECK (log_bytes >= 0 AND log_bytes <= 67108864),
    checksum bytea NOT NULL CHECK (octet_length(checksum) = 32),
    PRIMARY KEY (run_id, execution)
);

CREATE TABLE IF NOT EXISTS flow.inbox (
    inbox_id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    shard smallint NOT NULL REFERENCES flow.shard,
    run_id uuid NOT NULL REFERENCES flow.run ON DELETE CASCADE,
    dedupe_key text NOT NULL,
    body bytea NOT NULL,
    applied_at timestamptz,
    created_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (run_id, dedupe_key)
);

CREATE INDEX IF NOT EXISTS inbox_waiting ON flow.inbox (shard, inbox_id)
    WHERE applied_at IS NULL;

CREATE TABLE IF NOT EXISTS flow.step (
    run_id uuid NOT NULL,
    execution integer NOT NULL CHECK (execution >= 0),
    firing bigint NOT NULL CHECK (firing >= 0),
    attempt integer NOT NULL CHECK (attempt >= 0),
    shard smallint NOT NULL,
    queue text NOT NULL,
    machine text NOT NULL DEFAULT '',
    repeat text NOT NULL CHECK (repeat IN ('safe', 'check_first', 'never')),
    body bytea NOT NULL,
    state text NOT NULL DEFAULT 'queued'
        CHECK (state IN ('queued', 'running', 'done', 'dropped')),
    signal text CHECK (signal IN ('cancel', 'kill')),
    local_lease bigint,
    claim_no bigint NOT NULL DEFAULT 0 CHECK (claim_no >= 0),
    claimed_by text,
    claim_until timestamptz,
    started_at timestamptz,
    finished_at timestamptz,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (run_id, execution, firing, attempt),
    CONSTRAINT step_run_shard_fk FOREIGN KEY (run_id, shard) REFERENCES flow.run (run_id, shard) ON DELETE CASCADE,
    CHECK (local_lease IS NULL OR claim_until IS NULL)
) WITH (fillfactor = 70);

ALTER TABLE flow.step
    ADD COLUMN IF NOT EXISTS reserved_microusd bigint NOT NULL DEFAULT 0 CHECK (reserved_microusd >= 0);

ALTER TABLE flow.step
    ADD COLUMN IF NOT EXISTS record_seq bigint;

CREATE INDEX IF NOT EXISTS step_queued ON flow.step (queue, machine, created_at, run_id, execution, firing, attempt)
    WHERE state = 'queued';
CREATE INDEX IF NOT EXISTS step_expiry ON flow.step (claim_until, created_at, run_id, execution, firing, attempt)
    WHERE state = 'running' AND claim_until IS NOT NULL;
CREATE INDEX IF NOT EXISTS step_local ON flow.step (shard)
    WHERE state = 'running' AND local_lease IS NOT NULL;

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1
        FROM pg_constraint c
        JOIN pg_class t ON t.oid = c.conrelid
        JOIN pg_namespace n ON n.oid = t.relnamespace
        WHERE n.nspname = 'flow'
          AND t.relname = 'step'
          AND c.conname = 'step_run_shard_fk'
    ) THEN
        ALTER TABLE flow.step
            ADD CONSTRAINT step_run_shard_fk
            FOREIGN KEY (run_id, shard)
            REFERENCES flow.run (run_id, shard)
            ON DELETE CASCADE;
    END IF;
END
$$;

DO $$
BEGIN
    IF EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conrelid = 'flow.step'::regclass AND conname = 'flow_step_run_id_fkey'
    ) THEN
        ALTER TABLE flow.step DROP CONSTRAINT flow_step_run_id_fkey;
    END IF;
    IF EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conrelid = 'flow.step'::regclass AND conname = 'flow_step_shard_fkey'
    ) THEN
        ALTER TABLE flow.step DROP CONSTRAINT flow_step_shard_fkey;
    END IF;
END
$$;

CREATE TABLE IF NOT EXISTS flow.timer (
    run_id uuid NOT NULL REFERENCES flow.run ON DELETE CASCADE,
    execution integer NOT NULL CHECK (execution >= 0),
    firing bigint NOT NULL CHECK (firing >= 0),
    attempt integer NOT NULL CHECK (attempt >= 0),
    kind text NOT NULL CHECK (kind IN ('retry', 'timeout', 'cancel_grace')),
    shard smallint NOT NULL REFERENCES flow.shard,
    due_at timestamptz NOT NULL,
    PRIMARY KEY (run_id, execution, firing, attempt, kind)
);

CREATE INDEX IF NOT EXISTS timer_shard_due
    ON flow.timer (shard, due_at, run_id, execution, firing, attempt, kind);
CREATE INDEX IF NOT EXISTS timer_step_due
    ON flow.timer (run_id, execution, firing, attempt, kind, due_at);

CREATE OR REPLACE FUNCTION flow.notify_timer() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        PERFORM pg_notify('scarlett_flow', OLD.shard::text);
        RETURN OLD;
    END IF;
    IF TG_OP = 'UPDATE' AND OLD.shard IS DISTINCT FROM NEW.shard THEN
        PERFORM pg_notify('scarlett_flow', OLD.shard::text);
    END IF;
    PERFORM pg_notify('scarlett_flow', NEW.shard::text);
    RETURN NEW;
END
$$;

DROP TRIGGER IF EXISTS timer_wakeup ON flow.timer;
CREATE TRIGGER timer_wakeup
    AFTER INSERT OR UPDATE OR DELETE ON flow.timer
    FOR EACH ROW EXECUTE FUNCTION flow.notify_timer();

CREATE TABLE IF NOT EXISTS flow.machine (
    machine text PRIMARY KEY,
    seen_at timestamptz NOT NULL DEFAULT now(),
    lost_at timestamptz
);

CREATE TABLE IF NOT EXISTS flow.scope (
    run_id uuid NOT NULL REFERENCES flow.run ON DELETE CASCADE,
    execution integer NOT NULL CHECK (execution >= 0),
    scope integer NOT NULL CHECK (scope >= 0),
    instance integer NOT NULL DEFAULT 1 CHECK (instance >= 1),
    shard smallint NOT NULL REFERENCES flow.shard,
    queue text NOT NULL,
    state text NOT NULL DEFAULT 'acquiring'
        CHECK (state IN ('acquiring', 'held', 'releasing', 'released', 'failed')),
    machine text,
    sandbox_ref text,
    claim_no bigint NOT NULL DEFAULT 0 CHECK (claim_no >= 0),
    acquire_attempts integer NOT NULL DEFAULT 0 CHECK (acquire_attempts >= 0),
    claimed_by text,
    claim_until timestamptz,
    PRIMARY KEY (run_id, execution, scope, instance),
    CHECK (state NOT IN ('held', 'releasing') OR machine IS NOT NULL)
);

ALTER TABLE flow.scope
    ADD COLUMN IF NOT EXISTS instance integer NOT NULL DEFAULT 1 CHECK (instance >= 1),
    ADD COLUMN IF NOT EXISTS acquire_attempts integer NOT NULL DEFAULT 0 CHECK (acquire_attempts >= 0);

DO $$
DECLARE
    old_key name;
BEGIN
    SELECT conname INTO old_key FROM pg_constraint
    WHERE conrelid = 'flow.scope'::regclass AND contype = 'p' AND cardinality(conkey) = 3;
    IF old_key IS NOT NULL THEN
        EXECUTE format('ALTER TABLE flow.scope DROP CONSTRAINT %I', old_key);
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint WHERE conrelid = 'flow.scope'::regclass AND contype = 'p'
    ) THEN
        ALTER TABLE flow.scope ADD PRIMARY KEY (run_id, execution, scope, instance);
    END IF;
END
$$;

CREATE INDEX IF NOT EXISTS scope_work ON flow.scope (queue)
    WHERE state IN ('acquiring', 'releasing');

CREATE TABLE IF NOT EXISTS flow.budget (
    project_id text PRIMARY KEY,
    ceiling bigint NOT NULL CHECK (ceiling >= 0),
    reserved bigint NOT NULL DEFAULT 0 CHECK (reserved >= 0 AND reserved <= ceiling)
);

ALTER TABLE flow.budget
    ADD COLUMN IF NOT EXISTS spent bigint NOT NULL DEFAULT 0 CHECK (spent >= 0 AND spent <= ceiling - reserved);

DO $$
DECLARE
    old_lease bigint;
BEGIN
    IF EXISTS (SELECT 1 FROM flow.shard WHERE engine_version IS NULL) THEN
        LOCK TABLE flow.run, flow.step, flow.inbox, flow.timer, flow.scope IN SHARE ROW EXCLUSIVE MODE;
        IF EXISTS (
            SELECT 1 FROM flow.run r JOIN flow.shard s USING (shard)
            WHERE s.engine_version IS NULL AND r.status = 'running'
        ) THEN
            RAISE EXCEPTION 'Drain unpinned workflow runs before upgrading flow.shard';
        END IF;
        IF EXISTS (
            SELECT 1 FROM flow.scope c JOIN flow.shard s USING (shard)
            WHERE s.engine_version IS NULL
              AND (c.state IN ('acquiring', 'held', 'releasing') OR c.sandbox_ref IS NOT NULL)
        ) OR EXISTS (
            SELECT 1 FROM flow.step w JOIN flow.shard s USING (shard)
            WHERE s.engine_version IS NULL AND w.state IN ('queued', 'running')
        ) THEN
            RAISE EXCEPTION 'Drain unpinned steps and workspaces before upgrading flow.shard';
        END IF;
        SELECT max(lease_no) INTO old_lease FROM flow.shard WHERE engine_version IS NULL;
        IF old_lease > 0 THEN
            EXECUTE format('ALTER TABLE flow.shard ALTER COLUMN lease_no SET DEFAULT %s', old_lease);
        END IF;
        WITH missing AS (
            SELECT DISTINCT r.engine_version
            FROM flow.run r JOIN flow.shard s USING (shard)
            WHERE s.engine_version IS NULL
              AND NOT EXISTS (SELECT 1 FROM flow.shard d WHERE d.engine_version = r.engine_version)
        )
        INSERT INTO flow.shard (shard, slot, engine_version, accepting)
        SELECT (SELECT max(shard) FROM flow.shard) + row_number() OVER (ORDER BY m.engine_version, slot),
               slot, m.engine_version, m.engine_version > 0
        FROM missing m CROSS JOIN generate_series(0, 63) AS v(slot);

        WITH moved AS (
            UPDATE flow.run r SET shard = d.shard
            FROM flow.shard s, flow.shard d
            WHERE s.shard = r.shard AND s.engine_version IS NULL
              AND d.slot = s.shard AND d.engine_version = r.engine_version
            RETURNING r.run_id, r.shard
        ), inbox AS (
            UPDATE flow.inbox i SET shard = m.shard FROM moved m WHERE i.run_id = m.run_id
        ), timers AS (
            UPDATE flow.timer t SET shard = m.shard FROM moved m WHERE t.run_id = m.run_id
        ), scopes AS (
            UPDATE flow.scope c SET shard = m.shard FROM moved m WHERE c.run_id = m.run_id
        )
        UPDATE flow.step w SET shard = m.shard FROM moved m WHERE w.run_id = m.run_id;
        DELETE FROM flow.shard WHERE engine_version IS NULL;
    END IF;
    ALTER TABLE flow.shard ALTER COLUMN slot SET NOT NULL, ALTER COLUMN engine_version SET NOT NULL;
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conrelid = 'flow.run'::regclass AND conname = 'run_shard_version_fk'
    ) THEN
        ALTER TABLE flow.run
            ADD CONSTRAINT run_shard_version_fk FOREIGN KEY (shard, engine_version)
            REFERENCES flow.shard (shard, engine_version),
            DROP CONSTRAINT IF EXISTS run_shard_fkey;
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conrelid = 'flow.run'::regclass AND conname = 'run_live_engine_version'
    ) THEN
        ALTER TABLE flow.run ADD CONSTRAINT run_live_engine_version
            CHECK (status <> 'running' OR engine_version > 0);
    END IF;
END
$$;

CREATE TABLE IF NOT EXISTS flow.rejection (
    run_id uuid NOT NULL REFERENCES flow.run ON DELETE CASCADE,
    execution integer NOT NULL CHECK (execution >= 0),
    dedupe_key text NOT NULL CHECK (length(dedupe_key) BETWEEN 1 AND 1024),
    reason text NOT NULL CHECK (reason IN ('unknown_key', 'malformed', 'stale')),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (run_id, dedupe_key)
);

CREATE TABLE IF NOT EXISTS flow.rejection_overflow (
    run_id uuid PRIMARY KEY REFERENCES flow.run ON DELETE CASCADE,
    dropped bigint NOT NULL CHECK (dropped > 0)
);

CREATE TABLE IF NOT EXISTS flow.hold (
    run_id uuid NOT NULL REFERENCES flow.run ON DELETE CASCADE,
    reason text NOT NULL CHECK (reason IN ('submitted', 'approval', 'paused', 'ancestor')),
    since timestamptz NOT NULL,
    placed_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (run_id, reason)
);

CREATE INDEX IF NOT EXISTS run_parent ON flow.run (parent_run) WHERE parent_run IS NOT NULL;
