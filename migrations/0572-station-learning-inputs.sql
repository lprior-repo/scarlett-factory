ALTER TABLE public.scarlett_post_merge_checks
    ADD COLUMN IF NOT EXISTS verified_repository text,
    ADD COLUMN IF NOT EXISTS verified_branch text,
    ADD COLUMN IF NOT EXISTS station_lane text,
    ADD COLUMN IF NOT EXISTS outcome_input jsonb,
    ADD COLUMN IF NOT EXISTS source_repository_id text,
    ADD COLUMN IF NOT EXISTS baseline_revision text;

CREATE OR REPLACE FUNCTION public.keep_outcome_check_inputs()
RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF ROW(OLD.org_id,OLD.project_id,OLD.run_id,OLD.work_item_id,OLD.objective_id,OLD.key_result_id,
           OLD.merge_commit_sha,OLD.check_kind,OLD.outcome_input,OLD.source_repository_id,OLD.baseline_revision,OLD.verified_repository,OLD.verified_branch)
       IS DISTINCT FROM
       ROW(NEW.org_id,NEW.project_id,NEW.run_id,NEW.work_item_id,NEW.objective_id,NEW.key_result_id,
           NEW.merge_commit_sha,NEW.check_kind,NEW.outcome_input,NEW.source_repository_id,NEW.baseline_revision,NEW.verified_repository,NEW.verified_branch)
    THEN RAISE EXCEPTION 'queued outcome check inputs are immutable' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END;
$$;
DROP TRIGGER IF EXISTS scarlett_check_frozen ON public.scarlett_post_merge_checks;
CREATE TRIGGER scarlett_check_frozen BEFORE UPDATE ON public.scarlett_post_merge_checks
FOR EACH ROW EXECUTE FUNCTION public.keep_outcome_check_inputs();
