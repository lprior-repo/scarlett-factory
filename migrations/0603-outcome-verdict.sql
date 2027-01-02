ALTER TABLE public.scarlett_post_merge_checks ADD COLUMN IF NOT EXISTS expected_delta double precision;
ALTER TABLE public.scarlett_post_merge_checks ADD COLUMN IF NOT EXISTS outcome_change double precision;
ALTER TABLE public.scarlett_post_merge_checks ADD COLUMN IF NOT EXISTS settled_at timestamptz;
UPDATE public.scarlett_post_merge_checks SET
    before_value=CASE WHEN jsonb_typeof(result->'before')='number' THEN (result->>'before')::float8 END,
    after_value=COALESCE(measurement,CASE WHEN jsonb_typeof(result->'after')='number' THEN (result->>'after')::float8 END),
    failure_reason=result->>'reason',settled_at=updated_at,
    link_status=CASE WHEN work_item_id IS NULL THEN 'missing_work_item' WHEN objective_id IS NULL THEN 'missing_goal'
        WHEN key_result_id IS NULL THEN 'missing_key_result' WHEN result->'before' IS NULL THEN 'missing_telemetry' ELSE 'linked' END
    WHERE settled_at IS NULL AND status IN ('passed','failed','skipped');
