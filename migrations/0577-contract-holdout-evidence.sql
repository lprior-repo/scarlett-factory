ALTER TABLE public.factory_verification_rejections
    DROP CONSTRAINT IF EXISTS factory_verification_rejections_holdout_clause,
    ADD CONSTRAINT factory_verification_rejections_holdout_clause CHECK (
        CASE WHEN code = 'holdout_failed' THEN
            clause IS NOT NULL AND (clause ~ '^[a-zA-Z0-9_.-]{1,64}$' OR clause ~ '^contract:[0-9a-f]{64}$')
            AND task_id IS NOT NULL AND generation IS NOT NULL AND tree IS NOT NULL
        ELSE clause IS NULL END
    );
