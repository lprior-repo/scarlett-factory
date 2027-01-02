DO $$
DECLARE constraint_name text;
BEGIN
    IF to_regclass('flow.run') IS NOT NULL THEN
        FOR constraint_name IN
            SELECT conname FROM pg_constraint
            WHERE conrelid = 'flow.run'::regclass AND contype = 'c'
              AND pg_get_constraintdef(oid) LIKE '%halted%'
              AND pg_get_constraintdef(oid) NOT LIKE '%finished_at%'
        LOOP
            EXECUTE format('ALTER TABLE flow.run DROP CONSTRAINT %I', constraint_name);
        END LOOP;
        ALTER TABLE flow.run ADD CONSTRAINT flow_run_status_check
            CHECK (status IN ('running', 'success', 'failed', 'cancelled', 'halted', 'waiting-budget', 'stalled'));
    END IF;
END
$$;
