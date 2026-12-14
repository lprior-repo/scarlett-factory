#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
if [[ ${1:-} == --seed ]]; then
  psql -XqAt -v ON_ERROR_STOP=1 "$2" <<'SQL'
INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt")
VALUES
  ('ms-cold-thread','local','Cold model selection','{}',now() - interval '1 day',now() - interval '1 day'),
  ('ms-foreign-thread','foreign-synthetic','Foreign synthetic','{"currentModelId":"synthetic/before"}',now() - interval '1 day',now() - interval '1 day');
SQL
elif [[ ${1:-} == --rows ]]; then
  psql -XqAt -v ON_ERROR_STOP=1 "$2" <<'SQL'
SELECT COALESCE(json_agg(json_build_object('id',id,'resourceId',"resourceId",'title',title,'metadata',metadata) ORDER BY id),'[]'::json)
FROM mastra_threads WHERE id LIKE 'ms-%';
SQL
else
  export CAPTURE_PG_PORT=${MODEL_SELECT_PG_PORT:-54339} CAPTURE_HTTP_PORT=${MODEL_SELECT_HTTP_PORT:-4127}
  exec bash "$root/capture-controller-lab.sh" model-select "$@"
fi
