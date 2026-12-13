#!/usr/bin/env bash
set -euo pipefail

if (($# != 2)); then
    printf 'usage: %s ORIGINAL_RECORDING_ROOT CANDIDATE\n' "${0##*/}" >&2
    exit 2
fi
expected_db=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity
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
candidate=$(realpath -e -- "$2")
for tool in curl jq realpath psql ss setsid; do
    command -v "$tool" >/dev/null || { printf 'Missing required tool: %s\n' "$tool" >&2; exit 2; }
done
[[ -d $original_root && -x $candidate ]] || {
    printf 'Original recordings must be a directory; candidate must be executable.\n' >&2
    exit 2
}

cases=(
  get-none get-default get-reviewer get-both get-empty-strings get-legacy-plaintext get-undecryptable
  delete-default-configured delete-default-none delete-default-legacy-plaintext
  delete-reviewer-both delete-reviewer-default-only delete-invalid-kind delete-empty-kind delete-undecryptable
)
for case_name in "${cases[@]}"; do
    name=$case_name
    [[ -s $original_root/$name/status && -f $original_root/$name/response.body ]] || {
        printf 'Missing original recording for %s.\n' "$name" >&2
        exit 2
    }
done
[[ -d $original_root/post-cases ]] || { printf 'Missing original POST captures.\n' >&2; exit 2; }
if ss -Hln 'sport = :4203' | grep -q .; then
    printf 'Refusing: TCP port 4203 is already occupied.\n' >&2
    exit 2
fi

work=$(mktemp -d "${TMPDIR:-/tmp}/github-pat-replay.XXXXXX")
mkdir -p -- "$work/home" "$work/tmp"
setsid env -i PATH=/nonexistent HOME="$work/home" TMPDIR="$work/tmp" LANG=C.UTF-8 TZ=UTC \
    HOST=127.0.0.1 PORT=4203 DATABASE_URL="$expected_db" SCARLETT_PARITY_DISPOSABLE_DB=yes \
    SCARLETT_PARITY_NATIVE_ONLY=yes PGHOST=127.0.0.1 PGPORT=54339 PGUSER=factory \
    MASTRA_TELEMETRY_DISABLED=1 MASTRA_OFFLINE=1 FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
    FACTORY_STATE_SECRET=github-pat-native-replay "$candidate" >"$work/native.log" 2>&1 &
server_pid=$!
stop_server() {
    kill -TERM -- "-$server_pid" 2>/dev/null || true
    wait "$server_pid" 2>/dev/null || true
}
trap stop_server EXIT
base=http://127.0.0.1:4203
ready=false
for ((attempt = 0; attempt < 240; attempt++)); do
    if curl --noproxy '*' -fsS --max-time 1 "$base/health" >/dev/null 2>&1; then ready=true; break; fi
    kill -0 "$server_pid" 2>/dev/null || break
    sleep .25
done
if [[ $ready != true ]]; then cat "$work/native.log" >&2; printf 'Native GitHub PAT server did not become ready.\n' >&2; exit 1; fi

compare_case() {
    local name=$1 dir=$2 reset=${3:-yes} method path body secret config state
    if [[ $reset == yes && -s $dir/seed.sql ]]; then psql "$expected_db" -Xq -v ON_ERROR_STOP=1 -f "$dir/seed.sql"; fi
    read -r method path <"$dir/request"
    body=$(cat "$dir/request.body")
    if [[ -n $body ]]; then
        curl --noproxy '*' -sS --max-time 15 -X "$method" -H 'content-type: application/json' --data-binary "$body" \
            -o "$work/response.body" -w '%{http_code}' "$base$path" >"$work/status"
    else
        curl --noproxy '*' -sS --max-time 15 -X "$method" -o "$work/response.body" -w '%{http_code}' "$base$path" >"$work/status"
    fi
    cmp -s "$dir/status" "$work/status" && cmp -s "$dir/response.body" "$work/response.body" || {
        printf 'Native response differs from original for %s.\n' "$name" >&2
        printf 'Expected status %s, got %s\n' "$(cat "$dir/status")" "$(cat "$work/status")" >&2
        return 1
    }
    if [[ -s $dir/storage.json ]]; then
        secret=$(jq -r 'try (.token // "") catch ""' <<<"$body" 2>/dev/null || true)
        secret=${secret#"${secret%%[![:space:]]*}"}
        secret=${secret%"${secret##*[![:space:]]}"}
        config=$(psql "$expected_db" -XqAt -v ON_ERROR_STOP=1 -c \
            "SELECT COALESCE((SELECT config FROM integration_settings WHERE integration_id='github' AND org_id='local' AND user_id='__github_org_settings__' ORDER BY created_at DESC LIMIT 1), '{}'::jsonb)::text;")
        state=$(jq -cn --argjson config "$config" --arg secret "$secret" '
            {encrypted:(($config|type) == "string" and ($config|startswith("mastra:factory-secret:v1:"))),
             plaintextAbsent:($secret == "" or (($config|tojson|contains($secret))|not))}')
        jq -S . "$dir/storage.json" >"$work/expected-storage.json"
        jq -S . <<<"$state" >"$work/actual-storage.json"
        cmp -s "$work/expected-storage.json" "$work/actual-storage.json" || {
            printf 'Native storage differs from original for %s.\n' "$name" >&2
            cat "$work/actual-storage.json" >&2
            return 1
        }
        [[ -z $secret || $(cat "$work/response.body") != *"$secret"* ]] || {
            printf 'Plaintext GitHub token leaked in native response for %s.\n' "$name" >&2
            return 1
        }
    fi
    printf 'PASS %s\n' "$name"
}

for name in "${cases[@]}"; do compare_case "$name" "$original_root/$name"; done
post="$original_root/post-cases"
for name in invalid-json null-body invalid-kind whitespace too-long missing-token null-kind trim-whitespace; do
    compare_case "$name" "$post/$name"
    compare_case "$name-followup" "$post/$name-followup" no
done
for kind in default reviewer; do
    for operation in create read update read-updated clear read-cleared; do
        name="$kind-lifecycle-$operation"
        compare_case "$name" "$post/$name"
    done
done
stop_server
trap - EXIT
printf 'PASS: %s GitHub PAT request cases matched the native candidate with PATH=/nonexistent. %s\n' \
    "$(( ${#cases[@]} + 16 + 12 ))" "$work"
