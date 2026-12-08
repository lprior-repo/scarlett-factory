#!/usr/bin/env bash
# Compare the recorded Jira platform-mode status oracles against the native candidate, with Node absent.
# Starts its own disposable PostgreSQL cluster; run it in a loopback-only network namespace (run-all-replays.sh or netns-run.sh).
set -euo pipefail

if (($# != 3)); then
    printf 'usage: %s ORIGINAL_RECORDING_ROOT JIRA_PLATFORM_CONNECT_FIXTURE CANDIDATE\n' "${0##*/}" >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    if [[ ${interface//[[:space:]]/} != lo ]]; then
        printf 'Refusing: replay requires a network namespace with loopback as its only interface.\n' >&2
        exit 2
    fi
done </proc/net/dev

original_root=$(realpath -e -- "$1")
fixture=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
rust_anything=$(command -v rust-anything) || { printf 'Missing rust-anything CLI.\n' >&2; exit 2; }
rust_anything=$(realpath -e -- "$rust_anything")
# The CLI is a Node script; the clean replay PATH has no node, so the absolute node runs it.
node_bin=$(realpath -e -- "$(command -v node)") || { printf 'Missing node.\n' >&2; exit 2; }
for tool in curl jq realpath ss tail initdb pg_ctl createdb; do
    command -v "$tool" >/dev/null || { printf 'Missing required tool: %s\n' "$tool" >&2; exit 2; }
done
[[ -d $original_root && -x $fixture && -x $candidate ]] || {
    printf 'Original recordings must be a directory; fixture and candidate must be executable.\n' >&2
    exit 2
}

cases=(empty active mixed not-connected unauthorized upstream-failure malformed-json no-project-id)
for profile in "${cases[@]}"; do
    name="jira-status-platform-$profile"
    case_dir="$original_root/$name/rust/app-cases/http"
    [[ -s $case_dir/$name.toml && -s $case_dir/$name.body && -s $original_root/$name/rust/app-cases/rust-anything.json ]] || {
        printf 'Missing original recording for %s.\n' "$name" >&2
        exit 2
    }
done
if ss -Hln 'sport = :4208' | grep -q . || ss -Hln 'sport = :44208' | grep -q .; then
    printf 'Refusing: TCP port 4208 or 44208 is already occupied.\n' >&2
    exit 2
fi

script_dir=$(dirname -- "${BASH_SOURCE[0]}")
# shellcheck source=jira-platform-status-postgres.sh
source "$script_dir/jira-platform-status-postgres.sh"
work=
fixture_pid=
stop_fixture() {
    if [[ -n ${fixture_pid:-} ]]; then
        kill -TERM "$fixture_pid" 2>/dev/null || true
        wait "$fixture_pid" 2>/dev/null || true
        fixture_pid=
    fi
}
cleanup() {
    local status=$?
    stop_fixture
    jira_status_pg_stop "$status"
}
trap cleanup EXIT
jira_status_pg_start

work=$(mktemp -d "${TMPDIR:-/tmp}/jira-platform-status-replay.XXXXXX")
mkdir -p -- "$work/home" "$work/tmp" "$work/bin"
fixture_log=$work/fixture.jsonl
: >"$fixture_log"
# The only PATH given to app replay: curl is whitelisted and Node is absent.
ln -s -- "$(command -v curl)" "$work/bin/curl"
if PATH="$work/bin" command -v node >/dev/null 2>&1; then
    printf 'Refusing: replay PATH unexpectedly contains Node.\n' >&2
    exit 2
fi
native_wrapper=$work/run-native
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" >"$native_wrapper"
chmod +x "$native_wrapper"

env -i "PATH=$work/bin" "HOME=$work/home" "$fixture" "$fixture_log" >"$work/fixture.stdout" 2>"$work/fixture.stderr" &
fixture_pid=$!
fixture_ready=false
for ((attempt = 0; attempt < 100; attempt++)); do
    if "$work/bin/curl" --noproxy '*' -fsS --max-time 1 http://127.0.0.1:44208/health >/dev/null 2>&1; then
        fixture_ready=true
        break
    fi
    kill -0 "$fixture_pid" 2>/dev/null || break
    sleep .1
done
if [[ $fixture_ready != true ]]; then
    cat "$work/fixture.stderr" >&2
    printf 'Jira platform Connect fixture did not become ready.\n' >&2
    exit 1
fi

count=0
for profile in "${cases[@]}"; do
    name="jira-status-platform-$profile"
    source="$original_root/$name"
    fixture_profile=$profile
    project_env=("MASTRA_PROJECT_ID=00000000-0000-4000-8000-0000000000aa")
    if [[ $profile == no-project-id ]]; then
        fixture_profile=active
        project_env=()
    fi
    staged="$work/$name"
    mkdir -p -- "$staged"
    cp -a -- "$source/rust" "$staged/"
    start_line=$(wc -l <"$fixture_log")
    clean=(env -i "PATH=$work/bin" "HOME=$work/home" "TMPDIR=$work/tmp" LANG=C.UTF-8 TZ=UTC
        HOST=127.0.0.1 PORT=4208 "DATABASE_URL=$JIRA_STATUS_DATABASE_URL" SCARLETT_PARITY_DISPOSABLE_DB=yes
        MASTRA_TELEMETRY_DISABLED=1 MASTRA_OFFLINE=1
        MASTRA_AUTO_REFRESH_PROVIDERS=false
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
        FACTORY_STATE_SECRET=jira-platform-status-native-replay
        "MASTRA_PLATFORM_ACCESS_TOKEN=synthetic-platform-token"
        "MASTRA_INTEGRATIONS_API_URL=http://127.0.0.1:44208/$fixture_profile" "${project_env[@]}")
    report=$work/$name.replay.json
    if ! "${clean[@]}" "$node_bin" "$rust_anything" app replay "$staged" --build "$native_wrapper" --json >"$report"; then
        cat "$report" >&2
        exit 1
    fi
    jq -e '.total == 1 and .passed == 1 and .fallback.cases == 0' "$report" >/dev/null || {
        cat "$report" >&2
        printf 'Native replay mismatch or bridge fallback for %s.\n' "$name" >&2
        exit 1
    }
    count=$((count + 1))
    printf 'PASS %s request=1 fallback=0\n' "$name"
done
[[ $count == "${#cases[@]}" ]] || { printf 'Expected %s Jira platform status profiles, got %s.\n' "${#cases[@]}" "$count" >&2; exit 1; }
stop_fixture
printf 'PASS: %s original Jira platform status recordings matched the native candidate with no bridge fallback. %s\n' \
    "$count" "$work"
