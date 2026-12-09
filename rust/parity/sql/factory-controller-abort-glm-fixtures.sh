#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)
db=$1
psql -Xq -v ON_ERROR_STOP=1 "$db" -f "$root/project-storage-fixtures.sql" >/dev/null
psql -XqAt -v ON_ERROR_STOP=1 "$db" <<'SQL'
INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt")
VALUES
  ('abort-glm-thread','local','Synthetic thread session','{}',now(),now()),
  ('abort-glm-foreign','foreign-synthetic','Foreign synthetic thread','{}',now(),now()),
  ('abort-glm-self','abort-glm-self','Self resourced synthetic thread','{}',now(),now());
SQL