-- 0495: provision flow.budget for every existing project and allow the
-- explicit waiting-budget run status. New projects get their budget row in
-- the same transaction as their first run (see flow/store/budget.rs).
DO $$
BEGIN
    IF to_regclass('flow.run') IS NOT NULL THEN
        ALTER TABLE flow.run DROP CONSTRAINT IF EXISTS flow_run_status_check;
        ALTER TABLE flow.run ADD CONSTRAINT flow_run_status_check
            CHECK (status IN ('running', 'success', 'failed', 'cancelled', 'halted', 'waiting-budget'));
    END IF;
END
$$;

INSERT INTO flow.budget (project_id, ceiling, reserved, spent)
SELECT DISTINCT project_id, 1000000000000, 0, 0 FROM flow.run
ON CONFLICT (project_id) DO NOTHING;
