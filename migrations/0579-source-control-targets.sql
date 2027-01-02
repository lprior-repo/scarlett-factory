ALTER TABLE public.scarlett_api_run_pull_requests ADD COLUMN IF NOT EXISTS approved_target jsonb;
ALTER TABLE public.factory_board_run_change_requests ADD COLUMN IF NOT EXISTS approved_target jsonb, ADD COLUMN IF NOT EXISTS delivery_error text;
