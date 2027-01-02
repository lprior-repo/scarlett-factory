DO $$
DECLARE
    relation_name text;
    live_name text;
    retired_name text;
    live_empty boolean;
    retired_empty boolean;
    identical boolean;
BEGIN
    FOREACH relation_name IN ARRAY ARRAY[
        'scarlett_run_record_leases',
        'scarlett_run_log_records',
        'scarlett_run_platform_records',
        'scarlett_run_record_blobs'
    ] LOOP
        live_name := 'public.' || relation_name;
        retired_name := 'public.retired_' || relation_name;
        IF to_regclass(live_name) IS NULL THEN
            CONTINUE;
        END IF;
        IF to_regclass(retired_name) IS NULL THEN
            EXECUTE format('ALTER TABLE public.%I RENAME TO %I', relation_name, 'retired_' || relation_name);
            CONTINUE;
        END IF;
        EXECUTE format('LOCK TABLE public.%I, public.%I IN ACCESS EXCLUSIVE MODE',
            relation_name, 'retired_' || relation_name);
        EXECUTE format('SELECT NOT EXISTS (SELECT 1 FROM public.%I)', relation_name) INTO live_empty;
        EXECUTE format('SELECT NOT EXISTS (SELECT 1 FROM public.%I)', 'retired_' || relation_name) INTO retired_empty;
        EXECUTE format(
            'SELECT NOT EXISTS (SELECT x::text FROM public.%1$I x EXCEPT ALL SELECT y::text FROM public.%2$I y)
                AND NOT EXISTS (SELECT y::text FROM public.%2$I y EXCEPT ALL SELECT x::text FROM public.%1$I x)',
            relation_name, 'retired_' || relation_name)
            INTO identical;
        IF live_empty OR identical THEN
            EXECUTE format('DROP TABLE public.%I', relation_name);
        ELSIF retired_empty THEN
            EXECUTE format('DROP TABLE public.%I', 'retired_' || relation_name);
            EXECUTE format('ALTER TABLE public.%I RENAME TO %I', relation_name, 'retired_' || relation_name);
        ELSE
            RAISE EXCEPTION 'cannot retire % : both % and retired_% hold differing rows; reconcile them manually before migrating',
                relation_name, relation_name, relation_name
                USING ERRCODE = 'duplicate_table';
        END IF;
    END LOOP;
END $$;
