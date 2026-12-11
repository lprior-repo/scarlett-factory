#!/usr/bin/env bash
# Compare GET /web/user-sessions/{id} capabilities across owner, peer, factory-principal and lock branches.
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)
if (($# != 3)); then
  printf 'Usage: %s ORIGINAL_LAB RECORDER NATIVE_CANDIDATE\n' "$0" >&2
  exit 2
fi
db_port=${SCARLETT_PARITY_DB_PORT:-54339}
original_port=${SCARLETT_PARITY_ORIGINAL_PORT:-4137}
expected_db=postgres://factory:factory@127.0.0.1:$db_port/scarlett_rust_parity
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
  printf 'Use the disposable Scarlett parity database.\n' >&2
  exit 2
fi
source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
[[ -x $lab/node_modules/.bin/mastra ]] || { printf 'Installed original lab dependencies missing.\n' >&2; exit 2; }
for env_file in "$lab"/.env "$lab"/.env.local; do
  [[ ! -e $env_file ]] || { printf 'Refusing a lab with credential files: %s\n' "$env_file" >&2; exit 2; }
done
root=$(mktemp -d "$lab/user-session-detail.XXXXXX")
mkdir -p "$root/home"
export TZ=UTC PGOPTIONS='-c timezone=UTC' PGHOST=127.0.0.1 PGPORT=$db_port PGUSER=factory
export DATABASE_URL="$expected_db" SCARLETT_PARITY_DISPOSABLE_DB=yes
export SCARLETT_PARITY_COLD_SESSIONS=yes SCARLETT_PARITY_SOURCE_CONTROL=github
export FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
export FACTORY_STATE_SECRET=user-session-detail-private HOME="$root/home" MASTRA_TELEMETRY_DISABLED=1
unset GH_TOKEN GITHUB_TOKEN GITLAB_TOKEN GITLAB_ACCESS_TOKEN FACTORY_API_KEY FACTORY_ACCESS_TOKEN
unset OPENAI_API_KEY ANTHROPIC_API_KEY
make_inputs() {
  local out=$1 base=/web/user-sessions
  : >"$out"
  add() { jq -cn --arg name "$1" --arg path "$base/$2" \
    '{name:$name,method:"GET",path:$path,headers:{accept:"application/json"}}' >>"$out"; }
  add detail-owner parity-detail-owner
  add detail-peer-org parity-detail-peer-org
  add detail-peer-factory parity-detail-peer-factory
  add detail-peer-slack parity-detail-peer-slack
  add detail-peer-side parity-detail-peer-side
  add detail-peer-card parity-detail-peer-card
  add detail-peer-noproject parity-detail-peer-noproject
  add detail-peer-private parity-detail-peer-private
  add detail-other-org parity-title-other-org
  add detail-missing parity-detail-missing
}
make_inputs "$root/inputs.jsonl"
load_fixtures() {
  psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f "$source_dir/session-rows-fixtures.sql"
  psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f "$source_dir/session-title-fixtures.sql"
  psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f "$source_dir/session-mutation-fixtures.sql"
  psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f "$source_dir/user-session-detail-fixtures.sql"
}
load_fixtures
PORT=$original_port "$recorder" app record "$root" --name user-session-detail --http --no-traps \
  --inputs "$root/inputs.jsonl" --ready 'GET /health' --ready-timeout 120 -- \
  env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$lab" run dev
http="$root/rust/app-cases/http"
caps() { jq -c '.session.capabilities' "$http/$1.body"; }
for n in detail-owner detail-peer-org detail-peer-factory detail-peer-slack detail-peer-side detail-peer-card detail-peer-noproject detail-peer-private detail-other-org detail-missing; do
  printf 'DUMP %s %s %s\n' "$n" "$(grep -h '^status' "$http/$n.toml" 2>/dev/null)" "$(jq -c '{c:.session.capabilities,l:.session.ownershipLock,p:.session.factoryProjectId,o:.session.userId,v:.session.visibility}' "$http/$n.body" 2>/dev/null)"
done >&2
assert_caps() {
  local name=$1 expected=$2 actual
  actual=$(caps "$name")
  if ! grep -Fxq "status = 200" "$http/$name.toml" || [[ $actual != "$expected" ]]; then
    printf 'MISMATCH %s: status=%s caps=%s expected=%s\n' "$name" "$(grep -h '^status' "$http/$name.toml")" "$actual" "$expected" >&2
    return 1
  fi
}
assert_caps detail-owner '{"recreateSandbox":false,"takeOwnership":false,"switchModel":true}'
assert_caps detail-peer-org '{"recreateSandbox":false,"takeOwnership":true,"switchModel":false}'
assert_caps detail-peer-factory '{"recreateSandbox":false,"takeOwnership":true,"switchModel":true}'
assert_caps detail-peer-slack '{"recreateSandbox":false,"takeOwnership":false,"switchModel":false,"ownershipLock":"slack-thread"}'
assert_caps detail-peer-side '{"recreateSandbox":false,"takeOwnership":false,"switchModel":false,"ownershipLock":"side-session"}'
assert_caps detail-peer-card '{"recreateSandbox":false,"takeOwnership":false,"switchModel":false,"ownershipLock":"card"}'
assert_caps detail-peer-noproject '{"recreateSandbox":false,"takeOwnership":true,"switchModel":false}'
grep -Fxq "status = 404" "$http/detail-peer-private.toml"
grep -Fxq "status = 404" "$http/detail-other-org.toml"
grep -Fxq "status = 404" "$http/detail-missing.toml"
printf 'Recorded %s detail cases in %s\n' "$(wc -l <"$root/inputs.jsonl")" "$root"
