#!/usr/bin/env bash
# Replays GitLab route requests that no native handler answers, with and without a configured token.
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/original-home.sh"
ORIGINAL_HOME=$(original_home)
if (($# != 3)); then
    printf 'usage: %s LAB NATIVE_RUST_ANYTHING FRONT_DOOR\n' "${0##*/}" >&2
    exit 2
fi
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes ||
      ${DATABASE_URL:-} != postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity ]]; then
    printf 'Run against the disposable Scarlett database.\n' >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    if [[ ${interface//[[:space:]]/} != lo ]]; then
        printf 'Run the GitLab unregistered replay in a network namespace with only loopback.\n' >&2
        exit 2
    fi
done </proc/net/dev
for tool in curl jq rustc; do
    command -v "$tool" >/dev/null || { printf 'Missing required tool: %s\n' "$tool" >&2; exit 2; }
done

source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
recorder=$(realpath -e -- "$2")
candidate=$(realpath -e -- "$3")
recording=$(mktemp -d "$lab/gitlab-unregistered-replay.XXXXXX")
printf 'GitLab unregistered replay: %s\n' "$recording"
inputs=$source_dir/gitlab-unregistered-inputs.jsonl
token_inputs=$source_dir/gitlab-token-mismatch-inputs.jsonl
token=synthetic-gitlab-unregistered-token
fake_gitlab=http://127.0.0.1:43933/success

ss -Hln 'sport = :43933' | grep -q . && { printf 'Refusing: TCP port 43933 is already occupied.\n' >&2; exit 2; }
fixture=$recording/gitlab-status-fixture
rustc --edition=2024 "$source_dir/gitlab-status-fixture.rs" -o "$fixture"
fixture_pid=
stop_fixture() {
    if [[ -n ${fixture_pid:-} ]]; then
        kill -TERM "$fixture_pid" 2>/dev/null || true
        wait "$fixture_pid" 2>/dev/null || true
        fixture_pid=
    fi
}
trap stop_fixture EXIT
mkdir -p -- "$recording/home"
env -i "PATH=$PATH" "HOME=$recording/home" "$fixture" "$recording/gitlab-fixture.jsonl" \
    >"$recording/fixture.stdout" 2>"$recording/fixture.stderr" &
fixture_pid=$!
fixture_ready=false
for ((attempt = 0; attempt < 100; attempt++)); do
    if curl --noproxy '*' -fsS --max-time 1 http://127.0.0.1:43933/health >/dev/null 2>&1; then
        fixture_ready=true
        break
    fi
    kill -0 "$fixture_pid" 2>/dev/null || break
    sleep .1
done
[[ $fixture_ready == true ]] || { cat "$recording/fixture.stderr" >&2; printf 'Fake GitLab fixture did not start.\n' >&2; exit 1; }

record() {
    local dir=$1 record_inputs=$2
    shift 2
    mkdir -- "$dir"
    "$recorder" app record "$dir" --name gitlab-unregistered --http --no-traps \
        --inputs "$record_inputs" --ready 'GET /health' --ready-timeout 30 -- \
        env HOME="$ORIGINAL_HOME" MASTRA_AUTO_REFRESH_PROVIDERS=false "$@" npm --prefix "$lab" run dev
}

# Recorded against the shipped original. Without a token the route registry answers unmatched requests.
# With a token pointed at the fake GitLab fixture, a method mismatch reaches the GitLab handlers.
# The recorded bodies are the oracle, so no expected body is hand-written here.
record "$recording/native" "$inputs"
record "$recording/token" "$token_inputs" \
    "GITLAB_ACCESS_TOKEN=$token" GITLAB_ACCESS_TOKEN_TYPE=personal "GITLAB_BASE_URL=$fake_gitlab"
for dir in "$recording/native" "$recording/token"; do
    # The original must never answer with the native-only sentinel; any such oracle would be wrong.
    if grep -R -l --include='*.toml' --include='*.body' -e 'native_route_unavailable' -e '^status = 501$' "$dir" >&2; then
        printf 'Recorded original response contains the native-only 501 sentinel in %s.\n' "$dir" >&2
        exit 1
    fi
done

native=$recording/run-without-token
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes\nexec %q "$@"\n' "$candidate" > "$native"
chmod +x "$native"
native_token=$recording/run-with-token
printf '#!/bin/bash\nexport PATH=/nonexistent SCARLETT_PARITY_NATIVE_ONLY=yes GITLAB_ACCESS_TOKEN=%q GITLAB_ACCESS_TOKEN_TYPE=personal GITLAB_BASE_URL=%q\nexec %q "$@"\n' \
    "$token" "$fake_gitlab" "$candidate" > "$native_token"
chmod +x "$native_token"

"$recorder" app replay "$recording/native" --build "$native" --json > "$recording/native.json" || {
    cat "$recording/native.json"
    exit 1
}
"$recorder" app replay "$recording/token" --build "$native_token" --json > "$recording/token.json" || {
    cat "$recording/token.json"
    exit 1
}
jq -e --argjson count "$(wc -l < "$inputs")" '.total == $count and .passed == .total' "$recording/native.json"
jq -e --argjson count "$(wc -l < "$token_inputs")" '.total == $count and .passed == .total' "$recording/token.json"
