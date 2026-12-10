#!/usr/bin/env bash
set -euo pipefail
db=${1:?usage: web-user-session-writes-fixtures.sh DISPOSABLE_DB}
psql -Xq -v ON_ERROR_STOP=1 "$db" -f "$(dirname -- "${BASH_SOURCE[0]}")/../project-storage-fixtures.sql"
psql -Xq -v ON_ERROR_STOP=1 "$db" -f "$(dirname -- "${BASH_SOURCE[0]}")/../session-rows-fixtures.sql"
psql -Xq -v ON_ERROR_STOP=1 "$db" <<'SQL'
BEGIN;
SET LOCAL TIME ZONE 'UTC';
DELETE FROM audit_events WHERE action IN ('factory.run.approved', 'factory.run.dismissed')
  AND targets::text LIKE '%usw-%';
DELETE FROM source_control_sessions WHERE session_id LIKE 'usw-%';
INSERT INTO source_control_sessions (
  id, session_id, project_repository_id, factory_project_id, org_id, user_id,
  branch, base_branch, title, visibility, created_at, updated_at
) VALUES
  ('76500000-0000-4000-8000-000000000021','usw-parked','e1000000-0000-4000-8000-000000000014','a1000000-0000-4000-8000-000000000012','local','local','fixture/usw-parked','main','Parked','org','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z'),
  ('76500000-0000-4000-8000-000000000022','usw-idle','e1000000-0000-4000-8000-000000000014','a1000000-0000-4000-8000-000000000012','local','local','fixture/usw-idle','main','Idle','org','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z'),
  ('76500000-0000-4000-8000-000000000023','usw-cold','e1000000-0000-4000-8000-000000000014','a1000000-0000-4000-8000-000000000012','local','local','fixture/usw-cold','main','Cold','org','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z'),
  ('76500000-0000-4000-8000-000000000024','usw-cold-private','e1000000-0000-4000-8000-000000000014','a1000000-0000-4000-8000-000000000012','local','local','fixture/usw-cold-private','main','Cold private','private','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z'),
  ('76500000-0000-4000-8000-000000000025','usw-peer','e1000000-0000-4000-8000-000000000014','a1000000-0000-4000-8000-000000000012','local','peer-user','fixture/usw-peer','main','Peer','org','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z'),
  ('76500000-0000-4000-8000-000000000026','usw-private-peer','e1000000-0000-4000-8000-000000000014','a1000000-0000-4000-8000-000000000012','local','peer-user','fixture/usw-private-peer','main','Private peer','private','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z'),
  ('76500000-0000-4000-8000-000000000027','usw-other-org','e1000000-0000-4000-8000-000000000012','a1000000-0000-4000-8000-000000000011','other-org','local','fixture/usw-other-org','main','Other org','org','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z');
UPDATE source_control_sessions SET resources_migrated_at = created_at, visibility_checked_at = created_at
WHERE session_id LIKE 'usw-%';
COMMIT;
SQL
