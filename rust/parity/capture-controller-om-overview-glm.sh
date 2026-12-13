#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
if [[ ${1:-} == --rows ]]; then
  psql -XqAt -v ON_ERROR_STOP=1 "$2" <<'SQL'
SELECT json_build_object(
  'threads', COALESCE((SELECT json_agg(json_build_object('id',id,'resourceId',"resourceId") ORDER BY id)
    FROM mastra_threads WHERE id LIKE 'glm-state-%'),'[]'::json),
  'messages', COALESCE((SELECT json_agg(json_build_object('id',id,'threadId',thread_id) ORDER BY id)
    FROM mastra_messages WHERE thread_id LIKE 'glm-state-%'),'[]'::json),
  'states', COALESCE((SELECT json_agg(json_build_object('threadId',"threadId",'type',type) ORDER BY "threadId",type)
    FROM mastra_thread_state WHERE "threadId" LIKE 'glm-state-%'),'[]'::json)
);
SQL
else
  exec bash "$root/capture-controller-lab.sh" om-overview "$@"
fi
