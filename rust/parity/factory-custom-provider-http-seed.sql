-- Disposable-only fixture for the custom-provider HTTP oracle.
-- Inserts raw custom provider rows with plaintext API keys;
-- the Rust readiness migration encrypts them on startup.
BEGIN;
-- Org-scoped custom provider
INSERT INTO custom_providers
  (id, org_id, created_by, provider_id, name, url, api_key, headers, models, created_at, updated_at)
VALUES
  ('00000000-0000-4000-8000-000000000060', 'local', 'local', 'offline-http-org', 'Offline HTTP org',
   'http://127.0.0.1:9/not-called', 'custom-http-synthetic-key',
   '[{"name":"X-Oracle-Sensitive","value":"custom-http-synthetic-secret-header"},{"name":"X-Oracle-Visible","value":"custom-http-visible-header"}]',
   '["synthetic-org-model"]', now(), now());
-- User-scoped custom provider
INSERT INTO user_custom_providers
  (id, org_id, user_id, created_by, provider_id, name, url, api_key, headers, models, created_at, updated_at)
VALUES
  ('00000000-0000-4000-8000-000000000061', 'local', 'local', 'local', 'offline-http-user', 'Offline HTTP user',
   'http://127.0.0.1:9/not-called', 'custom-http-synthetic-key',
   '[{"name":"X-Oracle-Sensitive","value":"custom-http-synthetic-secret-header"},{"name":"X-Oracle-Visible","value":"custom-http-visible-header"}]',
   '["synthetic-user-model"]', now(), now());
-- Keyless user-scoped custom provider
INSERT INTO user_custom_providers
  (id, org_id, user_id, created_by, provider_id, name, url, api_key, headers, models, created_at, updated_at)
VALUES
  ('00000000-0000-4000-8000-000000000062', 'local', 'local', 'local', 'offline-http-keyless', 'Offline HTTP keyless',
   'https://example.invalid/v1', NULL,
   '[{"name":"X-Oracle-Sensitive","value":"custom-http-synthetic-secret-header"},{"name":"X-Oracle-Visible","value":"custom-http-visible-header"}]',
   '["synthetic-keyless-model"]', now(), now());
COMMIT;