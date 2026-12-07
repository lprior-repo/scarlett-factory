# Verbatim SQL from factory-models-fixtures.sql. Usage: . sql/factory-models-fixtures.sh; factory_models_fixtures_sql | psql ...
factory_models_fixtures_sql() {
  cat <<'SQL'
-- Disposable-only fixture. The app migrates these fake plaintext values into the
-- configured FactorySecretEncryption envelope on its next storage initialization.
BEGIN;
INSERT INTO factory_projects (id,org_id,created_by,name,model_scope,created_at,updated_at)
VALUES ('00000000-0000-4000-8000-000000000042','local','local','model catalog oracle','org',now(),now());
INSERT INTO model_provider_credentials (id,org_id,user_id,provider,type,data,created_at,updated_at)
VALUES ('00000000-0000-4000-8000-000000000051','local',NULL,'openai','api_key',
        '{"type":"api_key","key":"synthetic-not-valid"}'::json,now(),now()),
       ('00000000-0000-4000-8000-000000000052','local','local','anthropic','api_key',
        '{"type":"api_key","key":"synthetic-not-valid"}'::json,now(),now());
COMMIT;
SQL
}
