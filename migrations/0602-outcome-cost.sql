ALTER TABLE public.scarlett_post_merge_checks ADD COLUMN IF NOT EXISTS board_card_id uuid;
CREATE INDEX IF NOT EXISTS scarlett_checks_by_card ON public.scarlett_post_merge_checks
    (org_id,project_id,board_card_id,merge_order DESC);
