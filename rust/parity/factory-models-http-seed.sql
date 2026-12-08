-- Disposable-only fixture for the models HTTP oracle.
-- Inserts raw custom providers, credentials, and projects with plaintext API keys;
-- the Rust readiness migration encrypts them on startup.
BEGIN;
-- Organization credentials
INSERT INTO model_provider_credentials
  (id, org_id, user_id, provider, type, data, created_at, updated_at)
VALUES
  ('00000000-0000-4000-8000-000000000063', 'local', NULL, 'mastra-gateway', 'api_key',
   '{"type":"api_key","key":"catalog-oracle-synthetic-key"}'::json, now(), now());
-- User credentials
INSERT INTO model_provider_credentials
  (id, org_id, user_id, provider, type, data, created_at, updated_at)
VALUES
  ('00000000-0000-4000-8000-000000000064', 'local', 'local', 'mastra-gateway', 'api_key',
   '{"type":"api_key","key":"catalog-oracle-synthetic-key"}'::json, now(), now());
-- Organization custom provider
INSERT INTO custom_providers
  (id, org_id, created_by, provider_id, name, url, api_key, headers, models, created_at, updated_at)
VALUES
  ('00000000-0000-4000-8000-000000000065', 'local', 'local', 'offline-oracle-org', 'Offline Oracle org',
   'http://127.0.0.1:9/not-called', 'catalog-oracle-synthetic-key',
   '[{"name":"X-Oracle-Sensitive","value":"synthetic-secret-header"}]',
   '["synthetic-org-model"]', now(), now());
-- User custom provider
INSERT INTO user_custom_providers
  (id, org_id, user_id, created_by, provider_id, name, url, api_key, headers, models, created_at, updated_at)
VALUES
  ('00000000-0000-4000-8000-000000000066', 'local', 'local', 'local', 'offline-oracle-user', 'Offline Oracle user',
   'http://127.0.0.1:9/not-called', 'catalog-oracle-synthetic-key',
   '[{"name":"X-Oracle-Sensitive","value":"synthetic-secret-header"}]',
   '["synthetic-user-model"]', now(), now());
-- Organization project (factory scope)
INSERT INTO factory_projects
  (id, org_id, created_by, name, model_scope, created_at, updated_at)
VALUES
  ('00000000-0000-4000-8000-000000000067', 'local', 'local', 'Catalog oracle org', 'factory', now(), now());
-- User project (user scope)
INSERT INTO factory_projects
  (id, org_id, created_by, name, model_scope, created_at, updated_at)
VALUES
  ('00000000-0000-4000-8000-000000000068', 'local', 'local', 'Catalog oracle user', 'user', now(), now());
COMMIT;