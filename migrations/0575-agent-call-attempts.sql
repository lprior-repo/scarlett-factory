CREATE TABLE IF NOT EXISTS factory_agent_call_attempts (
    position_id uuid NOT NULL,
    attempt smallint NOT NULL CHECK (attempt BETWEEN 0 AND 10),
    call_id uuid NOT NULL UNIQUE,
    wire_digest bytea NOT NULL CHECK (octet_length(wire_digest) = 32),
    rejected_at timestamptz,
    PRIMARY KEY (position_id, attempt)
);

