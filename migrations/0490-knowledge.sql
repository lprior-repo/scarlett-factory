DO $$
BEGIN
    IF EXISTS (
        SELECT 1
        FROM pg_attribute a
        LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum
        WHERE a.attrelid = 'scarlett_knowledge_sequence_items'::regclass
          AND a.attname = 'occurred_at_ms'
          AND NOT a.attisdropped
          AND pg_get_expr(d.adbin, d.adrelid) LIKE '%trunc(%'
    ) THEN
        ALTER TABLE scarlett_knowledge_sequence_items
            DROP COLUMN occurred_at_ms;
        ALTER TABLE scarlett_knowledge_sequence_items
            ADD COLUMN occurred_at_ms BIGINT GENERATED ALWAYS AS (
                floor(extract(epoch FROM (occurred_at AT TIME ZONE 'UTC')) * 1000)::bigint
            ) STORED;
    ELSIF NOT EXISTS (
        SELECT 1
        FROM pg_attribute
        WHERE attrelid = 'scarlett_knowledge_sequence_items'::regclass
          AND attname = 'occurred_at_ms'
          AND NOT attisdropped
    ) THEN
        ALTER TABLE scarlett_knowledge_sequence_items
            ADD COLUMN occurred_at_ms BIGINT GENERATED ALWAYS AS (
                floor(extract(epoch FROM (occurred_at AT TIME ZONE 'UTC')) * 1000)::bigint
            ) STORED;
    END IF;
END $$;

CREATE INDEX IF NOT EXISTS scarlett_knowledge_sequence_items_ms_idx
    ON scarlett_knowledge_sequence_items (org_id, project_id, instance_key, sequence_id, occurred_at_ms DESC, id DESC);
