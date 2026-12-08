#!/usr/bin/env bash
# Capture the original Scarlett's GET /web/github/status headers and bodies for CORS-sensitive requests.
# Runs only under ~/.cache/tmp/netns-run.sh: starts its own throwaway Postgres cluster, no host DB.
# usage: netns-run.sh record-integration-readiness-origin.sh ISOLATED_LAB OUT_JSON
set -euo pipefail
(($# == 2)) || { echo "usage: $0 ISOLATED_LAB OUT_JSON" >&2; exit 2; }
lab=$(realpath -e -- "$1")
out=$2
source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
node_bin=$HOME/.local/share/mise/installs/node/20.20.2/bin
[[ -x $node_bin/node ]] || { echo 'Missing node 20.20.2' >&2; exit 2; }
export PATH="$node_bin:$PATH"
port=54450
app_port=4216
work=$(mktemp -d "${TMPDIR:-/tmp}/integration-origin.XXXXXX")
pgdata="$work/pgdata"
pw_file="$work/pw"
printf 'factory\n' >"$pw_file"
cleanup() {
  [[ -n ${app_pid:-} ]] && kill -- "-$app_pid" 2>/dev/null || true
  pg_ctl -D "$pgdata" -m immediate stop >/dev/null 2>&1 || true
}
trap cleanup EXIT

initdb -D "$pgdata" -U factory --pwfile="$pw_file" -A scram-sha-256 >/dev/null
pg_ctl -D "$pgdata" -o "-p $port -k $work -c listen_addresses=127.0.0.1" -l "$work/pg.log" -w start >/dev/null
db_url="postgres://factory:factory@127.0.0.1:$port/scarlett_origin"
psql "postgres://factory:factory@127.0.0.1:$port/postgres" -qc 'create database scarlett_origin;' >/dev/null

clean=(env -i "PATH=$PATH" "HOME=$work/home" "TMPDIR=$work/tmp" LANG=C.UTF-8 TZ=UTC
  "DATABASE_URL=$db_url" SCARLETT_PARITY_DISPOSABLE_DB=yes PGHOST=127.0.0.1 PGPORT=$port PGUSER=factory
  MASTRA_TELEMETRY_DISABLED=1 MASTRA_OFFLINE=1 FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
  FACTORY_STATE_SECRET=integration-readiness-oracle PORT=$app_port HOST=127.0.0.1
  GITHUB_ACCESS_TOKEN=synthetic-github-token)
mkdir -p "$work/home" "$work/tmp"

boot_app() {
  local name=$1
  setsid "${clean[@]}" npm --prefix "$lab" run dev >"$work/app-$name.log" 2>&1 &
  app_pid=$!
  for _ in $(seq 1 120); do
    curl -fsS "http://127.0.0.1:$app_port/health" >/dev/null 2>&1 && return 0
    sleep 1
  done
  echo "app did not become healthy ($name)" >&2
  return 1
}

record_variant() {
  local variant=$1 seeded
  boot_app bootstrap
  kill -- "-$app_pid" 2>/dev/null || true
  wait "$app_pid" 2>/dev/null || true
  seeded=$(node "$source_dir/integration-readiness-seed.mjs" "$lab" "$variant")
  psql "$db_url" -qc "delete from integration_settings where integration_id='github';" \
    -c "insert into integration_settings (id,integration_id,org_id,user_id,config,created_at,updated_at) values (gen_random_uuid(),'github','local','local','$seeded'::jsonb,now(),now());" >/dev/null
  boot_app "$variant"
  local rows=() req label origin hdr method
  for req in "GET|none|" "GET|allowed|http://localhost:4173" "GET|disallowed|https://untrusted.invalid" "OPTIONS|preflight-allowed|http://localhost:4173"; do
    IFS='|' read -r method label origin <<<"$req"
    hdr=()
    [[ -n $origin ]] && hdr=(-H "Origin: $origin")
    [[ $method == OPTIONS ]] && hdr+=(-H 'Access-Control-Request-Method: GET')
    curl -sS --max-time 30 -X "$method" -D "$work/headers" -o "$work/body" "${hdr[@]}" \
      "http://127.0.0.1:$app_port/web/github/status"
    rows+=("$(jq -nc --arg variant "$variant" --arg method "$method" --arg label "$label" \
      --arg origin "$origin" --rawfile headers "$work/headers" --rawfile body "$work/body" \
      '{variant:$variant,method:$method,label:$label,origin:(if $origin=="" then null else $origin end),raw_headers:$headers,body:$body}')")
  done
  kill -- "-$app_pid" 2>/dev/null || true
  wait "$app_pid" 2>/dev/null || true
  seeded=$(node "$source_dir/integration-readiness-seed.mjs" "$lab" "$variant")
  psql "$db_url" -qc "delete from integration_settings where integration_id='github';" \
    -c "insert into integration_settings (id,integration_id,org_id,user_id,config,created_at,updated_at) values (gen_random_uuid(),'github','local','local','$seeded'::jsonb,now(),now());" >/dev/null
  boot_app "$variant"
  local rows=()
  local req
  for req in "none|" "allowed|http://localhost:4173" "disallowed|https://untrusted.invalid"; do
    local label=${req%%|*} origin=${req#*|} hdr=()
    [[ -n $origin ]] && hdr=(-H "Origin: $origin")
    rows+=("$(curl -sS -D - -o "$work/body" "${hdr[@]}" "http://127.0.0.1:$app_port/web/github/status" |
      jq -Rsc --arg variant "$variant" --arg label "$label" --arg origin "$origin" \
        --rawfile body "$work/body" \
        '{variant:$variant,method:"GET",label:$label,origin:(if $origin=="" then null else $origin end),raw_headers:.,body:$body}')")
  done
  rows+=("$(curl -sS -D - -o "$work/body" -X OPTIONS -H "Origin: http://localhost:4173" \
    -H 'Access-Control-Request-Method: GET' "http://127.0.0.1:$app_port/web/github/status" |
    jq -Rsc --arg variant "$variant" --rawfile body "$work/body" \
      '{variant:$variant,method:"OPTIONS",label:"preflight-allowed",origin:"http://localhost:4173",raw_headers:.,body:$body}')")
  kill -- "-$app_pid" 2>/dev/null || true
  wait "$app_pid" 2>/dev/null || true
  app_pid=
  printf '%s\n' "${rows[@]}"
}

{
  for variant in healthy mismatch corrupt; do
    record_variant "$variant"
  done
} | jq -s '.' >"$out"
printf 'wrote %s\n' "$out"
