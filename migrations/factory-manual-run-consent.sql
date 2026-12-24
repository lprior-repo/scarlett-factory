CREATE TABLE IF NOT EXISTS public.factory_manual_run_consents (
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    decision_id uuid NOT NULL,
    delivery_generation integer NOT NULL,
    authorized_revision bigint NOT NULL,
    actor_id text NOT NULL,
    consumed_at timestamp with time zone,
    consumed_pending_start_id uuid,
    created_at timestamp with time zone NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (org_id, factory_project_id, decision_id, delivery_generation),
    FOREIGN KEY (decision_id) REFERENCES public.factory_deferred_decisions(id) ON DELETE CASCADE
);
ALTER TABLE public.factory_manual_run_consents
    ADD COLUMN IF NOT EXISTS prepared_revision bigint;
CREATE INDEX IF NOT EXISTS factory_manual_run_consents_unconsumed_idx
    ON public.factory_manual_run_consents (org_id, factory_project_id, decision_id)
    WHERE consumed_at IS NULL;
ALTER TABLE public.factory_pending_starts
    ADD COLUMN IF NOT EXISTS failure_code text,
    ADD COLUMN IF NOT EXISTS last_error text;
