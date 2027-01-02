ALTER TABLE scarlett_knowledge_sequence_items
    ADD COLUMN IF NOT EXISTS occurred_at_ms BIGINT GENERATED ALWAYS AS (
        trunc(extract(epoch FROM (occurred_at AT TIME ZONE 'UTC')) * 1000)::bigint
    ) STORED;

CREATE INDEX IF NOT EXISTS scarlett_knowledge_sequence_items_ms_idx
    ON scarlett_knowledge_sequence_items (org_id, project_id, instance_key, sequence_id, occurred_at_ms DESC, id DESC);
