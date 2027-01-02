CREATE SEQUENCE IF NOT EXISTS public.scarlett_check_position AS bigint;
ALTER TABLE public.scarlett_post_merge_checks ADD COLUMN IF NOT EXISTS merge_order bigint;
WITH history AS (
    SELECT id, -row_number() OVER (ORDER BY created_at DESC,id DESC) AS position
    FROM public.scarlett_post_merge_checks WHERE merge_order IS NULL
)
UPDATE public.scarlett_post_merge_checks c SET merge_order=h.position FROM history h WHERE c.id=h.id;
ALTER TABLE public.scarlett_post_merge_checks ALTER COLUMN merge_order SET DEFAULT nextval('public.scarlett_check_position');
ALTER TABLE public.scarlett_post_merge_checks ALTER COLUMN merge_order SET NOT NULL;
CREATE INDEX IF NOT EXISTS scarlett_post_merge_checks_order ON public.scarlett_post_merge_checks
    (org_id,project_id,objective_id,key_result_id,merge_order) WHERE status IN ('pending','running');
