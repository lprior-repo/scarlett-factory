#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)
db=$1
psql -Xq -v ON_ERROR_STOP=1 "$db" -f "$root/project-storage-fixtures.sql" >/dev/null
psql -XqAt -v ON_ERROR_STOP=1 "$db" <<'SQL'
INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt")
VALUES
  ('thread-create-glm-foreign','foreign-synthetic','Foreign synthetic','{}',now(),now()),
  ('thread-create-glm-self','thread-create-glm-self','Self resource synthetic','{}',now(),now()),
  ('thread-create-glm-peer','peer-user','Peer private synthetic','{}',now(),now());
INSERT INTO source_control_sessions (
  id, session_id, project_repository_id, factory_project_id, org_id, user_id,
  branch, base_branch, title, visibility, created_at, updated_at
) VALUES
  ('76000000-0000-4000-8000-0000000000c1', 'thread-create-glm-peer',
   'e1000000-0000-4000-8000-000000000001', 'a1000000-0000-4000-8000-000000000001', 'local', 'peer-user',
   'parity/thread-create-glm-peer', 'main', 'Peer private', 'private', '2026-03-01 00:00:00', '2026-03-01 00:00:00');
SQL
