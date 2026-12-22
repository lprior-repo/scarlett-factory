#!/usr/bin/env bash
# Back up the native server's PostgreSQL database to a verified custom-format dump.
set -euo pipefail
umask 077
# shellcheck source=native-database-url.sh
source "$(dirname "${BASH_SOURCE[0]}")/native-database-url.sh"

usage='Usage: backup-native.sh [--env-file FILE] BACKUP_DIRECTORY
DATABASE_URL comes from FILE, else the environment, else ~/.config/scarlett/native.env.'
env_file=''
if [[ "${1-}" == --env-file ]]; then
  [[ -n "${2-}" ]] || die "$usage"
  env_file=$2
  shift 2
fi
[[ $# -eq 1 && -n "$1" && "$1" != -* ]] || die "$usage"
load_database_url "$env_file"
refuse_newer_tools pg_dump pg_restore

mkdir -p -- "$1"
directory=$(cd -- "$1" && pwd)
[[ -O "$directory" && "$(stat -c %a -- "$directory")" =~ ^[0-7]?[0-7]00$ ]] ||
  die "$directory must be yours and closed to other users; run chmod 700 on it"

name=scarlett-$(date -u +%Y%m%dT%H%M%SZ).dump
work=$(mktemp -d -- "$directory/.partial.XXXXXX")
trap 'rm -rf -- "$work"' EXIT
pg_dump --no-password --format=custom --file="$work/$name" --dbname="$database_url"
pg_restore --list "$work/$name" >/dev/null
# The list covers only the table of contents. This reads every row back.
pg_restore --file=/dev/null "$work/$name"
(cd -- "$work" && sha256sum -- "$name" >"$name.sha256")
[[ ! -e "$directory/$name" && ! -e "$directory/$name.sha256" ]] || die "$directory/$name exists"
# Data first, so that a crash cannot leave the final name on an incomplete file. Then the whole
# file system, because the new directory entries must last too.
sync -- "$work/$name" "$work/$name.sha256"
mv -- "$work/$name.sha256" "$work/$name" "$directory/"
sync --file-system -- "$directory"

printf 'Backup written and verified: %s\n' "$directory/$name"
cat <<'NOTE'
The dump does not contain FACTORY_CREDENTIAL_ENCRYPTION_KEY. Without that key the stored
credentials cannot be read after a restore. Keep a copy of the key somewhere else.
NOTE
