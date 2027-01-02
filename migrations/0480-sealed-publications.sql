ALTER TABLE flow.effect_receipt ADD COLUMN IF NOT EXISTS parent text;

ALTER TABLE flow.effect_receipt ADD COLUMN IF NOT EXISTS objects bytea;

ALTER TABLE flow.effect_receipt ALTER COLUMN parent DROP NOT NULL;

ALTER TABLE flow.effect_receipt ALTER COLUMN objects DROP NOT NULL;

DO $$
DECLARE
    legacy record;
BEGIN
    FOR legacy IN
        SELECT conname FROM pg_constraint
        WHERE conrelid = 'flow.effect_receipt'::regclass
          AND contype = 'c'
          AND conname IN ('effect_receipt_parent_check', 'effect_receipt_objects_check')
    LOOP
        EXECUTE format('ALTER TABLE flow.effect_receipt DROP CONSTRAINT %I', legacy.conname);
    END LOOP;
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conrelid = 'flow.effect_receipt'::regclass
          AND conname = 'effect_receipt_parent_format'
    ) THEN
        ALTER TABLE flow.effect_receipt
            ADD CONSTRAINT effect_receipt_parent_format
            CHECK (parent IS NULL OR parent ~ '^([0-9a-f]{40}|[0-9a-f]{64})$');
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conrelid = 'flow.effect_receipt'::regclass
          AND conname = 'effect_receipt_objects_size'
    ) THEN
        ALTER TABLE flow.effect_receipt
            ADD CONSTRAINT effect_receipt_objects_size
            CHECK (octet_length(objects) <= 67108864);
    END IF;
END;
$$;
