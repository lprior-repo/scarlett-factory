CREATE TABLE IF NOT EXISTS public.factory_board_run_change_requests (
    binding_id uuid PRIMARY KEY REFERENCES public.factory_run_bindings(id) ON DELETE CASCADE,
    org_id text NOT NULL,
    project_id text NOT NULL,
    source_id uuid NOT NULL REFERENCES public.factory_work_item_sources(id) ON DELETE CASCADE,
    provider text NOT NULL CHECK (provider IN ('github', 'gitlab')),
    repository_id bigint NOT NULL CHECK (repository_id > 0),
    number bigint NOT NULL CHECK (number > 0),
    request_url text NOT NULL,
    merge_head text,
    merged_sha text,
    issue_updated boolean NOT NULL DEFAULT false,
    CHECK (merge_head IS NULL OR merge_head ~ '^[0-9a-f]{40}([0-9a-f]{24})?$'),
    CHECK (merged_sha IS NULL OR merged_sha = merge_head),
    CHECK (merged_sha IS NULL OR merged_sha ~ '^[0-9a-f]{40}([0-9a-f]{24})?$'),
    CHECK (NOT issue_updated OR merged_sha IS NOT NULL),
    UNIQUE (org_id, project_id, provider, repository_id, number, source_id)
);
