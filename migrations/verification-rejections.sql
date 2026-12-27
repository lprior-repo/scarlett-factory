CREATE TABLE IF NOT EXISTS public.factory_verification_rejections (
    id uuid PRIMARY KEY,
    category text NOT NULL CHECK (category IN ('verification', 'receipt')),
    code text NOT NULL,
    message text NOT NULL CHECK (length(message) BETWEEN 1 AND 256),
    task_id uuid,
    generation bigint,
    worker_id text CHECK (worker_id IS NULL OR length(worker_id) BETWEEN 1 AND 256),
    tree text CHECK (tree IS NULL OR length(tree) BETWEEN 1 AND 128),
    created_at timestamp with time zone NOT NULL
);
DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conrelid = 'public.factory_verification_rejections'::regclass
          AND conname = 'factory_verification_rejections_category_code_v3'
    ) THEN
        ALTER TABLE public.factory_verification_rejections
            DROP CONSTRAINT IF EXISTS factory_verification_rejections_code_check,
            DROP CONSTRAINT IF EXISTS factory_verification_rejections_check,
            DROP CONSTRAINT IF EXISTS factory_verification_rejections_category_code_v2,
            ADD CONSTRAINT factory_verification_rejections_category_code_v3 CHECK (
                (category = 'verification' AND code IN (
                    'invalid_manifest', 'manifest_policy', 'required_test_missing',
                    'required_test_ignored', 'required_test_failed', 'required_test_duplicate',
                    'verification_failed', 'formatting_failed', 'tests_filtered', 'tests_empty', 'tests_ignored', 'compile_only',
                    'review_incomplete_unavailable', 'review_incomplete_timeout', 'review_incomplete_malformed',
                    'separate_policy_review', 'policy_comparison_failed'
                ))
                OR (category = 'receipt' AND code IN (
                    'invalid_receipt', 'missing_binding', 'invalid_signature', 'key_unavailable',
                    'policy', 'tree', 'authority', 'author_mismatch', 'author_reviewer_conflict',
                    'stale', 'expiry', 'identity_mismatch', 'mismatch', 'receipt_issue_failed'
                ))
            );
    END IF;
END
$$;
CREATE INDEX IF NOT EXISTS factory_verification_rejections_task_created_idx
    ON public.factory_verification_rejections (task_id, created_at DESC)
    WHERE task_id IS NOT NULL;
