ALTER TABLE public.scarlett_post_merge_checks
    DROP CONSTRAINT IF EXISTS scarlett_post_merge_checks_check_kind_check,
    ADD CONSTRAINT scarlett_post_merge_checks_check_kind_check
        CHECK (check_kind IN ('specification', 'mutation', 'benchmark', 'fuzz_replay'));
