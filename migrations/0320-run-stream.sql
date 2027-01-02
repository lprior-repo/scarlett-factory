CREATE SCHEMA IF NOT EXISTS flow;

ALTER TABLE flow.run
    ADD COLUMN IF NOT EXISTS stream_head bigint NOT NULL DEFAULT 0 CHECK (stream_head >= 0);

CREATE TABLE IF NOT EXISTS flow.run_stream (
    run_id uuid NOT NULL,
    first_stream_seq bigint NOT NULL CHECK (first_stream_seq > 0),
    count integer NOT NULL CHECK (count > 0),
    execution integer NOT NULL CHECK (execution >= 0),
    first_record_seq bigint NOT NULL CHECK (first_record_seq >= 0),
    recorded_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (run_id, first_stream_seq),
    CONSTRAINT run_stream_run_fk FOREIGN KEY (run_id) REFERENCES flow.run ON DELETE CASCADE,
    CONSTRAINT run_stream_record_fk FOREIGN KEY (run_id, execution, first_record_seq)
        REFERENCES flow.record (run_id, execution, first_seq) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS run_stream_head ON flow.run_stream (run_id, first_stream_seq DESC);

WITH ordered AS (
    SELECT run_id, execution, first_seq, count,
           SUM(count) OVER (
               PARTITION BY run_id
               ORDER BY execution, first_seq
               ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW
           ) AS end_seq
    FROM flow.record
), ranges AS (
    SELECT run_id, end_seq - count + 1 AS first_stream_seq, count, execution, first_seq AS first_record_seq
    FROM ordered
)
INSERT INTO flow.run_stream (run_id, first_stream_seq, count, execution, first_record_seq)
SELECT run_id, first_stream_seq, count, execution, first_record_seq FROM ranges
ON CONFLICT (run_id, first_stream_seq) DO NOTHING;

UPDATE flow.run AS r
SET stream_head = COALESCE((
    SELECT MAX(rs.first_stream_seq + rs.count - 1)
    FROM flow.run_stream rs
    WHERE rs.run_id = r.run_id
), 0)
WHERE r.stream_head = 0;
