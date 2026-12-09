#!/usr/bin/env bash
# Replay the pinned GitLab issue-read recording and store-error oracle against the native candidate.
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi

if (($# != 3)); then
    printf 'usage: %s ORIGINAL_RECORDING GITLAB_ISSUE_FIXTURE CANDIDATE\n' "${0##*/}" >&2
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

recording=$(realpath -e -- "$1")
fixture=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
rust_anything=${RECORDER:-$(command -v rust-anything)} || { printf 'Missing rust-anything CLI.\n' >&2; exit 2; }
rust_anything=$(realpath -e -- "$rust_anything")
rust_anything_node=$(command -v node) || { printf 'Missing node for the rust-anything CLI.\n' >&2; exit 2; }
for tool in curl jq psql realpath ss tail; do
    command -v "$tool" >/dev/null || { printf 'Missing required tool: %s\n' "$tool" >&2; exit 2; }
done
[[ -d $recording/rust/app-cases/http && -x $fixture && -x $candidate ]] || {
    printf 'Original recording must be a directory; fixture and candidate must be executable.\n' >&2
    exit 2
}
store_dir=$(dirname -- "$recording")/store-error
[[ -s $store_dir/path && -s $store_dir/status && -s $store_dir/body ]] || {
    printf 'Missing original store-error recording under %s.\n' "$store_dir" >&2
    exit 2
}
expected_cases=$(find "$recording/rust/app-cases/http" -maxdepth 1 -name '*.toml' | wc -l)
[[ $expected_cases == 9 ]] || { printf 'Expected 9 original issue cases, got %s.\n' "$expected_cases" >&2; exit 2; }
for port in 4131 4132 43973; do
    if ss -Hln "sport = :$port" | grep -q .; then
        printf 'Refusing: TCP port %s is already occupied.\n' "$port" >&2
        exit 2
    fi
done

work=$(mktemp -d "${TMPDIR:-/tmp}/gitlab-issue-replay.XXXXXX")
mkdir -p -- "$work/home" "$work/tmp" "$work/bin"
# Only curl is whitelisted on the replay PATH; the candidate runs with PATH=/nonexistent.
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

fixture_log=$work/fixture.jsonl
fixture_pid=
candidate_pid=
stop_processes() {
    if [[ -n ${candidate_pid:-} ]]; then
        kill -TERM "$candidate_pid" 2>/dev/null || true
        wait "$candidate_pid" 2>/dev/null || true
        candidate_pid=
    fi
    if [[ -n ${fixture_pid:-} ]]; then
        kill -TERM "$fixture_pid" 2>/dev/null || true
        wait "$fixture_pid" 2>/dev/null || true
        fixture_pid=
    fi
}
trap stop_processes EXIT

# Same synthetic subscription rows the recording DB received; candidate must read them from its own DB.
psql "$expected_db" -XAtq -v ON_ERROR_STOP=1 -f "$(dirname -- "$(realpath -e -- "${BASH_SOURCE[0]}")")/gitlab-issue-read-seed.sql" >"$work/seed.log" 2>&1 || { cat "$work/seed.log" >&2; exit 1; }
env -i "PATH=$work/bin" "HOME=$work/home" "$fixture" 43973 "$fixture_log" >"$work/fixture.stdout" 2>"$work/fixture.stderr" &
fixture_pid=$!
fixture_ready=false
for ((attempt = 0; attempt < 100; attempt++)); do
    if "$work/bin/curl" --noproxy '*' -fsS --max-time 1 http://127.0.0.1:43973/health >/dev/null 2>&1; then
        fixture_ready=true
        break
    fi
    kill -0 "$fixture_pid" 2>/dev/null || break
    sleep .1
done
if [[ $fixture_ready != true ]]; then
    cat "$work/fixture.stderr" >&2
    printf 'GitLab issue fixture did not become ready.\n' >&2
    exit 1
fi

app_env=(env -i "PATH=$recorder_path" "HOME=$work/home" "TMPDIR=$work/tmp" LANG=C.UTF-8 TZ=UTC
    "DATABASE_URL=$expected_db" SCARLETT_PARITY_DISPOSABLE_DB=yes PGHOST=127.0.0.1 PGPORT=$SCARLETT_PARITY_PG_PORT PGUSER=factory
    PGOPTIONS='-c timezone=UTC' MASTRA_TELEMETRY_DISABLED=1 MASTRA_OFFLINE=1 MASTRA_AUTO_REFRESH_PROVIDERS=false
    "FACTORY_CREDENTIAL_ENCRYPTION_KEY=$FACTORY_CREDENTIAL_ENCRYPTION_KEY" "FACTORY_STATE_SECRET=$FACTORY_STATE_SECRET"
    SCARLETT_PARITY_LOCAL_GITLAB_STATUS=yes HOST=127.0.0.1 PORT=4131
    GITLAB_ACCESS_TOKEN=synthetic-gitlab-issue-read-token GITLAB_ACCESS_TOKEN_TYPE=personal
    GITLAB_BASE_URL=http://127.0.0.1:43973)

staged=$work/app-replay
mkdir -p -- "$staged"
cp -a -- "$recording/rust" "$staged/"
report=$work/replay.json
if ! "${app_env[@]}" "$rust_anything" app replay "$staged" --build "$native_wrapper" --json >"$report"; then
    cat "$report" >&2
    exit 1
fi
jq -e --argjson n "$expected_cases" '.total == $n and .passed == $n and .fallback.cases == 0' "$report" >/dev/null || {
    cat "$report" >&2
    printf 'Native issue replay mismatch or bridge fallback.\n' >&2
    exit 1
}
[[ -s $fixture_log ]] || { printf 'Native issue replay made no loopback GitLab requests.\n' >&2; exit 1; }

# Store error: the candidate runs with the binding table hidden, as the original did when recorded.
store_path=$(cat "$store_dir/path")
expected_store_status=$(cat "$store_dir/status")
sql() { psql "$expected_db" -XAtq -v ON_ERROR_STOP=1 "$@"; }
restore_binding_table() {
    sql -c "ALTER TABLE intake_source_subscriptions_parity_hidden RENAME TO intake_source_subscriptions;" >/dev/null 2>&1 || true
}
trap 'restore_binding_table; stop_processes' EXIT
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
sql -c "ALTER TABLE intake_source_subscriptions RENAME TO intake_source_subscriptions_parity_hidden;"
store_status=$(curl --noproxy '*' -sS -o "$work/store.body" -w '%{http_code}' "http://127.0.0.1:4132$store_path") || store_status=000
restore_binding_table
[[ $store_status == "$expected_store_status" ]] &&
    cmp -s "$store_dir/body" "$work/store.body" || {
    printf 'Native store-error response differed: %s\n' "$store_status" >&2
    cat "$work/store.body" >&2
    exit 1
}

stop_processes
trap - EXIT
printf 'PASS: %s original GitLab issue-read cases and the store-error oracle matched the native candidate with no bridge fallback. %s\n' \
    "$expected_cases" "$work"
