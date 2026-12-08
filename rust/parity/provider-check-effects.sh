#!/usr/bin/env bash
# This hook is only for fresh Factory parity databases in a network namespace.
set -euo pipefail
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes ||
      ${DATABASE_URL:-} != postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity} ]]; then
    printf 'Provider check replay requires the isolated Scarlett parity database.\n' >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    [[ ${interface//[[:space:]]/} == lo ]] || exit 2
done </proc/net/dev
sql=(psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1)
case ${1:-} in
    reset)
        "${sql[@]}" --single-transaction -f - <<'SQL'
DELETE FROM custom_providers WHERE provider_id LIKE 'provider-check-%';
DELETE FROM user_custom_providers WHERE provider_id LIKE 'provider-check-%';

INSERT INTO custom_providers (id, org_id, created_by, provider_id, name, url, models, created_at, updated_at)
VALUES ('e4000000-0000-4000-8000-000000000001', 'local', 'oracle', 'provider-check-org-row', 'Provider Check Org',
        'http://127.0.0.1:43932/success', '["org-model"]', '2026-02-01 00:00:00+00', '2026-02-01 00:00:00+00');

INSERT INTO user_custom_providers (id, org_id, user_id, created_by, provider_id, name, url, models, created_at, updated_at)
VALUES ('e4000000-0000-4000-8000-000000000002', 'local', 'local', 'oracle', 'provider-check-cas-row', 'Provider Check User',
        'http://127.0.0.1:43932/cas', '["user-model"]', '2026-02-01 00:00:00+00', '2026-02-01 00:00:00+00'),
       ('e4000000-0000-4000-8000-000000000003', 'local', 'peer', 'oracle', 'provider-check-missing-user-row', 'Provider Check Peer',
        'http://127.0.0.1:43932/success', '["peer-model"]', '2026-02-01 00:00:00+00', '2026-02-01 00:00:00+00');
SQL
        ;;
    dump)
        "${sql[@]}" <<'SQL'
SELECT jsonb_agg(jsonb_build_object('org', org_id, 'user', user_id, 'provider', provider_id,
    'url', url, 'models', models, 'check', last_check::jsonb - 'at',
    'dated', last_check::jsonb ->> 'at' ~ '^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}\.[0-9]{3}Z$',
    'keySealed', api_key LIKE 'mastra:factory-secret:v1:%',
    'headersSealed', headers LIKE 'mastra:factory-secret:v1:%',
    'edited', updated_at > created_at) ORDER BY org_id, user_id, provider_id)
FROM (
    SELECT org_id, NULL::text AS user_id, provider_id, url, models, api_key, headers, last_check, created_at, updated_at FROM custom_providers
    UNION ALL
    SELECT org_id, user_id, provider_id, url, models, api_key, headers, last_check, created_at, updated_at FROM user_custom_providers
) AS providers
WHERE provider_id LIKE 'provider-check-%';
SQL
        ;;
    *) printf 'usage: %s reset|dump\n' "${0##*/}" >&2; exit 2 ;;
esac
