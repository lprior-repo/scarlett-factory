CREATE TABLE IF NOT EXISTS public.gitlab_notification_deliveries (
    subscription_id uuid NOT NULL REFERENCES public.integration_subscriptions (id) ON DELETE CASCADE,
    delivery_id text NOT NULL,
    PRIMARY KEY (subscription_id, delivery_id)
);

CREATE TABLE IF NOT EXISTS public.gitlab_notification_delivery_backfill (
    version integer PRIMARY KEY,
    installed_at timestamptz NOT NULL DEFAULT now()
);

DO $$
BEGIN
    INSERT INTO public.gitlab_notification_delivery_backfill (version)
    VALUES (1)
    ON CONFLICT (version) DO NOTHING;

    IF FOUND THEN
        INSERT INTO public.gitlab_notification_deliveries (subscription_id, delivery_id)
        SELECT DISTINCT i.id,
               identities.delivery_id
        FROM public.integration_subscriptions i
        JOIN public.scarlett_notifications n
          ON n."threadId" = i.thread_id
         AND n."resourceId" = i.resource_id
         AND n."agentId" = 'code-agent'
         AND n.source = 'gitlab'
        CROSS JOIN LATERAL (
            VALUES (n."sourceId"), (n.metadata->>'deliveryId')
        ) AS identities(delivery_id)
        WHERE i.integration_id = 'gitlab'
          AND identities.delivery_id IS NOT NULL
          AND identities.delivery_id <> ''
          AND n."coalesceKey" = 'gitlab:' || (i.data->>'host') || ':'
              || (i.data->>'projectId') || ':merge-request:' || (i.data->>'changeRequestId')
          AND n."dedupeKey" = n."sourceId" || ':' || COALESCE(i.session_id, 'null') || ':' || i.thread_id
        ON CONFLICT (subscription_id, delivery_id) DO NOTHING;
    END IF;
END;
$$;
