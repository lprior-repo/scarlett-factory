CREATE TABLE IF NOT EXISTS public.clarity_interviews (
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    id uuid NOT NULL,
    owner_id text NOT NULL,
    revision integer NOT NULL CHECK (revision > 0),
    draft jsonb NOT NULL,
    readback jsonb,
    approved_at timestamptz,
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (org_id, factory_project_id, id),
    CHECK (approved_at IS NULL OR readback IS NOT NULL)
);
CREATE INDEX IF NOT EXISTS clarity_interviews_owner ON public.clarity_interviews
    (org_id, factory_project_id, owner_id, updated_at DESC, id);
CREATE TABLE IF NOT EXISTS public.clarity_messages (
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    owner_id text NOT NULL,
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    asked_at timestamptz NOT NULL DEFAULT now(),
    topic jsonb NOT NULL,
    links jsonb NOT NULL,
    PRIMARY KEY (org_id, factory_project_id, id)
);
CREATE INDEX IF NOT EXISTS clarity_messages_by_owner ON public.clarity_messages
    (org_id, owner_id, asked_at DESC, id);
