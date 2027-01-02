DO $$
DECLARE
    relation_name text;
BEGIN
    FOREACH relation_name IN ARRAY ARRAY[
        'scarlett_run_record_leases',
        'scarlett_run_log_records',
        'scarlett_run_platform_records',
        'scarlett_run_record_blobs'
    ] LOOP
        IF to_regclass('public.' || relation_name) IS NOT NULL
           AND to_regclass('public.retired_' || relation_name) IS NULL THEN
            EXECUTE format('ALTER TABLE public.%I RENAME TO %I', relation_name, 'retired_' || relation_name);
        END IF;
    END LOOP;
END $$;
