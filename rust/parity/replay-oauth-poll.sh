#!/usr/bin/env bash
# Run in a loopback-only namespace against the disposable Scarlett database. Each side drives the same
# OpenAI Codex device-code poll transcript against its own fake issuer: the native candidate reaches it
# over plain loopback HTTP, the original through `oauth-device-preload.cjs`. Responses and the upstream
# requests must match; the time-dependent values are masked or range-checked, and the due-time and
# deadline gates are forced through SQL.
set -euo pipefail
if (($# != 4)); then
    printf 'usage: %s ORIGINAL_LAB OUTPUT_DIRECTORY RECORDER NATIVE_CANDIDATE\n' "${0##*/}" >&2
    exit 2
fi
expected_db=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
    printf 'The OAuth poll replay requires the disposable Scarlett database.\n' >&2
    exit 2
fi
while IFS=: read -r interface _; do
    [[ $interface != *'|'* ]] || continue
    if [[ ${interface//[[:space:]]/} != lo ]]; then
        printf 'Run in a network namespace with only loopback.\n' >&2
        exit 2
    fi
done </proc/net/dev
lab=$(realpath -e -- "$1")
output=$(realpath -e -- "$2")
# The poll transcript is driven by curl and SQL, so the recorder is only checked for presence here.
realpath -e -- "$3" >/dev/null
candidate=$(realpath -e -- "$4")
for env_file in "$lab"/.env*; do
    [[ ! -e $env_file || ${env_file##*/} == .env.example ]] || {
        printf 'The original lab must not contain a runtime env file.\n' >&2
        exit 2
    }
done
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
root=$(mktemp -d "$output/oauth-poll.XXXXXX")
mkdir -p "$root/home"
printf 'OAuth poll replay: %s\n' "$root"
port=4154
upstream_tls_port=4157
upstream_plain_port=4158
base=http://127.0.0.1:$port
start_path=/web/config/providers/openai/oauth/start
poll_path=/web/config/providers/openai/oauth/poll
tls_dir=$root/tls
mkdir -p "$tls_dir"
openssl req -x509 -newkey rsa:2048 -nodes -keyout "$tls_dir/ca.key" -out "$tls_dir/ca.pem" -days 2 \
    -subj "/CN=Scarlett parity throwaway CA" >/dev/null 2>&1
openssl req -newkey rsa:2048 -nodes -keyout "$tls_dir/server.key" -out "$tls_dir/server.csr" \
    -subj "/CN=auth.openai.com" >/dev/null 2>&1
printf 'subjectAltName=DNS:auth.openai.com\n' > "$tls_dir/san.ext"
openssl x509 -req -in "$tls_dir/server.csr" -CA "$tls_dir/ca.pem" -CAkey "$tls_dir/ca.key" -CAcreateserial \
    -out "$tls_dir/server.pem" -days 2 -extfile "$tls_dir/san.ext" >/dev/null 2>&1
base_env=(HOME="$root/home" USER=factory LOGNAME=factory LANG=C.UTF-8 TZ=UTC
    HOST=127.0.0.1 "PORT=$port" "DATABASE_URL=$expected_db" PGHOST=127.0.0.1 PGPORT=54339 PGUSER=factory
    SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1
    FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
    FACTORY_STATE_SECRET=scarlett-oauth-poll)
# Start calls take these behaviours in order (see oauth-device-fake.py); each device id names its own
# poll outcome. The scenarios below start sessions A..J in exactly this order.
behaviours=pending,notfound,fail,success,exchangebad,missingfields,noaccount,drop,pending,pending
server=
upstream=
stop() {
    if [[ -n $server ]]; then
        kill -TERM -- "-$server" 2>/dev/null || true
        wait "$server" 2>/dev/null || true
        server=
    fi
}
stop_upstream() {
    if [[ -n $upstream ]]; then
        kill "$upstream" 2>/dev/null || true
        wait "$upstream" 2>/dev/null || true
        upstream=
    fi
}
trap 'stop; stop_upstream' EXIT
serve() {
    local side=$1 log=$root/$1.log
    if [[ $side == native ]]; then
        setsid env -i PATH=/no-node "${base_env[@]}" SCARLETT_PARITY_NATIVE_ONLY=yes \
            "SCARLETT_PARITY_OPENAI_AUTH_URL=http://127.0.0.1:$upstream_plain_port" "$candidate" >"$log" 2>&1 &
    else
        setsid env -i "PATH=$PATH" "${base_env[@]}" MASTRA_AUTO_REFRESH_PROVIDERS=false \
            "NODE_EXTRA_CA_CERTS=$tls_dir/ca.pem" "OPENAI_AUTH_TLS_PORT=$upstream_tls_port" \
            "NODE_OPTIONS=--require=$here/oauth-device-preload.cjs" npm --prefix "$lab" run dev >"$log" 2>&1 &
    fi
    server=$!
    for ((attempt=0; attempt<600; attempt++)); do
        if curl -q --noproxy '*' -fsS --max-time 1 "$base/health" >/dev/null 2>&1; then return 0; fi
        kill -0 "$server" 2>/dev/null || break
        sleep .2
    done
    tail -n 60 "$log" >&2
    return 1
}
start_upstream() {
    local log=$1 side=$2
    : > "$log"
    python3 "$here/oauth-device-fake.py" "$log" "$upstream_tls_port" "$upstream_plain_port" "$tls_dir" "$behaviours" \
        > "$root/upstream-$side.log" 2>&1 &
    upstream=$!
    for ((attempt=0; attempt<100; attempt++)); do
        grep -Fqx ready "$root/upstream-$side.log" 2>/dev/null && break
        sleep .1
    done
    grep -Fqx ready "$root/upstream-$side.log"
}
psql_row() {
    psql "$expected_db" -XAtq -v ON_ERROR_STOP=1 -c "$1"
}
# Sets REPLY_CODE and REPLY_BODY; the status is the last line of curl's output.
request() {
    local raw
    raw=$(curl -q --noproxy '*' -sS --max-time 20 -X "$1" -H 'Content-Type: application/json' \
        --data-binary "$3" -w '\n%{http_code}' "$base$2")
    REPLY_CODE=${raw##*$'\n'}
    REPLY_BODY=${raw%$'\n'*}
}
# Appends "label: <sorted JSON body> <status>" to the transcript.
rec() {
    printf '%s: %s %s\n' "$1" "$(jq -cS "$2" <<<"$REPLY_BODY")" "$REPLY_CODE" >> "$out"
}
# The gate answers with the time left until the next poll. The device interval is 60 seconds, so
# every pending answer must fall inside (0, 60000]; the exact millisecond count is then masked.
PENDING_FILTER='if .status == "pending" then .nextPollMs |= (if . > 0 and . <= 60000 then "[window]" else error("nextPollMs outside the device interval") end) else . end'
START_FILTER='if has("sessionId") then .sessionId = "[..]" else . end | if has("expiresAt") then .expiresAt = "[..]" else . end'
declare -A sess
start_device() {
    request POST "$start_path" '{}'
    sess[$1]=$(jq -er '.sessionId' <<<"$REPLY_BODY")
    rec "start-$1" "$START_FILTER"
    # The start call arms the poll gate; make the first poll due so it reaches the upstream.
    make_due "$1"
}
poll() {
    request POST "$poll_path" "$(jq -cn --arg sessionId "${sess[$1]}" '{sessionId: $sessionId}')"
    rec "poll-$1" "$PENDING_FILTER"
}
session_state() {
    psql_row "SELECT CASE WHEN count(*) = 0 THEN 'absent' ELSE 'present next_poll_at_null=' || bool_or(next_poll_at IS NULL) || ' kind=' || max(kind) END FROM oauth_login_sessions WHERE session_id = '$1'"
}
state() {
    printf 'state-%s: %s\n' "$1" "$(session_state "${sess[$1]}")" >> "$out"
}
credential_state() {
    psql_row "SELECT coalesce(string_agg(provider || '|' || type || '|' || org_id || '|' || coalesce(user_id, '-') || '|' || CASE jsonb_typeof(data) WHEN 'object' THEN (SELECT string_agg(key, ',' ORDER BY key) FROM jsonb_object_keys(data) AS key) ELSE jsonb_typeof(data) END || '|' || coalesce(data->>'access', '-') || '|' || coalesce(data->>'refresh', '-') || '|' || coalesce(data->>'accountId', '-') || '|' || coalesce(data->>'email', '-') || '|' || coalesce(jsonb_typeof(data->'expires'), '-'), E'\n' ORDER BY user_id), 'none') FROM model_provider_credentials WHERE provider = 'openai-codex'"
}
# Forces the session's next poll to be due now, so the next poll reaches the upstream.
make_due() {
    psql_row "UPDATE oauth_login_sessions SET next_poll_at = now() - interval '1 second' WHERE session_id = '${sess[$1]}'" >/dev/null
}
# Sets the stored device deadline to the epoch, so the next poll times out before touching the upstream.
force_deadline() {
    psql_row "UPDATE oauth_login_sessions SET pending = jsonb_set(pending, '{deadlineAt}', '0'::jsonb) WHERE session_id = '${sess[$1]}'" >/dev/null
}
# Hands the session to another user, so the loopback user no longer owns it.
move_to_other_user() {
    psql_row "UPDATE oauth_login_sessions SET user_id = 'someone-else' WHERE session_id = '${sess[$1]}'" >/dev/null
}
run_side() {
    local side=$1 upstream_log=$root/upstream-$1.raw.jsonl
    out=$root/poll-$side.txt
    : > "$out"
    sess=()
    start_upstream "$upstream_log" "$side"
    serve "$side"
    psql_row "DELETE FROM model_provider_credentials WHERE provider = 'openai-codex'" >/dev/null

    # Requests that never reach a device flow.
    request POST "$poll_path" '{}'
    rec poll-missing-session '.'
    request POST "$poll_path" '{"sessionId":"no-such-session"}'
    rec poll-unknown-session '.'
    request POST /web/config/providers/anthropic/oauth/poll '{"sessionId":"no-such-session"}'
    rec poll-anthropic-no-device-flow '.'

    # A: pending. The first poll claims the session and the device is still waiting; the next poll
    # inside the interval is answered by the gate; once due, it reaches the upstream again.
    start_device A
    poll A; state A
    poll A
    make_due A
    poll A; state A

    # B: the token endpoint answers 404, which the device flow treats as pending.
    start_device B
    poll B; state B

    # C: the token endpoint answers 500, a failed device authorization.
    start_device C
    poll C; state C

    # D: the device is approved; the exchange succeeds and the credential is stored.
    start_device D
    poll D; state D
    echo "credentials-after-success: $(credential_state)" >> "$out"

    # E: the device is approved but the exchange is rejected.
    start_device E
    poll E; state E

    # F: the approval lacks the verifier.
    start_device F
    poll F; state F

    # G: the exchange returns a token without an account.
    start_device G
    poll G; state G

    # H: the upstream closes the connection on the approval check.
    start_device H
    poll H; state H

    # I: the device deadline has passed, so the flow fails without calling the upstream.
    start_device I
    poll I
    force_deadline I
    make_due I
    poll I; state I

    # J: a session owned by someone else is not visible to this poll.
    start_device J
    move_to_other_user J
    poll J; state J

    stop
    stop_upstream
    jq -cS . "$upstream_log" > "$root/upstream-$side.jsonl"
}
run_side native
run_side original
trap - EXIT
cmp -s "$root/poll-native.txt" "$root/poll-original.txt" || {
    diff -u "$root/poll-original.txt" "$root/poll-native.txt" >&2
    exit 1
}
cmp -s "$root/upstream-native.jsonl" "$root/upstream-original.jsonl" || {
    diff -u "$root/upstream-original.jsonl" "$root/upstream-native.jsonl" >&2
    exit 1
}
grep -Fq 'poll-D: {"ok":true,"status":"complete"} 200' "$root/poll-native.txt"
grep -Fq 'OpenAI Codex device authorization timed out after 15 minutes' "$root/poll-native.txt"
grep -Fq 'poll-J: {"error":"session_not_found"} 404' "$root/poll-native.txt"
grep -Fq 'poll-anthropic-no-device-flow: {"error":"oauth_not_supported"} 404' "$root/poll-native.txt"
printf 'OAuth poll replay passed: %s\n' "$root"
