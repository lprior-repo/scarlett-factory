#!/usr/bin/env bash
set -euo pipefail
db=$1
psql -Xq -v ON_ERROR_STOP=1 "$db" <<'SQL'
DELETE FROM model_provider_credentials;
INSERT INTO model_provider_credentials (id,org_id,user_id,provider,type,data,created_at,updated_at)
VALUES
  ('aaaaaaaa-0000-4000-8000-000000000001','local','local','deepseek','api_key','{"type":"api_key","key":"sk-synthetic-deepseek-seed"}',now() - interval '2 hours',now() - interval '1 hour'),
  ('aaaaaaaa-0000-4000-8000-000000000002','local',NULL,'deepseek','api_key','{"type":"api_key","key":"sk-synthetic-deepseek-org-seed"}',now() - interval '2 hours',now() - interval '1 hour');
SQL
