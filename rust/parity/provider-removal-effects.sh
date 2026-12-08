#!/usr/bin/env bash
# Test-only Rust Anything hooks for the isolated, migrated Factory database.
set -euo pipefail
expected_db=postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity}
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
    printf 'Provider removal replay requires the isolated Scarlett parity database.\n' >&2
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
INSERT INTO custom_providers (id, org_id, created_by, provider_id, name, url, models, created_at, updated_at)
SELECT ('e2000000-0000-4000-8000-00000000000' || seed)::uuid, org, 'local', provider, name,
       'https://fixture.example.invalid/v1', json_build_array(model), '2026-02-01 00:00:00+00', '2026-02-01 00:00:00+00'
FROM (VALUES
    ('1', 'local', 'remove-oracle-shared', 'Removal Shared Org', 'org-model'),
    ('2', 'local', 'remove-oracle-org', 'Removal Unchanged Org', 'org-only'),
    ('3', 'foreign-org', 'remove-oracle-shared', 'Removal Foreign Org', 'foreign-org-model')
) AS fixture(seed, org, provider, name, model)
ON CONFLICT (org_id, provider_id) DO NOTHING;

INSERT INTO user_custom_providers (id, org_id, user_id, created_by, provider_id, name, url, models, created_at, updated_at)
SELECT ('e2000000-0000-4000-8000-00000000000' || seed)::uuid, org, member, member, provider, name,
       'https://fixture.example.invalid/v1', json_build_array(model), '2026-02-01 00:00:00+00', '2026-02-01 00:00:00+00'
FROM (VALUES
    ('4', 'local', 'local', 'remove-oracle-shared', 'Removal Shared Personal', 'personal-model'),
    ('5', 'local', 'local', 'remove-oracle-personal', 'Removal Personal', 'personal-only'),
    ('6', 'local', 'peer-user', 'remove-oracle-shared', 'Removal Peer Shared', 'peer-shared-model'),
    ('7', 'local', 'peer-user', 'remove-oracle-peer', 'Removal Peer Only', 'peer-only-model'),
    ('8', 'foreign-org', 'local', 'remove-oracle-shared', 'Removal Foreign Personal', 'foreign-personal-model')
) AS fixture(seed, org, member, provider, name, model)
ON CONFLICT (org_id, user_id, provider_id) DO NOTHING;
SQL
        ;;
    dump)
        "${psql_run[@]}" <<'SQL'
SELECT jsonb_agg(jsonb_build_array(org_id, user_id, provider_id, models) ORDER BY org_id, user_id, provider_id)
FROM (
    SELECT id, org_id, NULL::text AS user_id, provider_id, models FROM custom_providers
    UNION ALL
    SELECT id, org_id, user_id, provider_id, models FROM user_custom_providers
) AS providers
WHERE id::text LIKE 'e2000000-0000-4000-8000-00000000000%';
SQL
        ;;
    *) printf 'usage: %s reset|dump\n' "${0##*/}" >&2; exit 2 ;;
esac
