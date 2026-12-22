#!/usr/bin/env bash
# Restore a dump made by backup-native.sh in one transaction: it all lands or nothing changes.
set -euo pipefail
umask 077
# shellcheck source=native-database-url.sh
source "$(dirname "${BASH_SOURCE[0]}")/native-database-url.sh"

usage='Usage: restore-native.sh [--env-file FILE] [--replace-existing-data] DUMP_FILE
DATABASE_URL comes from FILE, else the environment, else ~/.config/scarlett/native.env.
--replace-existing-data deletes everything in the target database first.'
env_file=''
replace=no
while [[ "${1-}" == --* ]]; do
  case "$1" in
    --env-file)
      [[ -n "${2-}" ]] || die "$usage"
      env_file=$2
      shift 2
      ;;
    --replace-existing-data)
      replace=yes
      shift
      ;;
    *) die "$usage" ;;
  esac
done
[[ $# -eq 1 && -n "$1" ]] || die "$usage"
[[ -f "$1" ]] || die "$1 is not a file"
dump=$(cd -- "$(dirname -- "$1")" && pwd)/$(basename -- "$1")

[[ -r "$dump.sha256" ]] || die "$dump.sha256 is missing; refusing an unverified dump"
read -r expected _ <"$dump.sha256" || true
actual=$(sha256sum <"$dump")
[[ "$expected" =~ ^[0-9a-f]{64}$ && "$expected" == "${actual%% *}" ]] ||
  die "$dump does not match its checksum; nothing was restored"
pg_restore --list "$dump" >/dev/null

load_database_url "$env_file"
sql() {
  psql --no-psqlrc --no-password --quiet --no-align --tuples-only --set=ON_ERROR_STOP=1 \
    --dbname="$database_url" "$@"
}

target=$(sql --command="SELECT current_database() || ' on ' || coalesce(host(inet_server_addr()), 'a local socket')")
sessions=$(sql --command="SELECT count(*) FROM pg_stat_activity
  WHERE datname = current_database() AND pid <> pg_backend_pid()
    AND coalesce(backend_type, 'client backend') = 'client backend'")
[[ "$sessions" == 0 ]] || die "$target is in use by $sessions other session(s); stop the server first"
occupied=$(sql --command="SELECT EXISTS (
  SELECT 1 FROM (
    SELECT 'pg_class'::regclass AS catalog, oid, relnamespace AS namespace FROM pg_class
    UNION ALL SELECT 'pg_proc'::regclass, oid, pronamespace FROM pg_proc
    UNION ALL SELECT 'pg_type'::regclass, oid, typnamespace FROM pg_type
  ) object JOIN pg_namespace n ON n.oid = object.namespace
  WHERE n.nspname <> 'information_schema' AND n.nspname NOT LIKE 'pg\\_%'
    AND NOT EXISTS (SELECT 1 FROM pg_depend d
                    WHERE d.classid = object.catalog AND d.objid = object.oid AND d.deptype = 'e'))")
if [[ "$occupied" != f && "$replace" != yes ]]; then
  die "$target is not empty; restore into an empty database, or pass --replace-existing-data to delete its contents"
fi

script() {
  echo 'BEGIN;'
  if [[ "$occupied" != f ]]; then
    cat <<'SQL'
DO $$
DECLARE
    name text;
BEGIN
    FOR name IN SELECT nspname FROM pg_namespace
        WHERE nspname <> 'information_schema' AND nspname NOT LIKE 'pg\_%'
    LOOP
        EXECUTE format('DROP SCHEMA %I CASCADE', name);
    END LOOP;
END $$;
CREATE SCHEMA public;
ALTER SCHEMA public OWNER TO pg_database_owner;
GRANT USAGE ON SCHEMA public TO PUBLIC;
SQL
  fi
  # COMMIT is sent only after pg_restore has emitted the whole dump.
  pg_restore --no-owner --no-privileges --file=- "$dump" && echo 'COMMIT;'
}
script | PGOPTIONS="${PGOPTIONS-} -c client_min_messages=warning" sql >/dev/null ||
  die "restoring into $target failed; it was left as it was"

printf 'Restored %s into %s\n' "$dump" "$target"
cat <<'NOTE'
Set FACTORY_CREDENTIAL_ENCRYPTION_KEY to the key that was in use when this backup was made,
or the stored credentials cannot be read. Then start the server.
NOTE
