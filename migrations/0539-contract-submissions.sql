CREATE TABLE IF NOT EXISTS public.factory_contract_submissions (
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    work_item_id text NOT NULL,
    version integer NOT NULL CHECK (version > 0),
    author_run_id text NOT NULL,
    author_id text NOT NULL,
    draft jsonb NOT NULL,
    expected_version integer NOT NULL CHECK (expected_version >= 0),
    decision text NOT NULL DEFAULT 'pending' CHECK (decision IN ('pending', 'approved', 'rejected')),
    reviewer_id text,
    reviewed_at timestamptz,
    PRIMARY KEY (org_id, factory_project_id, work_item_id, version),
    CHECK (reviewer_id IS NULL OR reviewer_id <> author_id)
);
