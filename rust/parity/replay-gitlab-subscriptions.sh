#!/usr/bin/env bash
# Replay the pinned GitLab subscriptions recordings and store-error oracle against the native candidate.
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi

if (($# != 2)); then
    printf 'usage: %s ORIGINAL_PROOF_DIR CANDIDATE\n' "${0##*/}" >&2
    exit 2
fi
expected_db=postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity}
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
    printf 'Refusing: exact disposable parity DB opt-in and URL are required.\n' >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    if [[ ${interface//[[:space:]]/} != lo ]]; then
        printf 'Refusing: replay requires a network namespace with loopback as its only interface.\n' >&2
        exit 2
    fi
done </proc/net/dev
: "${FACTORY_CREDENTIAL_ENCRYPTION_KEY:?}" "${FACTORY_STATE_SECRET:?}"

proof=$(realpath -e -- "$1")
candidate=$(realpath -e -- "$2")
rust_anything=${RECORDER:-$(command -v rust-anything)} || { printf 'Missing rust-anything CLI.\n' >&2; exit 2; }
rust_anything=$(realpath -e -- "$rust_anything")
rust_anything_node=$(command -v node) || { printf 'Missing node for the rust-anything CLI.\n' >&2; exit 2; }
for tool in curl jq psql realpath ss tail; do
    command -v "$tool" >/dev/null || { printf 'Missing required tool: %s\n' "$tool" >&2; exit 2; }
done
[[ -x $candidate ]] || { printf 'Candidate must be executable.\n' >&2; exit 2; }
happy_recording=$proof/happy/recording
head_recording=$proof/head/recording
malformed_recording=$proof/malformed/recording
store_dir=$proof/store-error
[[ -d $happy_recording/rust && -d $head_recording/rust && -d $malformed_recording/rust && -s $store_dir/path && -s $store_dir/status && -s $store_dir/body ]] || {
    printf 'Missing original subscriptions recordings under %s.\n' "$proof" >&2
    exit 2
}
for port in 4131 4132; do
    if ss -Hln "sport = :$port" | grep -q .; then
        printf 'Refusing: TCP port %s is already occupied.\n' "$port" >&2
        exit 2
    fi
done

work=$(mktemp -d "${TMPDIR:-/tmp}/gitlab-subscriptions-replay.XXXXXX")
mkdir -p -- "$work/home" "$work/tmp" "$work/bin"
ln -s -- "$(command -v curl)" "$work/bin/curl"
if "$work/bin/curl" --version >/dev/null 2>&1; then :; else
    printf 'Could not prepare the Node-free replay PATH.\n' >&2
    exit 2
fi
if PATH="$work/bin" command -v node >/dev/null 2>&1; then
    printf 'Refusing: replay PATH unexpectedly contains Node.\n' >&2
    exit 2
fi
recorder_path=$(dirname -- "$rust_anything_node"):$work/bin
native_wrapper=$work/run-native
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" >"$native_wrapper"
chmod +x "$native_wrapper"

candidate_pid=
stop_candidate() {
    if [[ -n ${candidate_pid:-} ]]; then
        kill -TERM "$candidate_pid" 2>/dev/null || true
        wait "$candidate_pid" 2>/dev/null || true
        candidate_pid=
    fi
}
sql() { psql "$expected_db" -XAtq -v ON_ERROR_STOP=1 "$@"; }
restore_subscriptions_table() {
    sql -c "ALTER TABLE integration_subscriptions_parity_hidden RENAME TO integration_subscriptions;" >/dev/null 2>&1 || true
}
trap 'restore_subscriptions_table; stop_candidate' EXIT

app_env=(env -i "PATH=$recorder_path" "HOME=$work/home" "TMPDIR=$work/tmp" LANG=C.UTF-8 TZ=UTC
    "DATABASE_URL=$expected_db" SCARLETT_PARITY_DISPOSABLE_DB=yes PGHOST=127.0.0.1 PGPORT=$SCARLETT_PARITY_PG_PORT PGUSER=factory
    PGOPTIONS='-c timezone=UTC' MASTRA_TELEMETRY_DISABLED=1 MASTRA_OFFLINE=1 MASTRA_AUTO_REFRESH_PROVIDERS=false
    "FACTORY_CREDENTIAL_ENCRYPTION_KEY=$FACTORY_CREDENTIAL_ENCRYPTION_KEY" "FACTORY_STATE_SECRET=$FACTORY_STATE_SECRET"
    SCARLETT_PARITY_LOCAL_GITLAB_STATUS=yes HOST=127.0.0.1 PORT=4131
    GITLAB_ACCESS_TOKEN=synthetic-gitlab-subscriptions-token GITLAB_ACCESS_TOKEN_TYPE=personal
    GITLAB_BASE_URL=http://127.0.0.1:43973)

count=0
# Recreate the recorder's fixture rows per case: the recorder's last step leaves a malformed row behind.
seed_rows() {
    psql "$expected_db" -Xq -v ON_ERROR_STOP=1 \
        -v session=f9000000-0000-4000-8000-000000000001 -v thread=fb000000-0000-4000-8000-000000000001 \
        -v resource=f8000000-0000-4000-8000-000000000001 -v project=ea100000-0000-4000-8000-000000000001 <<'SQL'
BEGIN;
DELETE FROM integration_subscriptions WHERE id IN ('f0000000-0000-4000-8000-000000000001', 'f0000000-0000-4000-8000-000000000002');
INSERT INTO integration_subscriptions
  (id, integration_id, org_id, target_key, session_id, resource_id, thread_id, status, data, created_at, updated_at)
VALUES
  ('f0000000-0000-4000-8000-000000000001', 'gitlab', 'local',
   'change-request:gitlab:gitlab.example:' || :'project' || ':42', :'session', NULL, :'thread',
   'subscribed', '{"host":"gitlab.example","projectPath":"acme/alpha","changeRequestId":"42"}',
   '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
  ('f0000000-0000-4000-8000-000000000002', 'gitlab', 'local',
   'change-request:gitlab:gitlab.example:' || :'project' || ':99', :'resource', NULL, :'thread',
   'subscribed', '{"host":"gitlab.example","projectPath":"acme/beta","changeRequestId":"99"}',
   '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
COMMIT;
SQL
}

for recording in "$happy_recording" "$head_recording" "$malformed_recording"; do
    seed_rows
    if [[ $recording == "$malformed_recording" ]]; then
        sql -c "UPDATE integration_subscriptions SET data = 'null'::jsonb WHERE id = 'f0000000-0000-4000-8000-000000000001';"
    fi
    staged=$work/$(basename -- "$(dirname -- "$recording")")
    mkdir -p -- "$staged"
    cp -a -- "$recording/rust" "$staged/"
    report=$work/$(basename -- "$staged").replay.json
    if ! "${app_env[@]}" "$rust_anything" app replay "$staged" --build "$native_wrapper" --json >"$report"; then
        cat "$report" >&2
        exit 1
    fi
    jq -e '.total == 1 and .passed == 1 and .fallback.cases == 0' "$report" >/dev/null || {
        cat "$report" >&2
        printf 'Native subscriptions replay mismatch or bridge fallback for %s.\n' "$recording" >&2
        exit 1
    }
    count=$((count + 1))
done

# Store error: hide the subscriptions table on the candidate, request, and restore it.
store_path=$(cat "$store_dir/path")
expected_store_status=$(cat "$store_dir/status")
store_env=("${app_env[@]/PORT=4131/PORT=4132}")
"${store_env[@]}" "$native_wrapper" >"$work/store-candidate.log" 2>&1 &
candidate_pid=$!
candidate_ready=false
for ((attempt = 0; attempt < 150; attempt++)); do
    if curl --noproxy '*' -fsS --max-time 1 http://127.0.0.1:4132/health >/dev/null 2>&1; then
        candidate_ready=true
        break
    fi
    kill -0 "$candidate_pid" 2>/dev/null || break
    sleep .1
done
[[ $candidate_ready == true ]] || { cat "$work/store-candidate.log" >&2; printf 'Native candidate did not become ready for store error.\n' >&2; exit 1; }
sql -c "ALTER TABLE integration_subscriptions RENAME TO integration_subscriptions_parity_hidden;"
store_status=$(curl --noproxy '*' -sS -o "$work/store.body" -w '%{http_code}' "http://127.0.0.1:4132$store_path") || store_status=000
restore_subscriptions_table
[[ $store_status == "$expected_store_status" ]] &&
    cmp -s "$store_dir/body" "$work/store.body" || {
    printf 'Native store-error response differed: %s\n' "$store_status" >&2
    cat "$work/store.body" >&2
    exit 1
}

stop_candidate
trap - EXIT
printf 'PASS: %s original GitLab subscriptions recordings and the store-error oracle matched the native candidate with no bridge fallback. %s\n' \
    "$count" "$work"
