DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conrelid = 'public.factory_verification_rejections'::regclass
          AND conname = 'factory_verification_rejections_holdout_clause'
    ) THEN
        ALTER TABLE public.factory_verification_rejections
            ADD COLUMN IF NOT EXISTS clause text,
            DROP CONSTRAINT IF EXISTS factory_verification_rejections_category_code_v3,
            ADD CONSTRAINT factory_verification_rejections_category_code_v3 CHECK (
                (category = 'verification' AND code IN (
                    'invalid_manifest', 'manifest_policy', 'required_test_missing',
                    'required_test_ignored', 'required_test_failed', 'required_test_duplicate',
                    'holdout_failed', 'verification_failed', 'formatting_failed', 'tests_filtered',
                    'tests_empty', 'tests_ignored', 'compile_only', 'review_incomplete_unavailable',
                    'review_incomplete_timeout', 'review_incomplete_malformed',
                    'separate_policy_review', 'policy_comparison_failed'
                ))
                OR (category = 'receipt' AND code IN (
                    'invalid_receipt', 'missing_binding', 'invalid_signature', 'key_unavailable',
                    'policy', 'tree', 'authority', 'author_mismatch', 'author_reviewer_conflict',
                    'stale', 'expiry', 'identity_mismatch', 'mismatch', 'receipt_issue_failed'
                ))
            ),
            ADD CONSTRAINT factory_verification_rejections_holdout_clause CHECK (
                CASE WHEN code = 'holdout_failed' THEN
                    clause IS NOT NULL AND clause ~ '^[a-zA-Z0-9_.-]{1,64}$'
                    AND task_id IS NOT NULL AND generation IS NOT NULL AND tree IS NOT NULL
                ELSE clause IS NULL END
            );
    END IF;
END
$$;

CREATE UNIQUE INDEX IF NOT EXISTS factory_verification_holdout_miss_unique
    ON public.factory_verification_rejections (task_id, generation, tree, clause)
    WHERE code = 'holdout_failed';
