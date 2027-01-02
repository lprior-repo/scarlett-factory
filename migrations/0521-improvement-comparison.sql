ALTER TABLE public.factory_improvement_decisions ADD COLUMN IF NOT EXISTS metric text;
ALTER TABLE public.factory_improvement_decisions ADD COLUMN IF NOT EXISTS baseline_from timestamptz;
ALTER TABLE public.factory_improvement_decisions ADD COLUMN IF NOT EXISTS baseline_percent double precision;
