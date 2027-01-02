CREATE OR REPLACE FUNCTION public.scarlett_api_run_admission_ulid_uuid(value text)
RETURNS uuid
LANGUAGE plpgsql
IMMUTABLE
STRICT
AS $$
DECLARE
    decoded bytea = decode(repeat('00', 16), 'hex');
    alphabet constant text = '0123456789ABCDEFGHJKMNPQRSTVWXYZ';
    symbol integer;
    digit integer;
    bit integer;
    target integer;
BEGIN
    IF length(value) <> 26 THEN
        RAISE EXCEPTION 'invalid ULID';
    END IF;
    FOR symbol IN 0..25 LOOP
        digit := strpos(alphabet, upper(substr(value, symbol + 1, 1))) - 1;
        IF digit < 0 THEN
            RAISE EXCEPTION 'invalid ULID';
        END IF;
        FOR bit IN 0..4 LOOP
            target := symbol * 5 + bit - 2;
            IF target >= 0 AND (digit & (1 << (4 - bit))) <> 0 THEN
                decoded := set_byte(
                    decoded,
                    target / 8,
                    get_byte(decoded, target / 8) | (1 << (7 - target % 8))
                );
            END IF;
        END LOOP;
    END LOOP;
    RETURN encode(decoded, 'hex')::uuid;
END
$$;

ALTER TABLE public.scarlett_api_runs
    ADD COLUMN IF NOT EXISTS flow_graph_digest bytea;

ALTER TABLE public.scarlett_api_runs
    ADD COLUMN IF NOT EXISTS started_by jsonb;

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conrelid = 'public.scarlett_api_runs'::regclass
          AND conname = 'scarlett_api_runs_flow_graph_digest_fkey'
    ) THEN
        ALTER TABLE public.scarlett_api_runs
            ADD CONSTRAINT scarlett_api_runs_flow_graph_digest_fkey
            FOREIGN KEY (flow_graph_digest) REFERENCES flow.graph(digest);
    END IF;
END
$$;

ALTER TABLE public.scarlett_api_runs
    DROP CONSTRAINT IF EXISTS scarlett_api_runs_flow_graph_digest_length;
ALTER TABLE public.scarlett_api_runs
    ADD CONSTRAINT scarlett_api_runs_flow_graph_digest_length
    CHECK (flow_graph_digest IS NULL OR octet_length(flow_graph_digest) = 32);
