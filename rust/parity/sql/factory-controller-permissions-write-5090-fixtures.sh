#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)
db=$1
psql -Xq -v ON_ERROR_STOP=1 "$db" -f "$root/project-storage-fixtures.sql" >/dev/null
psql -XqAt -v ON_ERROR_STOP=1 "$db" <<'SQL'
INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt")
VALUES
  ('perm-write-live','local','Live synthetic','{}',now(),now()),
  ('perm-write-cold','local','Cold synthetic','{"permissionRules":{"categories":{"edit":"deny"},"tools":{"alpha_tool":"allow"}}}',now(),now()),
  ('perm-write-unreachable','foreign-synthetic','Unreachable synthetic','{}',now(),now()),
  ('perm-write-project','a1000000-0000-4000-8000-000000000001','Project synthetic','{"permissionRules":{"categories":{"execute":"deny"},"tools":{"project_tool":"allow"}}}',now(),now());
INSERT INTO source_control_sessions (
  id, session_id, project_repository_id, factory_project_id, org_id, user_id,
  branch, base_branch, title, visibility, created_at, updated_at
) VALUES
  ('76000000-0000-4000-8000-00000000a201', 'perm-write-cold',
   'e1000000-0000-4000-8000-000000000001', NULL, 'local', 'local',
   'parity/perm-write-cold', 'main', 'Cold session', 'org', now(), now()),
  ('76000000-0000-4000-8000-00000000a202', 'perm-write-project',
   'e1000000-0000-4000-8000-000000000001', 'a1000000-0000-4000-8000-000000000001', 'local', 'local',
   'parity/perm-write-project', 'main', 'Project session', 'org', now(), now());
SQL