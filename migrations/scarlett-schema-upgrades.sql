-- One row per named schema upgrade this database has received. Rows are only
-- ever added. A server that finds a name it does not know refuses to start,
-- because the schema was changed by a newer server.
CREATE TABLE public.scarlett_schema_upgrades (
    sequence integer GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    name text NOT NULL UNIQUE,
    checksum text NOT NULL,
    applied_at timestamptz NOT NULL DEFAULT now(),
    server_version text NOT NULL
);

CREATE FUNCTION public.scarlett_schema_upgrades_append_only() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog AS $$
BEGIN
    RAISE EXCEPTION 'scarlett_schema_upgrades is append-only';
END;
$$;

CREATE TRIGGER scarlett_schema_upgrades_append_only
    BEFORE UPDATE OR DELETE OR TRUNCATE ON public.scarlett_schema_upgrades
    FOR EACH STATEMENT EXECUTE FUNCTION public.scarlett_schema_upgrades_append_only();
