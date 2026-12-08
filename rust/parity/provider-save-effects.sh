#!/usr/bin/env bash
# Test-only Rust Anything hooks for the isolated, migrated Factory database.
set -euo pipefail
expected_db=postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity}
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
    printf 'Provider save replay requires the isolated Scarlett parity database.\n' >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    [[ ${interface//[[:space:]]/} == lo ]] || exit 2
done </proc/net/dev

psql_run=(psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1)
case ${1:-} in
    reset)
        "${psql_run[@]}" --single-transaction -f - <<'SQL'
DELETE FROM custom_providers WHERE provider_id LIKE 'save-oracle-%';
DELETE FROM user_custom_providers WHERE provider_id LIKE 'save-oracle-%';

INSERT INTO custom_providers (id, org_id, created_by, provider_id, name, url, models, created_at, updated_at)
VALUES ('e3000000-0000-4000-8000-000000000001', 'foreign-org', 'foreign-creator', 'save-oracle-foreign', 'Save Oracle Foreign',
        'https://fixture.example.invalid/v1', '["foreign-model"]', '2026-02-01 00:00:00+00', '2026-02-01 00:00:00+00');

INSERT INTO user_custom_providers (id, org_id, user_id, created_by, provider_id, name, url, models, last_check, created_at, updated_at)
VALUES ('e3000000-0000-4000-8000-000000000002', 'local', 'peer-user', 'peer-creator', 'save-oracle-peer', 'Save Oracle Peer',
        'https://fixture.example.invalid/v1', '["peer-model"]', NULL, '2026-02-01 00:00:00+00', '2026-02-01 00:00:00+00'),
       ('e3000000-0000-4000-8000-000000000003', 'local', 'local', 'seed-creator', 'save-oracle-seeded', 'Save Oracle Seeded',
        'https://fixture.example.invalid/v1', '["seed-model"]', '{"at":"2026-02-01T00:00:00.000Z","ok":true}',
        '2026-02-01 00:00:00+00', '2026-02-01 00:00:00+00');
SQL
        ;;
    dump)
        "${psql_run[@]}" <<'SQL'
SELECT jsonb_agg(jsonb_build_object('org', org_id, 'user', user_id, 'creator', created_by, 'provider', provider_id,
    'url', url, 'models', models, 'check', last_check, 'auth', auth_scheme,
    'key', CASE WHEN api_key IS NULL THEN 'absent' WHEN api_key LIKE 'mastra:factory-secret:v1:%' THEN 'encrypted' ELSE 'unsealed' END,
    'headers', CASE WHEN headers IS NULL THEN 'absent' WHEN headers LIKE 'mastra:factory-secret:v1:%' THEN 'encrypted' ELSE 'unsealed' END,
    'edited', updated_at > created_at) ORDER BY org_id, user_id, provider_id)
FROM (
    SELECT org_id, NULL::text AS user_id, created_by, provider_id, url, models, api_key, auth_scheme, headers, last_check, created_at, updated_at FROM custom_providers
    UNION ALL
    SELECT org_id, user_id, created_by, provider_id, url, models, api_key, auth_scheme, headers, last_check, created_at, updated_at FROM user_custom_providers
) AS providers
WHERE provider_id LIKE 'save-oracle-%';
SQL
        ;;
    *) printf 'usage: %s reset|dump\n' "${0##*/}" >&2; exit 2 ;;
esac
