#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)
db=$1
psql -Xq -v ON_ERROR_STOP=1 "$db" -f "$root/project-storage-fixtures.sql" >/dev/null
psql -XqAt -v ON_ERROR_STOP=1 "$db" <<'SQL'
INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt")
VALUES
  ('res-view-cold','local','Cold session synthetic','{}',now(),now()),
  ('res-view-alpha','resource-alpha','Alpha resource synthetic','{}',now(),now()),
  ('res-view-beta','resource-beta','Beta resource synthetic','{}',now(),now()),
  ('res-view-forked','resource-forked-only','Forked subagent synthetic','{"forkedSubagent":true}'::jsonb,now(),now()),
  ('res-view-foreign','foreign-synthetic','Foreign resource synthetic','{}',now(),now());
SQL