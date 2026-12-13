#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
if [[ ${1:-} == --rows ]]; then
  psql -XqAt -v ON_ERROR_STOP=1 "$2" <<'SQL'
SELECT json_build_object(
  'threads', COALESCE(json_agg(json_build_object('id',id,'resourceId',"resourceId") ORDER BY id),'[]'::json),
  'records', COALESCE(json_agg(json_build_object(
    'id',id,'lookupKey',"lookupKey",'generationCount',"generationCount",'supersededBy',"supersededBy",
    'pendingMessageTokens',"pendingMessageTokens")
    ORDER BY id),'[]'::json))
FROM mastra_observational_memory;
SQL
else
  exec bash "$root/capture-controller-lab.sh" om-read "$@"
fi
