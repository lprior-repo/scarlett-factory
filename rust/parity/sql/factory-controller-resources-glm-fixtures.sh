#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)
db=$1
psql -Xq -v ON_ERROR_STOP=1 "$db" -f "$root/project-storage-fixtures.sql" >/dev/null
psql -XqAt -v ON_ERROR_STOP=1 "$db" <<'SQL'
INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt") VALUES
  ('res-view-glm-owner-a','res-view-glm-user-a','Owner A own thread','{}',now(),now()),
  ('res-view-glm-owner-a-old','res-view-glm-user-a','Owner A earlier thread','{}',now() - interval '2 days',now() - interval '2 days'),
  ('res-view-glm-owner-b','res-view-glm-user-b','Owner B own thread','{}',now(),now()),
  ('res-view-glm-fork','res-view-glm-user-a','Forked subagent thread','{"forkedSubagent":true}',now(),now()),
  ('res-view-glm-fork-only','res-view-glm-fork-resource','Only forked threads live here','{"forkedSubagent":true}',now(),now()),
  ('res-view-glm-shared','local','Shared local thread','{}',now(),now()),
  ('res-view-glm-project','a1000000-0000-4000-8000-000000000001','Local project thread','{"projectPath":"/a"}',now(),now()),
  ('res-view-glm-tagged','res-view-glm-user-a','Tagged thread','{"team":"synthetic","forkedSubagent":false}',now(),now());
INSERT INTO source_control_sessions (
  id, session_id, project_repository_id, factory_project_id, org_id, user_id,
  branch, base_branch, title, visibility, created_at, updated_at
) VALUES
  ('76000000-0000-4000-8000-00000000b101', 'res-view-glm-project',
   'e1000000-0000-4000-8000-000000000001', 'a1000000-0000-4000-8000-000000000001', 'local', 'local',
   'parity/res-view-glm-project', 'main', 'Local project', 'org', now(), now()),
  ('76000000-0000-4000-8000-00000000b102', 'res-view-glm-private-peer',
   'e1000000-0000-4000-8000-000000000001', 'a1000000-0000-4000-8000-000000000001', 'local', 'res-view-glm-user-b',
   'parity/res-view-glm-private-peer', 'main', 'Private peer', 'private', now(), now()),
  ('76000000-0000-4000-8000-00000000b103', 'res-view-glm-visible-peer',
   'e1000000-0000-4000-8000-000000000001', 'a1000000-0000-4000-8000-000000000001', 'local', 'res-view-glm-user-b',
   'parity/res-view-glm-visible-peer', 'main', 'Visible peer', 'org', now(), now()),
  ('76000000-0000-4000-8000-00000000b104', 'res-view-glm-other-org',
   'e1000000-0000-4000-8000-000000000001', 'a1000000-0000-4000-8000-000000000001', 'other-org', 'local',
   'parity/res-view-glm-other-org', 'main', 'Other org', 'org', now(), now()),
  ('76000000-0000-4000-8000-00000000b105', 'res-view-glm-no-project',
   'e1000000-0000-4000-8000-000000000001', NULL, 'local', 'local',
   'parity/res-view-glm-no-project', 'main', 'No factory project', 'org', now(), now());
INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt") VALUES
  ('res-view-glm-no-project','local','Session row without factory project','{}',now(),now()),
  ('res-view-glm-visible-peer','res-view-glm-user-b','Visible peer session thread','{}',now(),now());
SQL
