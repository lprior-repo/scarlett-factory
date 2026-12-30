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

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1
        FROM pg_constraint
        WHERE conrelid = 'public.scarlett_protected_publication_effects'::regclass
          AND conname = 'scarlett_protected_publication_effects_nonblank_actors_check'
    ) THEN
        ALTER TABLE public.scarlett_protected_publication_effects
            ADD CONSTRAINT scarlett_protected_publication_effects_nonblank_actors_check
            CHECK (author_id !~ '^[[:space:]]*$' AND approver_id !~ '^[[:space:]]*$');
    END IF;
END;
$$;

CREATE UNIQUE INDEX IF NOT EXISTS scarlett_protected_publication_effects_task_gen_published_uidx
    ON public.scarlett_protected_publication_effects (task_id, generation)
    WHERE outcome = 'published';

CREATE OR REPLACE FUNCTION public.scarlett_protected_publication_effects_guard()
RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog
AS $$
BEGIN
    IF OLD.outcome = 'published' THEN
        IF TG_OP = 'UPDATE' AND OLD IS NOT DISTINCT FROM NEW THEN
            RETURN NEW;
        END IF;

        IF TG_OP = 'DELETE' THEN
            RAISE EXCEPTION 'published effect is terminal and cannot be deleted'
                USING ERRCODE = 'check_violation';
        END IF;

        RAISE EXCEPTION 'published effect is terminal and immutable'
            USING ERRCODE = 'check_violation';
    END IF;

    IF TG_OP = 'DELETE' THEN
        RETURN OLD;
    END IF;
    RETURN NEW;
END;
$$;

DROP TRIGGER IF EXISTS scarlett_protected_publication_effects_guard
    ON public.scarlett_protected_publication_effects;

CREATE TRIGGER scarlett_protected_publication_effects_guard
    BEFORE UPDATE OR DELETE ON public.scarlett_protected_publication_effects
    FOR EACH ROW
    EXECUTE FUNCTION public.scarlett_protected_publication_effects_guard();
