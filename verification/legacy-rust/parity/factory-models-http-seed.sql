BEGIN;
INSERT INTO model_provider_credentials
  (id, org_id, user_id, provider, type, data, created_at, updated_at)
VALUES
  ('00000000-0000-4000-8000-000000000063', 'local', NULL, 'scarlett-gateway', 'api_key',
   '{"type":"api_key","key":"catalog-oracle-synthetic-key"}'::json, now(), now());
INSERT INTO model_provider_credentials
  (id, org_id, user_id, provider, type, data, created_at, updated_at)
VALUES
  ('00000000-0000-4000-8000-000000000064', 'local', 'local', 'scarlett-gateway', 'api_key',
   '{"type":"api_key","key":"catalog-oracle-synthetic-key"}'::json, now(), now());
INSERT INTO custom_providers
  (id, org_id, created_by, provider_id, name, url, api_key, headers, last_check, models, created_at, updated_at)
VALUES
  ('00000000-0000-4000-8000-000000000065', 'local', 'local', 'offline-oracle-org', 'Offline Oracle org',
   'http://127.0.0.1:9/not-called', 'catalog-oracle-synthetic-key',
   '[{"name":"X-Oracle-Sensitive","value":"synthetic-secret-header","secret":true},{"name":"X-Oracle-Visible","value":"catalog-oracle-visible-header","secret":false}]',
   '{"at":"2026-01-02T03:04:05.000Z","ok":true}',
   '["synthetic-org-model"]', now(), now());
INSERT INTO user_custom_providers
  (id, org_id, user_id, created_by, provider_id, name, url, api_key, headers, last_check, models, created_at, updated_at)
VALUES
  ('00000000-0000-4000-8000-000000000066', 'local', 'local', 'local', 'offline-oracle-user', 'Offline Oracle user',
   'http://127.0.0.1:9/not-called', 'catalog-oracle-synthetic-key',
   '[{"name":"X-Oracle-Sensitive","value":"synthetic-secret-header","secret":true},{"name":"X-Oracle-Visible","value":"catalog-oracle-visible-header","secret":false}]',
   '{"at":"2026-01-02T03:04:05.000Z","ok":true}',
   '["synthetic-user-model"]', now(), now());
INSERT INTO factory_projects
  (id, org_id, created_by, name, model_scope, created_at, updated_at)
VALUES
  ('00000000-0000-4000-8000-000000000067', 'local', 'local', 'Catalog oracle org', 'factory', now(), now());
INSERT INTO factory_projects
  (id, org_id, created_by, name, model_scope, created_at, updated_at)
VALUES
  ('00000000-0000-4000-8000-000000000068', 'local', 'local', 'Catalog oracle user', 'user', now(), now());
COMMIT;
