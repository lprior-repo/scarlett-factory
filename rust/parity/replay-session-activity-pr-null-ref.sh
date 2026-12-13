#!/usr/bin/env bash
set -euo pipefail
scenario=session-activity-pr-null-ref
db_name=scarlett_rust_parity
field=startedBy
pr_source_sql="DELETE FROM factory_work_item_sources WHERE id = '76500000-0000-4000-8000-000000000012'"
seed_pull_request() {
  psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -c "$pr_source_sql" -c "
INSERT INTO factory_work_item_sources (id, org_id, factory_project_id, work_item_id, provider, integration_id,
    source_type, external_id, source_key, key, url, labels, metadata, state, created_at, updated_at)
VALUES ('76500000-0000-4000-8000-000000000012', 'local', 'a1000000-0000-4000-8000-000000000012',
    '76100000-0000-4000-8000-000000000012', 'github', 'github', 'pull-request',
    'pull-request:fixture/activity#12', 'fixture/activity#12', 'fixture/activity#12',
    'https://github.com/fixture/activity/pull/12', '[]', '{}', 'attached',
    '2026-03-02T00:00:00Z', '2026-03-02T00:00:00Z')"
}
source "$(dirname -- "${BASH_SOURCE[0]}")/session-activity-null-ref.sh"
