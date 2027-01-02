CREATE TABLE IF NOT EXISTS public.factory_delivery_gates (
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    card_id uuid NOT NULL,
    token uuid NOT NULL,
    started_at timestamptz NOT NULL,
    finished_at timestamptz NOT NULL,
    passed boolean NOT NULL,
    PRIMARY KEY (org_id,factory_project_id,token),
    CHECK (finished_at >= started_at)
);
CREATE INDEX IF NOT EXISTS factory_delivery_gate_by_card ON public.factory_delivery_gates
    (org_id,factory_project_id,card_id,started_at,token);
