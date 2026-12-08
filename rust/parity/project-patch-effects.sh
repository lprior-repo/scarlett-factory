#!/usr/bin/env bash
# Test-only Rust Anything database hooks. Run in the isolated, migrated parity database.
set -euo pipefail
expected_db=postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity}
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
    printf 'Project mutation replay requires the isolated Scarlett parity database.\n' >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    [[ ${interface//[[:space:]]/} == lo ]] || exit 2
done </proc/net/dev

psql_run=(psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1)
case ${1:-} in
    reset)
        path=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
        "${psql_run[@]}" -f "$path/project-storage-fixtures.sql"
        "${psql_run[@]}" <<'SQL'
CREATE TABLE IF NOT EXISTS parity_project_update_log (project_id uuid NOT NULL, stamped boolean NOT NULL);
CREATE OR REPLACE FUNCTION parity_count_project_update() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE touches bigint;
BEGIN
    INSERT INTO parity_project_update_log VALUES (NEW.id,
        NEW.updated_at >= statement_timestamp() - interval '10 seconds' AND
        NEW.updated_at <= statement_timestamp() + interval '1 second');
    SELECT count(*) INTO touches FROM parity_project_update_log WHERE project_id = NEW.id;
    -- Check the real clock before making the stored timestamp stable for byte-for-byte replay.
    NEW.updated_at := TIMESTAMPTZ '2026-02-01 00:00:00+00' + touches * interval '1 millisecond';
    RETURN NEW;
END
$$;
CREATE OR REPLACE TRIGGER parity_count_project_update BEFORE UPDATE ON factory_projects
FOR EACH ROW EXECUTE FUNCTION parity_count_project_update();
TRUNCATE parity_project_update_log;
SQL
        ;;
    dump)
        "${psql_run[@]}" <<'SQL'
SELECT jsonb_build_object(
    'projects', (SELECT jsonb_agg(to_jsonb(p) ORDER BY p.id)
                 FROM factory_projects p
                 WHERE p.id::text LIKE 'a1000000-0000-4000-8000-00000000000%'),
    'writes', (SELECT COALESCE(jsonb_agg(jsonb_build_array(project_id, writes, stamped) ORDER BY project_id), '[]')
               FROM (SELECT project_id, count(*) AS writes, bool_and(stamped) AS stamped
                     FROM parity_project_update_log GROUP BY project_id) AS counts));
SQL
        ;;
    *) printf 'usage: %s reset|dump\n' "${0##*/}" >&2; exit 2 ;;
esac
