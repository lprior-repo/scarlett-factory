-- Disposable-only fixture. The app migrates these fake plaintext values into the
-- configured FactorySecretEncryption envelope on its next storage initialization.
BEGIN;
INSERT INTO factory_projects (id,org_id,created_by,name,model_scope,created_at,updated_at)
VALUES ('00000000-0000-4000-8000-000000000061','local','local','voice factory scope oracle','factory',now(),now()),
       ('00000000-0000-4000-8000-000000000062','local','local','voice org scope oracle','org',now(),now()),
       ('00000000-0000-4000-8000-000000000063','foreign-org','local','voice foreign oracle','factory',now(),now());
INSERT INTO model_provider_credentials (id,org_id,user_id,provider,type,data,created_at,updated_at)
VALUES ('00000000-0000-4000-8000-000000000071','local','local','openai-codex','api_key',
        '{"type":"api_key","key":"synthetic-not-valid"}'::json,now(),now()),
       ('00000000-0000-4000-8000-000000000072','local',NULL,'groq','api_key',
        '{"type":"api_key","key":"synthetic-not-valid"}'::json,now(),now());
COMMIT;
