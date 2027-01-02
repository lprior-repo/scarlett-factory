DO $$
DECLARE
    con_name text;
BEGIN
    IF to_regclass('flow.run') IS NOT NULL THEN
        ALTER TABLE flow.run
            ADD COLUMN IF NOT EXISTS budget_needed_microusd bigint NOT NULL DEFAULT 0 CHECK (budget_needed_microusd >= 0);
        FOR con_name IN
            SELECT con.conname
            FROM pg_constraint con
            WHERE con.conrelid = 'flow.run'::regclass
              AND con.contype = 'c'
              AND pg_get_constraintdef(con.oid) LIKE '%halted%'
              AND pg_get_constraintdef(con.oid) NOT LIKE '%waiting-budget%'
              AND pg_get_constraintdef(con.oid) NOT LIKE '%finished_at%'
        LOOP
            EXECUTE format('ALTER TABLE flow.run DROP CONSTRAINT %I', con_name);
        END LOOP;
        IF NOT EXISTS (
            SELECT 1 FROM pg_constraint
            WHERE conrelid = 'flow.run'::regclass AND contype = 'c'
              AND pg_get_constraintdef(oid) LIKE '%halted%'
              AND pg_get_constraintdef(oid) NOT LIKE '%finished_at%'
        ) THEN
            ALTER TABLE flow.run ADD CONSTRAINT flow_run_status_check
                CHECK (status IN ('running', 'success', 'failed', 'cancelled', 'halted', 'waiting-budget'));
        END IF;
        FOR con_name IN
            SELECT con.conname
            FROM pg_constraint con
            WHERE con.conrelid = 'flow.run'::regclass
              AND con.contype = 'c'
              AND con.conname <> 'flow_run_finished_at_status'
              AND pg_get_constraintdef(con.oid) LIKE '%finished_at IS NULL%'
        LOOP
            EXECUTE format('ALTER TABLE flow.run DROP CONSTRAINT %I', con_name);
        END LOOP;
        IF NOT EXISTS (
            SELECT 1 FROM pg_constraint
            WHERE conrelid = 'flow.run'::regclass AND conname = 'flow_run_finished_at_status'
        ) THEN
            ALTER TABLE flow.run ADD CONSTRAINT flow_run_finished_at_status
                CHECK ((status IN ('running', 'waiting-budget')) = (finished_at IS NULL));
        END IF;
        IF NOT EXISTS (
            SELECT 1 FROM pg_indexes
            WHERE schemaname = 'flow' AND tablename = 'run'
              AND indexname = 'run_live' AND indexdef LIKE '%waiting-budget%'
        ) THEN
            DROP INDEX IF EXISTS flow.run_live;
            CREATE INDEX run_live ON flow.run (shard) WHERE status IN ('running', 'waiting-budget');
        END IF;
    END IF;
END
$$;

INSERT INTO flow.budget (project_id, ceiling, reserved, spent)
SELECT DISTINCT project_id, 1000000000000, 0, 0 FROM flow.run
ON CONFLICT (project_id) DO NOTHING;
