CREATE INDEX IF NOT EXISTS scarlett_post_merge_checks_card_lookup ON public.scarlett_post_merge_checks (org_id,project_id,work_item_id,merge_order DESC);
CREATE INDEX IF NOT EXISTS scarlett_post_merge_checks_commit_lookup ON public.scarlett_post_merge_checks (org_id,project_id,merge_commit_sha,merge_order DESC);
