#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
if [[ ${1:-} == --rows ]]; then
  psql -XqAt -v ON_ERROR_STOP=1 "$2" <<'SQL'
SELECT COALESCE(json_agg(json_build_object(
  'id',id,'resourceId',"resourceId",'forkedSubagent',metadata->'forkedSubagent') ORDER BY id),'[]'::json)
FROM mastra_threads;
SQL
else
  exec bash "$root/capture-controller-lab.sh" resource-view "$@"
fi
