#!/usr/bin/env bash
# Record Scarlett's GitHub integration-readiness behavior for three stored-settings states.
# No outbound traffic: the GitHub token is synthetic and every case is a single GET /web/github/status.
set -euo pipefail

if (($# != 2)); then
  echo "usage: $0 ISOLATED_LAB RECORDER" >&2
  exit 2
fi
expected_db=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
  echo 'Refusing: exact disposable parity DB opt-in and URL are required.' >&2
  exit 2
fi
while IFS=: read -r interface _; do
  [[ $interface != *'|'* ]] || continue
  if [[ ${interface//[[:space:]]/} != lo ]]; then
    echo 'Refusing: recorder must run in a namespace with loopback as its only interface.' >&2
    exit 2
  fi
done </proc/net/dev
for tool in ss curl jq realpath npm psql pg_dump; do
  command -v "$tool" >/dev/null || { echo "Missing $tool" >&2; exit 2; }
done
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
original_config="$lab/src/mastra/index.ts"
[[ -f $original_config ]] || { echo "Missing original Scarlett config: $original_config" >&2; exit 2; }
grep -Fq 'auth: new LocalFactoryAuth()' "$original_config" || {
  echo 'Refusing: original source no longer configures Scarlett LocalFactoryAuth.' >&2; exit 2;
}
grep -Fq 'process.env.GITHUB_ACCESS_TOKEN' "$original_config" || {
  echo 'Refusing: original source no longer reads GITHUB_ACCESS_TOKEN.' >&2; exit 2;
}
for env_file in "$lab"/.env*; do
  [[ ${env_file##*/} == .env.example || ( ! -e $env_file && ! -L $env_file ) ]] || {
    echo 'Refusing: original lab contains a runtime env file.' >&2; exit 2;
  }
done
if ss -Hln 'sport = :4206' | grep -q .; then
  echo 'Refusing: TCP port 4206 is already occupied.' >&2; exit 2
fi
[[ -x $recorder ]] || { echo 'Recorder must be executable.' >&2; exit 2; }

recording=$(mktemp -d "$lab/integration-readiness-oracle.XXXXXX")
mkdir -p "$recording/home" "$recording/tmp"
# Snapshot the two integration tables so the shared DB is left exactly as found.
snapshot="$recording/integration-tables.sql"
pg_dump --data-only --no-owner -t integration_settings -t integration_connections \
  "$expected_db" >"$snapshot"
restore_db() {
  psql "$expected_db" -qc 'truncate integration_settings, integration_connections;' >/dev/null
  psql "$expected_db" -q -f "$snapshot" >/dev/null
}
trap restore_db EXIT

clean=(env -i "PATH=$PATH" "HOME=$recording/home" "TMPDIR=$recording/tmp" LANG=C.UTF-8 TZ=UTC
  "DATABASE_URL=$expected_db" SCARLETT_PARITY_DISPOSABLE_DB=yes PGHOST=127.0.0.1 PGPORT=54339 PGUSER=factory
  MASTRA_TELEMETRY_DISABLED=1 MASTRA_OFFLINE=1 FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
  FACTORY_STATE_SECRET=integration-readiness-oracle PORT=4206 HOST=127.0.0.1
  GITHUB_ACCESS_TOKEN=synthetic-github-token)

restore_db
for variant in healthy mismatch corrupt; do
  name="github-status-$variant"
  input="$recording/$name-inputs.jsonl"
  jq -nc --arg name "$name" '{name:$name,method:"GET",path:"/web/github/status"}' >"$input"
  restore_db
  seeded=$(node "$source_dir/integration-readiness-seed.mjs" "$lab" "$variant")
  printf '%s\n' "$seeded" >"$recording/$name.seed.json"
  psql "$expected_db" -qc "delete from integration_settings where integration_id='github';" \
    -c "insert into integration_settings (id,integration_id,org_id,user_id,config,created_at,updated_at) values (gen_random_uuid(),'github','local','local','$seeded'::jsonb,now(),now());" >/dev/null
  mkdir -- "$recording/$name"
  "${clean[@]}" "$recorder" app record "$recording/$name" --name "$name" --http --no-traps \
    --port 4206 --inputs "$input" --ready 'GET /health' --json \
    -- npm --prefix "$lab" run dev >"$recording/$name.record.json" || {
      cat "$recording/$name.record.json" >&2
      exit 1
    }
  jq -e '.cases == 1 and (.recorded | length == 1)' "$recording/$name.record.json" >/dev/null || {
    cat "$recording/$name.record.json" >&2
    echo "Recorder did not preserve the single original response for $name." >&2
    exit 1
  }
  dir=$(jq -er '.dir' "$recording/$name.record.json")
  status=$(awk '/^status = / {print $3}' "$dir/$name.toml")
  body="$dir/$name.body"
  jq -nc --arg name "$name" --argjson status "$status" --slurpfile body "$body" \
    '{name:$name,status:$status,body:$body[0]}'
done
restore_db
trap - EXIT
printf 'PASS: %s original GitHub integration-readiness recordings. %s\n' 3 "$recording"
