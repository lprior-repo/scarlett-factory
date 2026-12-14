#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
if [[ ${1:-} == --rows ]]; then
  psql -XqAt -v ON_ERROR_STOP=1 "$2" <<'SQL'
SELECT COALESCE(json_agg(json_build_object(
  'orgId',org_id,'userId',user_id,'provider',provider,'type',type,
  'data',CASE WHEN data::text LIKE '"mastra:factory-secret:v1:%' THEN 'encrypted' ELSE data::text END,
  'refreshFailed',refresh_failed_at IS NOT NULL,
  'createdAgo',extract(epoch from now() - created_at)::int < 600,
  'updatedAgo',extract(epoch from now() - updated_at)::int < 600,
  'createdBeforeUpdated',created_at <= updated_at)
  ORDER BY org_id, provider, user_id NULLS FIRST),'[]'::json)
FROM model_provider_credentials;
SQL
else
  exec bash "$root/capture-controller-lab.sh" web-provider-key "$@"
fi
