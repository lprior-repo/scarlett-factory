DO $$
BEGIN
    IF to_regclass('public.factory_scheduled_reports') IS NOT NULL THEN
        ALTER TABLE public.factory_scheduled_reports
            DROP CONSTRAINT IF EXISTS factory_scheduled_reports_report_kind_check,
            ADD CONSTRAINT factory_scheduled_reports_report_kind_check
                CHECK (report_kind IN ('hourly','daily','weekly','monthly','quarterly'));
    END IF;
END $$;
