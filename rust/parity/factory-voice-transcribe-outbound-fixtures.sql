-- Disposable-only fixture for the voice transcribe outbound oracle. Every STT provider gets a
-- user-scope synthetic key; the openai key is stored under its credential id `openai-codex`
-- (model-ids.js getCredentialProviderId). The app migrates these plaintext values on startup.
BEGIN;
INSERT INTO model_provider_credentials (id,org_id,user_id,provider,type,data,created_at,updated_at)
VALUES ('00000000-0000-4000-8000-000000000081','local','local','openai-codex','api_key','{"type":"api_key","key":"synthetic-not-valid"}'::json,now(),now()),
       ('00000000-0000-4000-8000-000000000082','local','local','groq','api_key','{"type":"api_key","key":"synthetic-not-valid"}'::json,now(),now()),
       ('00000000-0000-4000-8000-000000000083','local','local','deepgram','api_key','{"type":"api_key","key":"synthetic-not-valid"}'::json,now(),now()),
       ('00000000-0000-4000-8000-000000000084','local','local','mistral','api_key','{"type":"api_key","key":"synthetic-not-valid"}'::json,now(),now()),
       ('00000000-0000-4000-8000-000000000085','local','local','alibaba','api_key','{"type":"api_key","key":"synthetic-not-valid"}'::json,now(),now()),
       ('00000000-0000-4000-8000-000000000086','local','local','alibaba-cn','api_key','{"type":"api_key","key":"synthetic-not-valid"}'::json,now(),now()),
       ('00000000-0000-4000-8000-000000000087','local','local','scaleway','api_key','{"type":"api_key","key":"synthetic-not-valid"}'::json,now(),now()),
       ('00000000-0000-4000-8000-000000000088','local','local','nvidia','api_key','{"type":"api_key","key":"synthetic-not-valid"}'::json,now(),now()),
       ('00000000-0000-4000-8000-000000000089','local','local','nearai','api_key','{"type":"api_key","key":"synthetic-not-valid"}'::json,now(),now()),
       ('00000000-0000-4000-8000-00000000008a','local','local','evroc','api_key','{"type":"api_key","key":"synthetic-not-valid"}'::json,now(),now());
COMMIT;
