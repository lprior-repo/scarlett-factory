#!/usr/bin/env bash
# Compare the twelve pinned GitLab status recordings against the native candidate.
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi

if (($# != 3)); then
    printf 'usage: %s ORIGINAL_RECORDING_ROOT GITLAB_STATUS_FIXTURE CANDIDATE\n' "${0##*/}" >&2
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

original_root=$(realpath -e -- "$1")
fixture=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
rust_anything=${RECORDER:-$(command -v rust-anything)} || { printf 'Missing rust-anything CLI.\n' >&2; exit 2; }
rust_anything=$(realpath -e -- "$rust_anything")
rust_anything_node=$(command -v node) || { printf 'Missing node for the rust-anything CLI.\n' >&2; exit 2; }
for tool in curl jq realpath ss tail; do
    command -v "$tool" >/dev/null || { printf 'Missing required tool: %s\n' "$tool" >&2; exit 2; }
done
[[ -d $original_root && -x $fixture && -x $candidate ]] || {
    printf 'Original recordings must be a directory; fixture and candidate must be executable.\n' >&2
    exit 2
}

profiles=(success no-content unauthorized forbidden upstream-failure malformed-json)
token_types=(personal group)
for profile in "${profiles[@]}"; do
    for token_type in "${token_types[@]}"; do
        name="gitlab-status-$profile-$token_type"
        case_dir="$original_root/$name/rust/app-cases/http"
        [[ -s $case_dir/$name.toml && -s $case_dir/$name.body && -s $original_root/$name/rust/app-cases/rust-anything.json ]] || {
            printf 'Missing original recording for %s.\n' "$name" >&2
            exit 2
        }
    done
done
for port in 4128 43933; do
    if ss -Hln "sport = :$port" | grep -q .; then
        printf 'Refusing: TCP port %s is already occupied.\n' "$port" >&2
        exit 2
    fi
done

work=$(mktemp -d "${TMPDIR:-/tmp}/gitlab-status-replay.XXXXXX")
mkdir -p -- "$work/home" "$work/tmp" "$work/bin"
fixture_log=$work/fixture.jsonl
: >"$fixture_log"
# This is the only PATH given to app replay: tools are whitelisted and Node is absent.
for tool in curl; do
    tool_path=$(command -v "$tool")
    ln -s -- "$tool_path" "$work/bin/$tool"
done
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

fixture_pid=
stop_fixture() {
    if [[ -n ${fixture_pid:-} ]]; then
        kill -TERM "$fixture_pid" 2>/dev/null || true
        wait "$fixture_pid" 2>/dev/null || true
        fixture_pid=
    fi
}
trap stop_fixture EXIT
env -i "PATH=$work/bin" "HOME=$work/home" "$fixture" "$fixture_log" >"$work/fixture.stdout" 2>"$work/fixture.stderr" &
fixture_pid=$!
fixture_ready=false
for ((attempt = 0; attempt < 100; attempt++)); do
    if "$work/bin/curl" --noproxy '*' -fsS --max-time 1 http://127.0.0.1:43933/health >/dev/null 2>&1; then
        fixture_ready=true
        break
    fi
    kill -0 "$fixture_pid" 2>/dev/null || break
    sleep .1
done
if [[ $fixture_ready != true ]]; then
    cat "$work/fixture.stderr" >&2
    printf 'GitLab status fixture did not become ready.\n' >&2
    exit 1
fi

expected_status() {
    case $1 in
        success|no-content) printf '200\n' ;;
        unauthorized|forbidden) printf '409\n' ;;
        upstream-failure|malformed-json) printf '502\n' ;;
        *) return 2 ;;
    esac
}
check_original() {
    local name=$1 profile=$2 file=$3 status expected
    status=$(awk '/^status = / {print $3}' "$file")
    expected=$(expected_status "$profile")
    [[ $status == "$expected" ]] || {
        printf 'Unexpected original status for %s: %s (expected %s).\n' "$name" "$status" "$expected" >&2
        return 1
    }
    grep -Fxq 'content-type = "application/json"' "$file" || {
        printf 'Original response for %s lacks the meaningful application/json content type.\n' "$name" >&2
        return 1
    }
    jq -e 'type == "object"' "${file%.toml}.body" >/dev/null || {
        printf 'Original response for %s is not a JSON object.\n' "$name" >&2
        return 1
    }
    case $profile in
        success|no-content)
            jq -e '. == {enabled:true,configured:true,mode:"direct",accounts:["127.0.0.1:43933"],reauthRequired:false,reason:"ready"}' "${file%.toml}.body" >/dev/null ;;
        unauthorized|forbidden)
            jq -e '.error == "gitlab_auth_failed" and (.message | type == "string" and length > 0)' "${file%.toml}.body" >/dev/null ;;
        upstream-failure|malformed-json)
            jq -e '.error == "gitlab_fetch_failed" and (.message | type == "string" and length > 0)' "${file%.toml}.body" >/dev/null ;;
    esac
}

count=0
for profile in "${profiles[@]}"; do
    for token_type in "${token_types[@]}"; do
        name="gitlab-status-$profile-$token_type"
        source="$original_root/$name"
        check_original "$name" "$profile" "$source/rust/app-cases/http/$name.toml"
        staged="$work/$name"
        mkdir -p -- "$staged"
        cp -a -- "$source/rust" "$staged/"
        base_url="http://127.0.0.1:43933/$profile"
        start_line=$(wc -l <"$fixture_log")
        clean=(env -i "PATH=$recorder_path" "HOME=$work/home" "TMPDIR=$work/tmp" LANG=C.UTF-8 TZ=UTC \
            HOST=127.0.0.1 PORT=4128 "DATABASE_URL=$expected_db" SCARLETT_PARITY_DISPOSABLE_DB=yes \
            PGHOST=127.0.0.1 PGPORT=$SCARLETT_PARITY_PG_PORT PGUSER=factory MASTRA_TELEMETRY_DISABLED=1 MASTRA_OFFLINE=1 \
            FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
            FACTORY_STATE_SECRET=gitlab-status-native-replay \
            "GITLAB_ACCESS_TOKEN=synthetic-gitlab-token" "GITLAB_ACCESS_TOKEN_TYPE=$token_type" "GITLAB_BASE_URL=$base_url")
        report=$work/$name.replay.json
        if ! "${clean[@]}" "$rust_anything" app replay "$staged" --build "$native_wrapper" --json >"$report"; then
            cat "$report" >&2
            exit 1
        fi
        jq -e '.total == 1 and .passed == 1 and .fallback.cases == 0' "$report" >/dev/null || {
            cat "$report" >&2
            printf 'Native replay mismatch or bridge fallback for %s.\n' "$name" >&2
            exit 1
        }
        if ! tail -n "+$((start_line + 1))" "$fixture_log" |
            jq -se --arg path "/$profile/api/v4/user" \
                'length == 1 and .[0] == {method:"GET",path:$path,private_token_present:true}' >/dev/null; then
            printf 'Expected exactly one authenticated loopback GitLab request for %s.\n' "$name" >&2
            exit 1
        fi
        count=$((count + 1))
        printf 'PASS %s status=%s content-type=application/json request=1 fallback=0\n' \
            "$name" "$(expected_status "$profile")"
    done
done
[[ $count == 12 ]] || { printf 'Expected 12 GitLab status profiles, got %s.\n' "$count" >&2; exit 1; }
stop_fixture
trap - EXIT
printf 'PASS: %s original GitLab status recordings matched the native candidate with one synthetic-authenticated loopback request each and no bridge fallback. %s\n' \
    "$count" "$work"
