CREATE TABLE IF NOT EXISTS public.scarlett_api_github_webhook_deliveries (
    org_id text NOT NULL,
    project_id text NOT NULL,
    delivery_id text NOT NULL,
    received_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (org_id, project_id, delivery_id)
);
