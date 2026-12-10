#!/usr/bin/env bash
# Run in a loopback-only namespace against a fresh disposable Scarlett DB.
set -euo pipefail
if (($# != 4)); then
    printf 'usage: %s ORIGINAL_LAB OUTPUT_DIRECTORY RUST_ANYTHING NATIVE_CANDIDATE\n' "${0##*/}" >&2
    exit 2
fi
expected_db=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
    printf 'The OAuth start replay requires the disposable Scarlett database.\n' >&2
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
recorder=$(realpath -e -- "$3")
candidate=$(realpath -e -- "$4")
for env_file in "$lab"/.env*; do
    [[ ! -e $env_file || ${env_file##*/} == .env.example ]] || {
        printf 'The original lab must not contain a runtime env file.\n' >&2
        exit 2
    }
done
root=$(mktemp -d "$output/oauth-start.XXXXXX")
mkdir -p "$root/home"
printf 'OAuth start replay: %s\n' "$root"
port=4154
base=http://127.0.0.1:$port
start_path=/web/config/providers/anthropic/oauth/start
session_path=/web/config/providers/anthropic/oauth/session
mkdir -p "$root/recorded"
# Session ids and PKCE verifiers come from one seeded stream on both sides. The original draws it
# through a node preload that replaces Web Crypto's random source; the native build reads the same seed.
cat > "$root/oauth-seed.mjs" <<'JS'
import { createHash } from "node:crypto";
// Same guard as `factory-oauth-random.rs`: the seed only ever applies inside the disposable parity database.
if (process.env.SCARLETT_PARITY_DISPOSABLE_DB !== "yes"
    || process.env.DATABASE_URL !== "postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity") {
    throw new Error("oauth seed preload requires the disposable parity database");
}
const seed = Buffer.from(process.env.SCARLETT_OAUTH_LAB_SEED, "utf8");
let counter = 0n;
let block = Buffer.alloc(32);
let used = 32;
function fill(out) {
    for (let i = 0; i < out.length; i++) {
        if (used === 32) {
            const index = Buffer.alloc(8);
            index.writeBigUInt64BE(counter);
            block = createHash("sha256").update(seed).update(index).digest();
            counter += 1n;
            used = 0;
        }
        out[i] = block[used];
        used += 1;
    }
    return out;
}
Object.defineProperty(globalThis.crypto, "getRandomValues", {
    configurable: true,
    writable: true,
    value(array) {
        fill(new Uint8Array(array.buffer, array.byteOffset, array.byteLength));
        return array;
    },
});
Object.defineProperty(globalThis.crypto, "randomUUID", {
    configurable: true,
    writable: true,
    value() {
        const bytes = fill(new Uint8Array(16));
        bytes[6] = (bytes[6] & 0x0f) | 0x40;
        bytes[8] = (bytes[8] & 0x3f) | 0x80;
        const hex = Buffer.from(bytes).toString("hex");
        return [hex.slice(0, 8), hex.slice(8, 12), hex.slice(12, 16), hex.slice(16, 20), hex.slice(20)].join("-");
    },
});
JS
seed_value=scarlett-oauth-start-lab
clean_env=(env -i "PATH=$PATH" "HOME=$root/home" USER=factory LOGNAME=factory LANG=C.UTF-8 TZ=UTC
    HOST=127.0.0.1 "PORT=$port" "DATABASE_URL=$expected_db" PGHOST=127.0.0.1 PGPORT=54339 PGUSER=factory
    SCARLETT_PARITY_DISPOSABLE_DB=yes "SCARLETT_OAUTH_LAB_SEED=$seed_value" MASTRA_TELEMETRY_DISABLED=1
    FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
    FACTORY_STATE_SECRET=scarlett-oauth-start)
original_env=("${clean_env[@]}" MASTRA_AUTO_REFRESH_PROVIDERS=false "NODE_OPTIONS=--import=$root/oauth-seed.mjs")
env_text=$(printf '%q ' "${clean_env[@]}")
printf '#!/bin/bash\nexec %s PATH=/no-node SCARLETT_PARITY_NATIVE_ONLY=yes %q "$@"\n' "$env_text" "$candidate" > "$root/run-native"
chmod +x "$root/run-native"
cat > "$root/inputs.jsonl" <<JSON
{"name":"start-anthropic","method":"POST","path":"$start_path","headers":{"content-type":"application/json"},"body":"{}"}
{"name":"start-mode-device","method":"POST","path":"$start_path","headers":{"content-type":"application/json"},"body":"{\"mode\":\"device\"}"}
{"name":"start-org-scope","method":"POST","path":"$start_path","headers":{"content-type":"application/json"},"body":"{\"scope\":\"org\"}"}
{"name":"start-unknown-provider","method":"POST","path":"/web/config/providers/nope/oauth/start","headers":{"content-type":"application/json"},"body":"{}"}
{"name":"delete-missing-session","method":"DELETE","path":"$session_path/no-such-session"}
JSON
# Every server start drops the session table, so each record run begins from the same empty store.
reset_sessions="psql $expected_db -Xq -v ON_ERROR_STOP=1 -c 'DROP TABLE IF EXISTS oauth_login_sessions'"
record() {
    local dir=$root/$1
    "$recorder" app record "$dir" --name oauth-start --http --no-traps \
        --port "$port" --inputs "$root/inputs.jsonl" --ready 'GET /health' --ready-timeout 120 \
        --db-reset "$reset_sessions" \
        --normalize 'expiresAt="expiresAt":[0-9]+' --json \
        -- "${original_env[@]}" npm --prefix "$lab" run dev > "$dir/record.json"
    "$recorder" app replay "$dir" --build "$root/run-native" --json > "$dir/replay.json" || {
        jq . "$dir/replay.json" >&2
        return 1
    }
    # The native-only candidate has no Node on PATH, so an unreported fallback rate (null) means zero fallbacks.
    jq -e '.total == 5 and .passed == 5 and ((.fallback | .cases) // 0) == 0' "$dir/replay.json"
}
record recorded
grep -Fq '{"sessionId":"[..]","instructions":' "$root/recorded/rust/app-cases/http/start-anthropic.body"
# The original reaches the throwaway token host through a loopback redirect in `oauth-token-preload.cjs`;
# the native candidate posts plain HTTP to the same fake upstream via its loopback seam.
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
tls_port=4155
upstream_port=4156
tls_dir=$root/tls
mkdir -p "$tls_dir"
openssl req -x509 -newkey rsa:2048 -nodes -keyout "$tls_dir/ca.key" -out "$tls_dir/ca.pem" -days 2 \
    -subj "/CN=Scarlett parity throwaway CA" >/dev/null 2>&1
openssl req -newkey rsa:2048 -nodes -keyout "$tls_dir/server.key" -out "$tls_dir/server.csr" \
    -subj "/CN=console.anthropic.com" >/dev/null 2>&1
printf 'subjectAltName=DNS:console.anthropic.com\n' > "$tls_dir/san.ext"
openssl x509 -req -in "$tls_dir/server.csr" -CA "$tls_dir/ca.pem" -CAkey "$tls_dir/ca.key" -CAcreateserial \
    -out "$tls_dir/server.pem" -days 2 -extfile "$tls_dir/san.ext" >/dev/null 2>&1
upstream_log=$root/upstream.jsonl
: > "$upstream_log"
python3 "$here/oauth-token-fake.py" "$upstream_log" "$tls_port" "$upstream_port" "$tls_dir" > "$root/upstream.log" 2>&1 &
upstream=$!
for ((attempt=0; attempt<100; attempt++)); do
    grep -Fqx ready "$root/upstream.log" 2>/dev/null && break
    sleep .1
done
grep -Fqx ready "$root/upstream.log"
native_token_env="SCARLETT_PARITY_ANTHROPIC_TOKEN_URL=http://127.0.0.1:$upstream_port/v1/oauth/token"
live_original_env=("${original_env[@]}" "NODE_EXTRA_CA_CERTS=$tls_dir/ca.pem" "CONSOLE_TLS_PORT=$tls_port"
    "NODE_OPTIONS=--import=$root/oauth-seed.mjs --require=$here/oauth-token-preload.cjs")


# Cross-read: each side must read, write and delete rows the other side wrote.
server=
serve() {
    if [[ $1 == native ]]; then
        setsid "${clean_env[@]}" SCARLETT_PARITY_NATIVE_ONLY=yes "$native_token_env" "$candidate" >"$root/$1.log" 2>&1 &
    else
        setsid "${live_original_env[@]}" npm --prefix "$lab" run dev >"$root/$1.log" 2>&1 &
    fi
    server=$!
    for ((attempt=0; attempt<600; attempt++)); do
        if curl -q --noproxy '*' -fsS --max-time 1 "$base/health" >/dev/null 2>&1; then return 0; fi
        kill -0 "$server" 2>/dev/null || break
        sleep .2
    done
    tail -n 60 "$root/$1.log" >&2
    return 1
}
stop() {
    if [[ -n $server ]]; then
        kill -TERM -- "-$server" 2>/dev/null || true
        wait "$server" 2>/dev/null || true
        server=
    fi
}
trap stop EXIT
psql_row() {
    psql "$expected_db" -XAtq -v ON_ERROR_STOP=1 -c "$1"
}
# Shape of a row, excluding the random id and wall-clock values.
row_shape() {
    psql_row "SELECT provider || '|' || kind || '|' || org_id || '|' || user_id || '|' || coalesce(credential_scope,'-') || '|' || (pending ? 'verifier')::text || '|' || round(extract(epoch FROM expires_at - created_at))::int FROM oauth_login_sessions WHERE session_id = '$1'"
}
# Deletes one session and prints "status body".
delete_session() {
    curl -q --noproxy '*' -sS --max-time 5 -w ' %{http_code}' -X DELETE "$base$session_path/$1"
}
start_session() {
    curl -q --noproxy '*' -fsS --max-time 5 -H 'Content-Type: application/json' \
        -X POST --data-binary '{}' "$base$start_path"
}
insert_expired() {
    psql_row "INSERT INTO oauth_login_sessions (session_id, org_id, user_id, provider, kind, credential_scope, pending, expires_at, next_poll_at, created_at)
        VALUES ('expired-session', 'local', 'local', 'anthropic', 'paste-code', NULL, '{\"verifier\":\"v\"}', now() - interval '1 hour', NULL, now() - interval '2 hours')" >/dev/null
}

psql_row "DROP TABLE IF EXISTS oauth_login_sessions" >/dev/null
serve native
native_a=$(jq -er '.sessionId' <<<"$(start_session)")
native_shape=$(row_shape "$native_a")
stop

serve original
original_del_a=$(delete_session "$native_a")
original_b=$(jq -er '.sessionId' <<<"$(start_session)")
original_shape=$(row_shape "$original_b")
stop
[[ -z $(psql_row "SELECT 1 FROM oauth_login_sessions WHERE session_id = '$native_a'") ]]

serve native
native_del_b=$(delete_session "$original_b")
native_c=$(jq -er '.sessionId' <<<"$(start_session)")
native_c_shape=$(row_shape "$native_c")
stop
[[ -z $(psql_row "SELECT 1 FROM oauth_login_sessions WHERE session_id = '$original_b'") ]]

# Expired rows: the same stale row is deleted once by each side.
insert_expired
serve native
native_del_expired=$(delete_session expired-session)
stop
insert_expired
serve original
original_del_expired=$(delete_session expired-session)
original_c=$(delete_session "$native_c")
stop
[[ -z $(psql_row "SELECT 1 FROM oauth_login_sessions") ]]
trap - EXIT

[[ $original_del_a == "$native_del_b" && $native_del_b == "$original_c" ]] || {
    printf 'Cross-side delete bodies differ:\n original:  %s\n native:    %s\n original2: %s\n' \
        "$original_del_a" "$native_del_b" "$original_c" >&2
    exit 1
}
[[ $native_shape == "$original_shape" && $native_shape == "$native_c_shape" ]] || {
    printf 'Session rows differ:\n native:   %s\n original: %s\n native2: %s\n' \
        "$native_shape" "$original_shape" "$native_c_shape" >&2
    exit 1
}
[[ $native_del_expired == "$original_del_expired" ]] || {
    printf 'Expired delete differs:\n native:   %s\n original: %s\n' "$native_del_expired" "$original_del_expired" >&2
    exit 1
}

# Complete: both sides run the same paste-code exchanges against the fake upstream. Each side must
# return the same responses, send the same token request bodies, and leave the same session and
# credential rows.
complete_path=/web/config/providers/anthropic/oauth/complete
complete_post() {
    curl -q --noproxy '*' -sS --max-time 20 -w ' %{http_code}' -H 'Content-Type: application/json' \
        -X POST --data-binary "$1" "$base$complete_path"
}
complete_body() {
    jq -cn --arg sessionId "$1" --arg code "$2" '{sessionId: $sessionId, code: $code}'
}
delete_oauth() {
    curl -q --noproxy '*' -sS --max-time 5 -w ' %{http_code}' -X DELETE "$base/web/config/providers/anthropic/oauth?scope=user"
}
verifier_of() {
    psql_row "SELECT pending->>'verifier' FROM oauth_login_sessions WHERE session_id = '$1'"
}
session_state() {
    psql_row "SELECT CASE WHEN count(*) = 0 THEN 'absent' ELSE 'present next_poll_at_null=' || bool_or(next_poll_at IS NULL) END FROM oauth_login_sessions WHERE session_id = '$1'"
}
credential_state() {
    psql_row "SELECT coalesce(string_agg(provider || '|' || type || '|' || org_id || '|' || coalesce(user_id, '-') || '|' || CASE jsonb_typeof(data) WHEN 'object' THEN (SELECT string_agg(key, ',' ORDER BY key) FROM jsonb_object_keys(data) AS key) ELSE jsonb_typeof(data) END || '|' || coalesce(data->>'access', '-') || '|' || coalesce(data->>'refresh', '-') || '|' || coalesce(jsonb_typeof(data->'expires'), '-'), E'\n' ORDER BY user_id), 'none') FROM model_provider_credentials WHERE provider = 'anthropic'"
}
complete_transcript() {
    local side=$1 out=$root/complete-$1.txt before mismatch missing bad good bad_verifier good_verifier
    psql_row "DROP TABLE IF EXISTS oauth_login_sessions" >/dev/null
    psql_row "DELETE FROM model_provider_credentials WHERE provider = 'anthropic'" >/dev/null
    before=$(wc -l < "$upstream_log")
    serve "$side"
    mismatch=$(jq -er '.sessionId' <<<"$(start_session)")
    missing=$(jq -er '.sessionId' <<<"$(start_session)")
    bad=$(jq -er '.sessionId' <<<"$(start_session)")
    good=$(jq -er '.sessionId' <<<"$(start_session)")
    bad_verifier=$(verifier_of "$bad")
    good_verifier=$(verifier_of "$good")
    {
        printf 'invalid-state: %s\n' "$(complete_post "$(complete_body "$mismatch" 'auth-code#not-the-verifier')")"
        printf 'session-after-invalid-state: %s\n' "$(session_state "$mismatch")"
        printf 'missing-fields: %s\n' "$(complete_post "{\"sessionId\":\"$missing\"}")"
        printf 'unknown-session: %s\n' "$(complete_post "$(complete_body no-such-session 'auth-code#x')")"
        printf 'rejected-exchange: %s\n' "$(complete_post "$(complete_body "$bad" "bad-code#$(verifier_of "$bad")")")"
        printf 'session-after-rejected-exchange: %s\n' "$(session_state "$bad")"
        printf 'success: %s\n' "$(complete_post "$(complete_body "$good" "good-code#$(verifier_of "$good")")")"
        printf 'session-after-success: %s\n' "$(session_state "$good")"
        printf 'credentials-after-success: %s\n' "$(credential_state)"
        printf 'delete-completed-session: %s\n' "$(delete_session "$good")"
        printf 'delete-oauth: %s\n' "$(delete_oauth)"
        printf 'credentials-after-delete: %s\n' "$(credential_state)"
    } > "$out"
    stop
    tail -n +$((before + 1)) "$upstream_log" | jq -cS '{path, body: (.body | fromjson)}' > "$root/upstream-$side.raw.jsonl"
    # Each side must send its own pending verifier as both code_verifier and state. The verifiers come from
    # each process's seeded stream, and the original's Mastra boot draws from that stream first, so the raw
    # values differ across sides by design; only those two fields are normalized before comparing.
    jq -e -s --arg bad "$bad_verifier" --arg good "$good_verifier" '
        length == 2
        and .[0].body.code == "bad-code" and .[0].body.code_verifier == $bad
        and .[1].body.code == "good-code" and .[1].body.code_verifier == $good
        and all(.[]; .body.state == .body.code_verifier)' "$root/upstream-$side.raw.jsonl" >/dev/null
    jq -cS '.body.code_verifier = "[..]" | .body.state = "[..]"' "$root/upstream-$side.raw.jsonl" > "$root/upstream-$side.jsonl"
}
trap 'stop; kill "$upstream" 2>/dev/null || true' EXIT
complete_transcript native
complete_transcript original
trap - EXIT
kill "$upstream"
wait "$upstream" 2>/dev/null || true
cmp -s "$root/complete-native.txt" "$root/complete-original.txt" || {
    diff -u "$root/complete-original.txt" "$root/complete-native.txt" >&2
    exit 1
}
cmp -s "$root/upstream-native.jsonl" "$root/upstream-original.jsonl" || {
    diff -u "$root/upstream-original.jsonl" "$root/upstream-native.jsonl" >&2
    exit 1
}
[[ $(wc -l < "$root/upstream-native.jsonl") == 2 ]]
grep -Fq 'success: {"status":"complete","ok":true} 200' "$root/complete-native.txt"
grep -Fq 'rejected-exchange: {"error":"Token exchange failed: 400"} 400' "$root/complete-native.txt"
printf 'OAuth start replay passed: %s\n' "$root"
