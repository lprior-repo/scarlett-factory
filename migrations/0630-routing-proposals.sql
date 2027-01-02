ALTER TABLE public.factory_monthly_routing
    ADD COLUMN IF NOT EXISTS proposal_id uuid NOT NULL DEFAULT gen_random_uuid(),
    ADD COLUMN IF NOT EXISTS revision bigint NOT NULL DEFAULT 1 CHECK (revision > 0),
    ADD COLUMN IF NOT EXISTS period_start timestamptz,
    ADD COLUMN IF NOT EXISTS incumbent text CHECK (incumbent IN ('cheap','mid','smart')),
    ADD COLUMN IF NOT EXISTS comparisons jsonb NOT NULL DEFAULT '[]' CHECK (jsonb_typeof(comparisons)='array'),
    ADD COLUMN IF NOT EXISTS decision text NOT NULL DEFAULT 'pending' CHECK (decision IN ('pending','accepted','rejected')),
    ADD COLUMN IF NOT EXISTS decided_by text,
    ADD COLUMN IF NOT EXISTS decided_at timestamptz;
CREATE UNIQUE INDEX IF NOT EXISTS factory_monthly_proposal_id ON public.factory_monthly_routing (proposal_id);
