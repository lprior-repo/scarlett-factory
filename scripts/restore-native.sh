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

snapshot_dir=$(mktemp -d -- "${TMPDIR:-/tmp}/scarlett-restore.XXXXXX")
trap 'rm -rf -- "$snapshot_dir"' EXIT
verified_dump=$snapshot_dir/backup.dump
verified_checksum=$snapshot_dir/backup.dump.sha256
# Take a private snapshot before verification. Every later read uses these private copies, so a
# change to the caller's paths after this point cannot swap the bytes between verification/restore.
cp -- "$dump" "$verified_dump" || die "cannot copy $dump into a private restore snapshot"
[[ -r "$dump.sha256" ]] || die "$dump.sha256 is missing; refusing an unverified dump"
cp -- "$dump.sha256" "$verified_checksum" || die "cannot copy $dump.sha256 into a private restore snapshot"
read -r expected _ <"$verified_checksum" || true
actual=$(sha256sum <"$verified_dump")
[[ "$expected" =~ ^[0-9a-f]{64}$ && "$expected" == "${actual%% *}" ]] ||
  die "$dump does not match its checksum; nothing was restored"
contents=$(pg_restore --list "$verified_dump")

load_database_url "$env_file"
refuse_newer_tools pg_restore

target=$(sql --command="SELECT current_database() || ' on ' || coalesce(host(inet_server_addr()), 'a local socket')")
sessions=$(sql --command="SELECT count(*) FROM pg_stat_activity
  WHERE datname = current_database() AND pid <> pg_backend_pid()
    AND coalesce(backend_type, 'client backend') = 'client backend'")
[[ "$sessions" == 0 ]] || die "$target is in use by $sessions other session(s); stop the server first"
# The array type of an extension's type is not itself recorded as part of the extension.
occupied=$(sql --command="SELECT EXISTS (
  SELECT 1 FROM (
    SELECT 'pg_class'::regclass AS catalog, oid, relnamespace AS namespace FROM pg_class
    UNION ALL SELECT 'pg_proc'::regclass, oid, pronamespace FROM pg_proc
    UNION ALL SELECT 'pg_type'::regclass, CASE typcategory WHEN 'A' THEN typelem ELSE oid END,
                     typnamespace FROM pg_type
  ) object JOIN pg_namespace n ON n.oid = object.namespace
  WHERE n.nspname <> 'information_schema' AND n.nspname NOT LIKE 'pg\\_%'
    AND NOT EXISTS (SELECT 1 FROM pg_depend d
                    WHERE d.classid = object.catalog AND d.objid = object.oid AND d.deptype = 'e'))")
if [[ "$occupied" != f && "$replace" != yes ]]; then
  die "$target is not empty; restore into an empty database, or pass --replace-existing-data to delete its contents"
fi

# An extension usually belongs to an administrator, so one that the target has is kept and its
# entries are left out, with the one that creates its schema. One that is missing must be created
# before anything changes.
while read -r extension; do
  [[ -n "$extension" ]] || continue
  state=$(sql --set=extension="$extension" <<'SQL'
SELECT CASE
  WHEN EXISTS (SELECT 1 FROM pg_extension WHERE extname = :'extension') THEN 'installed in '
      || (SELECT nspname FROM pg_extension e JOIN pg_namespace n ON n.oid = extnamespace WHERE extname = :'extension')
  WHEN current_setting('is_superuser') = 'on' OR EXISTS (
      SELECT 1 FROM pg_available_extension_versions WHERE name = :'extension' AND trusted) THEN 'creatable'
  ELSE 'missing' END;
SQL
  )
  case "$state" in
    'installed in '*)
      contents=$(EXTENSION=$extension SCHEMA=${state#installed in } awk '
        BEGIN { name = ENVIRON["EXTENSION"]; quoted = "\"" name "\"" }
        ($4 == "EXTENSION" && $6 == name) || ($4 == "SCHEMA" && $6 == ENVIRON["SCHEMA"]) ||
        ($4 == "COMMENT" && $6 == "EXTENSION" && ($7 == name || $7 == quoted)) { next }
        { print }' <<<"$contents")
      ;;
    creatable) ;;
    *)
      die "$target lacks the extension $extension, which this role may not create; as a PostgreSQL
administrator run CREATE EXTENSION \"$extension\" in that database, then restore again"
      ;;
  esac
done < <(awk '$4 == "EXTENSION" { print $6 }' <<<"$contents")

script() {
  echo 'BEGIN;'
  if [[ "$occupied" != f ]]; then
    cat <<'SQL'
DO $$
DECLARE
    space record;
    object record;
    target record;
BEGIN
    FOR space IN SELECT n.oid, n.nspname, EXISTS (
            SELECT 1 FROM pg_depend member WHERE member.deptype = 'e' AND (
                (member.classid = 'pg_namespace'::regclass AND member.objid = n.oid)
                OR EXISTS (SELECT 1 FROM pg_depend inside
                           WHERE inside.refclassid = 'pg_namespace'::regclass AND inside.refobjid = n.oid
                             AND inside.classid = member.classid AND inside.objid = member.objid))
        ) AS holds_extension
        FROM pg_namespace n
        WHERE n.nspname <> 'information_schema' AND n.nspname NOT LIKE 'pg\_%'
    LOOP
        IF NOT space.holds_extension THEN
            EXECUTE format('DROP SCHEMA %I CASCADE', space.nspname);
            CONTINUE;
        END IF;
        -- Members of an extension stay. The sequence of an identity column goes with its table.
        FOR object IN SELECT d.classid, d.objid FROM pg_depend d
            WHERE d.refclassid = 'pg_namespace'::regclass AND d.refobjid = space.oid AND d.deptype = 'n'
              AND d.classid <> 'pg_extension'::regclass
              AND NOT EXISTS (SELECT 1 FROM pg_depend member WHERE member.classid = d.classid
                              AND member.objid = d.objid AND member.deptype IN ('e', 'i'))
            ORDER BY d.classid <> 'pg_class'::regclass, d.objid
        LOOP
            -- Dropping an earlier object can have dropped this one.
            SELECT * INTO target FROM pg_identify_object(object.classid, object.objid, 0);
            IF target.identity IS NOT NULL THEN
                EXECUTE format('DROP %s %s CASCADE', target.type, target.identity);
            END IF;
        END LOOP;
    END LOOP;
    IF to_regnamespace('public') IS NULL THEN
        CREATE SCHEMA public;
        ALTER SCHEMA public OWNER TO pg_database_owner;
        GRANT USAGE ON SCHEMA public TO PUBLIC;
    END IF;
END $$;
SQL
  fi
  # COMMIT is sent only after pg_restore has emitted the whole dump.
  pg_restore --no-owner --no-privileges --use-list=<(printf '%s\n' "$contents") --file=- "$verified_dump" &&
    echo 'COMMIT;'
}
script | PGOPTIONS="${PGOPTIONS-} -c client_min_messages=warning" sql >/dev/null ||
  die "restoring into $target failed; it was left as it was"

printf 'Restored %s into %s\n' "$dump" "$target"
cat <<'NOTE'
Set FACTORY_CREDENTIAL_ENCRYPTION_KEY to the key that was in use when this backup was made,
or the stored credentials cannot be read. Then start the server.
NOTE
