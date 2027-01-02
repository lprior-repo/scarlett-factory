ALTER TABLE public.factory_board_run_change_requests
    ADD COLUMN IF NOT EXISTS published_branch text,
    ADD COLUMN IF NOT EXISTS publication_run_id text;

UPDATE public.factory_board_run_change_requests a
SET published_branch = r.branch
FROM public.factory_run_bindings r
WHERE r.id = a.binding_id AND a.published_branch IS NULL;

CREATE UNIQUE INDEX IF NOT EXISTS factory_github_candidate_publication_idx
    ON public.factory_board_run_change_requests (org_id, project_id, repository_id, number)
    WHERE provider = 'github' AND publication_run_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS factory_board_candidate_head_lookup_idx
    ON public.factory_board_run_change_requests (org_id, project_id, provider, repository_id, number);
