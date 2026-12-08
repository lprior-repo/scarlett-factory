#!/usr/bin/env bash
# Restore the project delete fixture for one scenario. Run by replay-project-delete.sh before every
# recording and replay, and before each recorder probe (`--db-reset`), because a successful delete
# mutates the fixture and the recorder's second probe would otherwise see a different state.
set -euo pipefail
if (($# != 1)); then
    printf 'usage: %s SCENARIO\n' "${0##*/}" >&2
    exit 2
fi
source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
scenario=$1
linked=a1000000-0000-4000-8000-0000000000d2

psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 -c 'DROP TRIGGER IF EXISTS scarlett_delete_replay ON factory_projects' >/dev/null
psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f <(. "$source_dir/sql/project-delete-fixtures.sh"; project_delete_fixtures_sql)
if [[ $scenario == with-sessions* ]]; then
    psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f <(. "$source_dir/sql/project-delete-fixtures.sh"; project_delete_session_fixtures_sql)
fi
if [[ $scenario == late-failure || $scenario == with-sessions-late-failure ]]; then
    psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 >/dev/null <<SQL
CREATE OR REPLACE FUNCTION scarlett_delete_replay_failure() RETURNS trigger LANGUAGE plpgsql AS \$\$
BEGIN
    IF OLD.id = '$linked' THEN
        RAISE EXCEPTION 'Scarlett replay rejected project deletion';
    END IF;
    RETURN OLD;
END;
\$\$;
CREATE TRIGGER scarlett_delete_replay BEFORE DELETE ON factory_projects
    FOR EACH ROW EXECUTE FUNCTION scarlett_delete_replay_failure();
SQL
fi
