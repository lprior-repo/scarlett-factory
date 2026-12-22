CREATE TABLE IF NOT EXISTS public.factory_verification_rejections (
    id uuid PRIMARY KEY,
    category text NOT NULL CHECK (category IN ('verification', 'receipt')),
    code text NOT NULL CHECK (code IN (
        'invalid_manifest', 'manifest_policy', 'required_test_missing',
        'required_test_ignored', 'required_test_failed', 'required_test_duplicate',
        'verification_failed', 'invalid_receipt', 'missing_binding',
        'invalid_signature', 'key_unavailable', 'policy', 'tree', 'authority',
        'author_mismatch', 'author_reviewer_conflict', 'stale', 'expiry',
        'identity_mismatch', 'mismatch', 'receipt_issue_failed'
    )),
    message text NOT NULL CHECK (length(message) BETWEEN 1 AND 256),
    task_id uuid,
    generation bigint,
    worker_id text CHECK (worker_id IS NULL OR length(worker_id) BETWEEN 1 AND 256),
    tree text CHECK (tree IS NULL OR length(tree) BETWEEN 1 AND 128),
    created_at timestamp with time zone NOT NULL,
    CHECK (
        (category = 'verification' AND code IN (
            'invalid_manifest', 'manifest_policy', 'required_test_missing',
            'required_test_ignored', 'required_test_failed', 'required_test_duplicate',
            'verification_failed'
        ))
        OR (category = 'receipt' AND code IN (
            'invalid_receipt', 'missing_binding', 'invalid_signature',
            'key_unavailable', 'policy', 'tree', 'authority', 'author_mismatch',
            'author_reviewer_conflict', 'stale', 'expiry', 'identity_mismatch',
            'mismatch', 'receipt_issue_failed'
        ))
    )
);
CREATE INDEX IF NOT EXISTS factory_verification_rejections_task_created_idx
    ON public.factory_verification_rejections (task_id, created_at DESC)
    WHERE task_id IS NOT NULL;
