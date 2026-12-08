#!/usr/bin/env bash
# Records the refusal of a visibility change while the session's run is in flight. The run is held
# open by the fake provider (lib/hold-run.sh); a trap always releases the run and stops what the case
# started. The session is a LOCAL user session with no run binding, so the preflight passes and only
# the live-thread check refuses.
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
source "$(dirname -- "${BASH_SOURCE[0]}")/lib/hold-run.sh"
ORIGINAL_HOME=$(original_home)
if (($# != 2)); then
  printf 'Usage: %s ORIGINAL_LAB NATIVE_CANDIDATE\n' "$0" >&2
  exit 2
fi
db_port=${SCARLETT_PARITY_DB_PORT:-54339}
original_port=${SCARLETT_PARITY_ORIGINAL_PORT:-4137}
native_port=${SCARLETT_PARITY_NATIVE_PORT:-4138}
fake_port=${SCARLETT_PARITY_FAKE_PORT:-4131}
expected_db=postgres://factory:factory@127.0.0.1:$db_port/scarlett_rust_parity
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
  printf 'Use the disposable Scarlett parity database.\n' >&2
  exit 2
fi
source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
candidate=$(realpath -e -- "$2")
[[ -x $lab/node_modules/.bin/mastra ]] || { printf 'Installed original lab dependencies missing.\n' >&2; exit 2; }
for env_file in "$lab"/.env "$lab"/.env.local; do
  [[ ! -e $env_file ]] || { printf 'Refusing a lab with credential files: %s\n' "$env_file" >&2; exit 2; }
done
root=$(mktemp -d "$lab/session-active-run.XXXXXX")
mkdir -p "$root/home"
export TZ=UTC PGOPTIONS='-c timezone=UTC' PGHOST=127.0.0.1 PGPORT=$db_port PGUSER=factory
export DATABASE_URL="$expected_db" SCARLETT_PARITY_DISPOSABLE_DB=yes
export SCARLETT_PARITY_COLD_SESSIONS=yes SCARLETT_PARITY_SOURCE_CONTROL=github
export FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
export FACTORY_STATE_SECRET=oracle-local-only HOME="$root/home" MASTRA_TELEMETRY_DISABLED=1
export MASTRA_GATEWAY_API_KEY=oracle MASTRA_GATEWAY_URL=http://127.0.0.1:$fake_port
export OPENAI_API_KEY=oracle OPENAI_BASE_URL=http://127.0.0.1:$fake_port/v1
export MASTRA_AUTO_REFRESH_PROVIDERS=false
unset GH_TOKEN GITHUB_TOKEN GITLAB_TOKEN GITLAB_ACCESS_TOKEN FACTORY_API_KEY FACTORY_ACCESS_TOKEN ANTHROPIC_API_KEY
SESSION=parity-title-trim
PROVIDER_URL=http://127.0.0.1:$fake_port/v1
trap hold_cleanup EXIT
fake_server=$("$source_dir/build-fake-provider.sh")
pg() { psql "$DATABASE_URL" -XAtq -v ON_ERROR_STOP=1 "$@"; }
# Each case starts from the runner's template, then loads the same fixtures the mutation replay loads.
reset_database() {
  dropdb -h 127.0.0.1 -p "$db_port" -U factory --if-exists --force scarlett_rust_parity >/dev/null
  createdb -h 127.0.0.1 -p "$db_port" -U factory -T scarlett_rust_parity_template scarlett_rust_parity
  for fixture in session-rows session-title session-mutation; do
    psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f "$source_dir/$fixture-fixtures.sql"
  done
}
snapshot() {
  pg -c "SELECT to_jsonb(s)::text FROM source_control_sessions s WHERE s.session_id = '$SESSION';"
}
wait_http() { # wait_http URL PID LOG
  local url=$1 pid=$2 log=$3 _
  for _ in $(seq 1 150); do
    curl -fsS --max-time 1 "$url" >/dev/null 2>&1 && return 0
    kill -0 "$pid" 2>/dev/null || { cat -- "$log" >&2; return 1; }
    sleep 0.2
  done
  cat -- "$log" >&2
  printf 'Not ready: %s\n' "$url" >&2
  return 1
}
start_fake() { # start_fake KIND
  local kind=$1 pid
  setsid env -i PATH="$PATH" HOME="$root/home" FAKE_PROVIDER_PORT=$fake_port \
    FAKE_PROVIDER_LOG="$root/$kind.provider.jsonl" FAKE_PROVIDER_SCRIPT="$root/hold-$kind.json" \
    "$fake_server" >"$root/$kind.provider.log" 2>&1 &
  pid=$!
  hold_track "$pid"
  wait_http "http://127.0.0.1:$fake_port/health" "$pid" "$root/$kind.provider.log"
}
start_original() {
  setsid env HOME="$ORIGINAL_HOME" PORT=$original_port npm --prefix "$lab" run dev >"$root/original.log" 2>&1 &
  local pid=$!
  hold_track "$pid"
  wait_http "http://127.0.0.1:$original_port/health" "$pid" "$root/original.log"
}
start_native() {
  setsid env PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes PORT=$native_port "$candidate" \
    >"$root/native.log" 2>&1 &
  local pid=$!
  hold_track "$pid"
  wait_http "http://127.0.0.1:$native_port/health" "$pid" "$root/native.log"
}
# run_case KIND START_FN PORT: holds one send, attempts the visibility change, then releases.
run_case() {
  local kind=$1 start=$2 port=$3 before after
  HOLD_RELEASE=$root/release-$kind
  rm -f -- "$HOLD_RELEASE" "$root/arrived-$kind"
  hold_script "$root/hold-$kind.json" "$HOLD_RELEASE" "$root/arrived-$kind" 'held reply'
  reset_database
  start_fake "$kind"
  "$start"
  before=$(snapshot)
  hold_send "$port" "$SESSION" 'hold this run' "$root/$kind-send" &
  hold_track "$!"
  local send_pid=$!
  hold_wait_arrived "$root/arrived-$kind"
  curl -sS -o "$root/$kind-visibility.body" -w '%{http_code}' -X PUT \
    -H 'Content-Type: application/json' -H 'accept: application/json' --data '{"visibility":"private"}' \
    "http://127.0.0.1:$port/web/user-sessions/$SESSION/visibility" >"$root/$kind-visibility.status"
  after=$(snapshot)
  [[ $after == "$before" ]] || { printf 'Refused visibility change still altered the session.\n' >&2; return 1; }
  hold_release "$HOLD_RELEASE"
  wait "$send_pid"
  [[ $(<"$root/$kind-send.status") == 200 ]]
  hold_cleanup
}
run_case original start_original "$original_port"
run_case native start_native "$native_port"
[[ $(<"$root/original-visibility.status") == 409 ]]
cmp -- "$root/original-visibility.body" "$root/native-visibility.body"
[[ $(<"$root/native-visibility.status") == 409 ]]
printf 'PASS: a visibility change during a held run is refused with the same 409 body by the original and native candidate; session unchanged; run released.\n'
