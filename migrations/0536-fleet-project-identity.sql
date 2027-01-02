DO $$ BEGIN
    IF to_regclass('public.scarlett_fleet_reservations') IS NOT NULL THEN
        ALTER TABLE public.scarlett_fleet_reservations ADD COLUMN IF NOT EXISTS project_id text;
    END IF;
    IF to_regclass('public.scarlett_fleet_waiting') IS NOT NULL THEN
        ALTER TABLE public.scarlett_fleet_waiting ADD COLUMN IF NOT EXISTS project_id text;
    END IF;
END $$;
