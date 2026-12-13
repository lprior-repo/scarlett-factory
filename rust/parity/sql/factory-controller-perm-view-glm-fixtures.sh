#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)
db=$1
psql -Xq -v ON_ERROR_STOP=1 "$db" -f "$root/project-storage-fixtures.sql" >/dev/null
psql -XqAt -v ON_ERROR_STOP=1 "$db" <<'SQL'
INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt")
VALUES
  ('perm-view-glm-cold','local','Cold synthetic','{}',now(),now()),
  ('perm-view-glm-cold-empty','local','Cold empty rules','{"permissionRules":{"categories":{},"tools":{}}}',now(),now()),
  ('perm-view-glm-custom','local','Custom synthetic','{"permissionRules":{"categories":{"edit":"deny"},"tools":{"alpha_tool":"allow","beta_tool":"deny"}}}',now(),now()),
  ('perm-view-glm-order','local','Key order synthetic','{"permissionRules":{"tools":{"zulu":"allow","alpha":"allow","mike":"deny","bravo":"ask"},"categories":{"mcp":"deny","read":"allow","edit":"ask"}}}',now(),now()),
  ('perm-view-glm-malformed','local','Malformed rules synthetic','{"permissionRules":{"categories":null,"tools":"not-an-object"}}',now(),now()),
  ('perm-view-glm-foreign','foreign-synthetic','Foreign synthetic','{"permissionRules":{"categories":{"read":"deny"}}}',now(),now()),
  ('perm-view-glm-project','a1000000-0000-4000-8000-000000000001','Local project resource','{"permissionRules":{"categories":{"execute":"deny"},"tools":{"project_tool":"allow"}}}',now(),now()),
  ('perm-view-glm-project-mcp','a1000000-0000-4000-8000-000000000001','Project mcp set','{"permissionRules":{"categories":{"mcp":"ask"},"tools":{"project_tool":"allow"}}}',now(),now()),
  ('perm-view-glm-project-partial','a1000000-0000-4000-8000-000000000001','Project partial rules','{"permissionRules":{"categories":{},"tools":{"factory_create_work_item":"deny","factory_answer_approval":"ask","project_tool":"allow"}}}',now(),now()),
  ('perm-view-glm-foreign-project','a1000000-0000-4000-8000-000000000007','Foreign project resource','{"permissionRules":{"categories":{"read":"deny"}}}',now(),now()),
  ('perm-view-glm-peer','peer-user','Peer resource thread','{"permissionRules":{"categories":{"read":"deny"}}}',now(),now());
INSERT INTO source_control_sessions (
  id, session_id, project_repository_id, factory_project_id, org_id, user_id,
  branch, base_branch, title, visibility, created_at, updated_at
) VALUES
  ('76000000-0000-4000-8000-00000000a101', 'perm-view-glm-project',
   'e1000000-0000-4000-8000-000000000001', 'a1000000-0000-4000-8000-000000000001', 'local', 'local',
   'parity/perm-view-glm-project', 'main', 'Local project', 'org', now(), now()),
  ('76000000-0000-4000-8000-00000000a102', 'perm-view-glm-project-mcp',
   'e1000000-0000-4000-8000-000000000001', 'a1000000-0000-4000-8000-000000000001', 'local', 'local',
   'parity/perm-view-glm-project-mcp', 'main', 'Project mcp set', 'org', now(), now()),
  ('76000000-0000-4000-8000-00000000a103', 'perm-view-glm-project-partial',
   'e1000000-0000-4000-8000-000000000001', 'a1000000-0000-4000-8000-000000000001', 'local', 'local',
   'parity/perm-view-glm-project-partial', 'main', 'Project partial', 'org', now(), now()),
  ('76000000-0000-4000-8000-00000000a104', 'perm-view-glm-peer-private',
   'e1000000-0000-4000-8000-000000000001', 'a1000000-0000-4000-8000-000000000001', 'local', 'peer-user',
   'parity/perm-view-glm-peer-private', 'main', 'Private peer', 'private', now(), now()),
  ('76000000-0000-4000-8000-00000000a105', 'perm-view-glm-other-org',
   'e1000000-0000-4000-8000-000000000001', 'a1000000-0000-4000-8000-000000000001', 'other-org', 'local',
   'parity/perm-view-glm-other-org', 'main', 'Other org', 'private', now(), now()),
  ('76000000-0000-4000-8000-00000000a106', 'perm-view-glm-project-no-project',
   'e1000000-0000-4000-8000-000000000001', NULL, 'local', 'local',
   'parity/perm-view-glm-no-project', 'main', 'No factory project', 'org', now(), now());
INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt")
VALUES
  ('perm-view-glm-project-no-project','local','Session row without factory project','{"permissionRules":{"categories":{},"tools":{}}}',now(),now());
SQL
