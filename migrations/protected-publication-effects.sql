CREATE TABLE IF NOT EXISTS public.scarlett_protected_publication_effects (
    effect_id text PRIMARY KEY CHECK (effect_id ~ '^[0-9a-f]{64}$'),
    task_id text NOT NULL,
    generation bigint NOT NULL CHECK (generation > 0),
    repository text NOT NULL,
    destination text NOT NULL,
    candidate_branch text NOT NULL,
    expected_previous text NOT NULL,
    tree text NOT NULL,
    candidate_commit text,
    commit_timestamp bigint NOT NULL DEFAULT extract(epoch FROM clock_timestamp())::bigint,
    message text NOT NULL,
    author_id text NOT NULL,
    approver_id text NOT NULL,
    outcome text NOT NULL CHECK (outcome IN ('prepared', 'published')),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    published_at timestamptz,
    CHECK ((outcome = 'prepared' AND published_at IS NULL) OR
           (outcome = 'published' AND published_at IS NOT NULL AND candidate_commit IS NOT NULL))
);
