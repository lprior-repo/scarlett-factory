ALTER TABLE flow.timer ADD COLUMN IF NOT EXISTS stall_ms bigint;
ALTER TABLE flow.timer DROP CONSTRAINT IF EXISTS timer_kind_check;
ALTER TABLE flow.timer ADD CONSTRAINT timer_kind_check CHECK (
    (kind IN ('retry','timeout','cancel_grace') AND stall_ms IS NULL) OR
    (kind IN ('stall','run_stall') AND stall_ms IS NOT NULL AND stall_ms BETWEEN 1 AND 31536000000)
);
CREATE INDEX IF NOT EXISTS timer_activity ON flow.timer(run_id, execution) WHERE stall_ms IS NOT NULL;

CREATE OR REPLACE FUNCTION flow.refresh_activity(origin uuid, source_firing bigint, source_attempt integer)
RETURNS void LANGUAGE sql AS $$
    WITH RECURSIVE lineage AS (
        SELECT r.run_id,r.execution,r.parent_run,r.start_key,0 AS depth
        FROM flow.run r WHERE r.run_id=origin AND r.status='running'
        UNION ALL
        SELECT p.run_id,p.execution,p.parent_run,p.start_key,l.depth+1
        FROM lineage l JOIN flow.run p ON p.run_id=l.parent_run
        WHERE l.depth < 8 AND p.status='running'
          AND EXISTS (SELECT 1 FROM flow.step s WHERE s.run_id=p.run_id AND s.execution=p.execution
              AND s.queue='wait' AND s.state='queued' AND s.signal IS NULL
              AND l.start_key=concat('child:',p.run_id,':',p.execution,':',s.firing,':',s.attempt))
    )
    UPDATE flow.timer t SET due_at=statement_timestamp()+t.stall_ms*interval '1 millisecond'
    FROM lineage l WHERE t.run_id=l.run_id AND t.execution=l.execution AND t.stall_ms IS NOT NULL
      AND t.due_at > statement_timestamp() AND isfinite(t.due_at)
      AND (t.kind='run_stall' OR (l.depth=0 AND t.firing=source_firing AND t.attempt=source_attempt)
           OR EXISTS (SELECT 1 FROM lineage c WHERE c.parent_run=l.run_id
             AND c.start_key=concat('child:',t.run_id,':',t.execution,':',t.firing,':',t.attempt)))
$$;

CREATE OR REPLACE FUNCTION flow.step_activity() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP='UPDATE' AND NEW.state IN ('done','dropped') THEN
        DELETE FROM flow.timer WHERE run_id=NEW.run_id AND execution=NEW.execution
          AND firing=NEW.firing AND attempt=NEW.attempt AND stall_ms IS NOT NULL;
    END IF;
    IF NEW.state IN ('queued','running','done') AND (TG_OP='INSERT' OR NEW.state='done' OR NEW.claim_no=1) THEN
        PERFORM flow.refresh_activity(NEW.run_id,NEW.firing,NEW.attempt);
    END IF;
    RETURN NEW;
END $$;
DROP TRIGGER IF EXISTS step_activity ON flow.step;
CREATE TRIGGER step_activity AFTER INSERT OR UPDATE OF state ON flow.step
    FOR EACH ROW EXECUTE FUNCTION flow.step_activity();

CREATE OR REPLACE FUNCTION flow.activity_pause() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    subject uuid;
BEGIN
    IF TG_OP='DELETE' THEN subject:=OLD.run_id; ELSE subject:=NEW.run_id; END IF;
    WITH RECURSIVE lineage AS (
        SELECT run_id,parent_run,start_key,0 AS depth FROM flow.run WHERE run_id=subject
        UNION ALL
        SELECT p.run_id,p.parent_run,p.start_key,l.depth+1 FROM lineage l
          JOIN flow.run p ON p.run_id=l.parent_run WHERE l.depth < 8
    )
    UPDATE flow.timer t SET due_at=CASE WHEN flow.activity_waiting(t.run_id,t.execution,t.firing,t.attempt,t.kind)
        THEN 'infinity'::timestamptz ELSE clock_timestamp()+t.stall_ms*interval '1 millisecond' END
    FROM lineage l WHERE t.run_id=l.run_id AND t.stall_ms IS NOT NULL
      AND isfinite(t.due_at)=flow.activity_waiting(t.run_id,t.execution,t.firing,t.attempt,t.kind)
      AND (l.depth=0 OR t.kind='run_stall' OR EXISTS (SELECT 1 FROM lineage c WHERE c.parent_run=l.run_id
        AND c.start_key=concat('child:',t.run_id,':',t.execution,':',t.firing,':',t.attempt)));
    RETURN NULL;
END $$;

CREATE OR REPLACE FUNCTION flow.activity_waiting(subject uuid, generation integer, step_id bigint, try_no integer, clock_kind text)
RETURNS boolean LANGUAGE sql STABLE AS $$
    WITH RECURSIVE family AS (
        SELECT subject AS run_id,0 AS depth
        UNION ALL
        SELECT c.run_id,f.depth+1 FROM family f JOIN flow.run c ON c.parent_run=f.run_id
        WHERE f.depth<8 AND c.status IN ('running','waiting-budget') AND
            (f.depth>0 OR clock_kind='run_stall' OR c.start_key=concat('child:',subject,':',generation,':',step_id,':',try_no))
    )
    SELECT EXISTS (SELECT 1 FROM family f JOIN flow.run r USING(run_id)
        WHERE r.status='waiting-budget' OR EXISTS (SELECT 1 FROM flow.hold h WHERE h.run_id=f.run_id)
        OR ((f.depth>0 OR clock_kind='run_stall') AND (
            EXISTS (SELECT 1 FROM flow.timer w WHERE w.run_id=f.run_id AND w.execution=r.execution AND w.kind='retry')
            OR EXISTS (SELECT 1 FROM flow.step s WHERE s.run_id=f.run_id AND s.execution=r.execution AND s.state='queued'
                AND s.queue='wait' AND NOT EXISTS (SELECT 1 FROM flow.run c WHERE c.parent_run=f.run_id
                    AND c.start_key=concat('child:',s.run_id,':',s.execution,':',s.firing,':',s.attempt)))))
    )
$$;
DROP TRIGGER IF EXISTS activity_hold ON flow.hold;
CREATE TRIGGER activity_hold AFTER INSERT OR DELETE ON flow.hold FOR EACH ROW EXECUTE FUNCTION flow.activity_pause();
DROP TRIGGER IF EXISTS activity_budget ON flow.run;
CREATE TRIGGER activity_budget AFTER UPDATE OF status ON flow.run FOR EACH ROW
    WHEN (OLD.status IS DISTINCT FROM NEW.status AND (OLD.status='waiting-budget' OR NEW.status='waiting-budget'))
    EXECUTE FUNCTION flow.activity_pause();
DROP TRIGGER IF EXISTS activity_wait ON flow.step;
CREATE TRIGGER activity_wait AFTER INSERT OR UPDATE OF state ON flow.step FOR EACH ROW
    WHEN (NEW.queue='wait') EXECUTE FUNCTION flow.activity_pause();
DROP TRIGGER IF EXISTS activity_retry_start ON flow.timer;
CREATE TRIGGER activity_retry_start AFTER INSERT ON flow.timer FOR EACH ROW
    WHEN (NEW.kind='retry') EXECUTE FUNCTION flow.activity_pause();
DROP TRIGGER IF EXISTS activity_retry_end ON flow.timer;
CREATE TRIGGER activity_retry_end AFTER DELETE ON flow.timer FOR EACH ROW
    WHEN (OLD.kind='retry') EXECUTE FUNCTION flow.activity_pause();
DROP TRIGGER IF EXISTS activity_child ON flow.run;
CREATE TRIGGER activity_child AFTER INSERT ON flow.run FOR EACH ROW
    WHEN (NEW.parent_run IS NOT NULL) EXECUTE FUNCTION flow.activity_pause();
