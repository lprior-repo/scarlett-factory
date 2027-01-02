ALTER TABLE flow.run_stream ADD COLUMN IF NOT EXISTS record_offset integer NOT NULL DEFAULT 0 CHECK (record_offset >= 0);

CREATE TABLE IF NOT EXISTS flow.run_stream_checkpoint (
    run_id uuid NOT NULL REFERENCES flow.run ON DELETE CASCADE,
    stream_seq bigint NOT NULL CHECK (stream_seq > 0),
    execution integer NOT NULL CHECK (execution >= 0),
    firing bigint NOT NULL,
    attempt integer NOT NULL,
    PRIMARY KEY (run_id, stream_seq),
    UNIQUE (run_id, execution, firing, attempt)
);
