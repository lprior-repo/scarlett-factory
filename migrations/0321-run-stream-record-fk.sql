-- flow.run_stream points at flow.record (run_id, execution, first_record_seq).
-- ON DELETE CASCADE alone leaves the index rows stale whenever a record turn is
-- re-keyed: the FK then rejects the UPDATE of flow.record.first_seq instead of
-- keeping the stream index attached to the same turn. Cascade key changes too so
-- the index follows the record row; this is idempotent and safe to re-apply on
-- databases that already ran 0320-run-stream.sql.
ALTER TABLE flow.run_stream
    DROP CONSTRAINT IF EXISTS run_stream_record_fk;

ALTER TABLE flow.run_stream
    ADD CONSTRAINT run_stream_record_fk
    FOREIGN KEY (run_id, execution, first_record_seq)
    REFERENCES flow.record (run_id, execution, first_seq)
    ON DELETE CASCADE
    ON UPDATE CASCADE;
