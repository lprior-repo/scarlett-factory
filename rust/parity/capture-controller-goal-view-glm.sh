#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
if [[ ${1:-} == --rows ]]; then
  psql -XqAt -v ON_ERROR_STOP=1 "$2" <<'SQL'
SELECT json_build_object(
  'threads', COALESCE((SELECT json_agg(json_build_object('id',id,'resourceId',"resourceId") ORDER BY id)
    FROM mastra_threads WHERE id LIKE 'goal-glm-%'),'[]'::json),
  'states', COALESCE((SELECT json_agg(json_build_object('threadId',"threadId",'type',"type") ORDER BY "threadId")
    FROM mastra_thread_state WHERE "threadId" LIKE 'goal-glm-%'),'[]'::json)
);
SQL
else
  exec bash "$root/capture-controller-lab.sh" goal-view "$@"
fi
