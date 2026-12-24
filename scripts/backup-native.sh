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

# Serialize backup naming and publication. The directory is private, so the persistent lock file
# and its descriptor are private too.
exec {backup_lock}>>"$directory/.backup-native.lock"
flock -x "$backup_lock"

stamp=$(date -u +%Y%m%dT%H%M%SZ)
name=scarlett-$stamp.dump
suffix=0
while [[ -e "$directory/$name" || -L "$directory/$name" || -e "$directory/$name.sha256" || -L "$directory/$name.sha256" ]]; do
  ((suffix += 1))
  name=scarlett-$stamp-$suffix.dump
done
work=$(mktemp -d -- "$directory/.partial.XXXXXX")
trap 'rm -rf -- "$work"' EXIT
pg_dump --no-password --format=custom --file="$work/$name" --dbname="$database_url"
pg_restore --list "$work/$name" >/dev/null
# The list covers only the table of contents. This reads every row back.
pg_restore --file=/dev/null "$work/$name"
(cd -- "$work" && sha256sum -- "$name" >"$name.sha256")
[[ ! -e "$directory/$name" && ! -e "$directory/$name.sha256" ]] || die "$directory/$name exists"
# Publish the dump first and its checksum last. A crash between the two leaves an unverified dump,
# which restore refuses, rather than a previous dump paired with a new checksum. Hard links provide
# atomic no-clobber creation even if another process creates either name without taking our lock.
sync -- "$work/$name" "$work/$name.sha256"
ln -- "$work/$name" "$directory/$name" || die "$directory/$name already exists; refusing to overwrite it"
if ! ln -- "$work/$name.sha256" "$directory/$name.sha256"; then
  rm -f -- "$directory/$name"
  die "$directory/$name.sha256 already exists; refusing to overwrite it"
fi
sync --file-system -- "$directory"

printf 'Backup written and verified: %s\n' "$directory/$name"
cat <<'NOTE'
The dump holds the database only. To restore on another machine, also keep copies of these,
somewhere else and closed to other users. The names are settings in native.env and in the
service unit; the paths are the unit's defaults.
  FACTORY_CREDENTIAL_ENCRYPTION_KEY  the key itself; stored credentials cannot be read without it
  SCARLETT_ARTIFACT_STORE            ~/.local/state/scarlett/artifacts
  SCARLETT_VERIFICATION_REQUESTS     ~/.local/state/scarlett/verification/requests
  SCARLETT_VERIFIED_RECEIPTS         ~/.local/state/scarlett/verification/receipts
  SCARLETT_VERIFIER_PUBLIC_KEY       ~/.config/scarlett/verifier/verifier.pub
  SCARLETT_VERIFIER_POLICY           ~/.config/scarlett/verifier/policy.json
Also keep the rest of ~/.config/scarlett (native.env, the funding policy, the repository map) and
the verifier's private signing key. Stop the server before copying, so that files and dump agree.
NOTE
