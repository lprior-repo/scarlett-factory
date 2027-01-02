BEGIN;
INSERT INTO factory_projects (id,org_id,created_by,name,model_scope,created_at,updated_at)
VALUES ('00000000-0000-4000-8000-000000000061','local','local','voice factory scope oracle','factory',now(),now()),
       ('00000000-0000-4000-8000-000000000062','local','local','voice factory agent scope oracle','factory',now(),now()),
       ('00000000-0000-4000-8000-000000000063','foreign-org','local','voice foreign oracle','factory',now(),now()),
       ('00000000-0000-4000-8000-000000000064','local','local','voice user scope oracle','org',now(),now());
INSERT INTO model_provider_credentials (id,org_id,user_id,provider,type,data,created_at,updated_at)
VALUES ('00000000-0000-4000-8000-000000000071','local','local','openai-codex','api_key',
        '{"type":"api_key","key":"synthetic-local-openai"}'::json,now(),now()),
       ('00000000-0000-4000-8000-000000000072','local',NULL,'groq','api_key',
        '{"type":"api_key","key":"synthetic-shared-groq"}'::json,now(),now()),
       ('00000000-0000-4000-8000-000000000073','local','local','mistral','api_key',
        '{"type":"api_key","key":"synthetic-local-mistral"}'::json,now(),now());
COMMIT;
