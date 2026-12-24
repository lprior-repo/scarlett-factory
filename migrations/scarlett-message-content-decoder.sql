CREATE OR REPLACE FUNCTION public.scarlett_message_content(message_content text)
RETURNS jsonb LANGUAGE plpgsql IMMUTABLE STRICT
SET search_path = pg_catalog
AS $fn$
BEGIN
    RETURN message_content::jsonb;
EXCEPTION WHEN data_exception THEN
    RETURN to_jsonb(message_content);
END;
$fn$;
