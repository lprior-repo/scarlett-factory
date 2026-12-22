BEGIN;
DELETE FROM integration_subscriptions WHERE id IN ('f0000000-0000-4000-8000-000000000001', 'f0000000-0000-4000-8000-000000000002');
INSERT INTO integration_subscriptions
  (id, integration_id, org_id, target_key, session_id, resource_id, thread_id, status, data, created_at, updated_at)
VALUES
  ('f0000000-0000-4000-8000-000000000001', 'gitlab', 'local',
   'change-request:gitlab:gitlab.example:' || :'project' || ':42', :'session', NULL, :'thread',
   'subscribed', '{"host":"gitlab.example","projectPath":"acme/alpha","changeRequestId":"42"}',
   '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
  ('f0000000-0000-4000-8000-000000000002', 'gitlab', 'local',
   'change-request:gitlab:gitlab.example:' || :'project' || ':99', :'resource', NULL, :'thread',
   'subscribed', '{"host":"gitlab.example","projectPath":"acme/beta","changeRequestId":"99"}',
   '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
COMMIT;
