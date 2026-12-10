#!/usr/bin/env bash
# Replays the 12 original GET/OPTIONS /web/github/status captures (CORS origin and auth states,
# healthy/mismatch/corrupt stored settings) against the native candidate and diffs status, headers
# (order-insensitive, Date excluded) and exact body bytes.
set -euo pipefail

if (($# != 3)); then
  printf 'usage: %s LAB CANDIDATE RECORDING_JSON\n' "${0##*/}" >&2
  exit 2
fi
expected_db=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
  printf 'Run against the disposable Scarlett database.\n' >&2
  exit 2
fi
lab=$(realpath -e -- "$1")
candidate=$(realpath -e -- "$2")
recording=$(realpath -e -- "$3")
source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
port=4206
[[ -x $candidate && -s $recording ]] || { printf 'Candidate must be executable and recording must exist.\n' >&2; exit 2; }

work=$(mktemp -d "${TMPDIR:-/tmp}/integration-readiness-origin.XXXXXX")
server_pid=
stop_server() {
  if [[ -n $server_pid ]]; then
    kill -TERM -- "-$server_pid" 2>/dev/null || true
    wait "$server_pid" 2>/dev/null || true
    server_pid=
  fi
}
trap 'stop_server; rm -rf -- "$work"' EXIT

# Same launch environment the recorder gave the original app, so the seeded ciphertext decrypts.
start_server() {
  stop_server
  setsid env -i "PATH=$PATH" "HOME=$work" "TMPDIR=$work" LANG=C.UTF-8 TZ=UTC \
    "DATABASE_URL=$expected_db" SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_NATIVE_ONLY=yes \
    MASTRA_TELEMETRY_DISABLED=1 MASTRA_OFFLINE=1 \
    FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
    FACTORY_STATE_SECRET=integration-readiness-oracle PORT="$port" HOST=127.0.0.1 \
    GITHUB_ACCESS_TOKEN=synthetic-github-token "$candidate" >"$work/server.log" 2>&1 &
  server_pid=$!
  for ((attempt = 0; attempt < 150; attempt++)); do
    if curl -fsS --max-time 1 "http://127.0.0.1:$port/health" >/dev/null 2>&1; then
      return 0
    fi
    if ! kill -0 "$server_pid" 2>/dev/null; then
      tail -n 60 "$work/server.log" >&2 || true
      return 1
    fi
    sleep .2
  done
  tail -n 60 "$work/server.log" >&2 || true
  return 1
}

seed_variant() {
  local variant=$1 seeded
  seeded=$(node "$source_dir/integration-readiness-seed.mjs" "$lab" "$variant")
  psql "$expected_db" -qc "delete from integration_settings where integration_id='github';" \
    -c "delete from source_control_installations where integration_id='github' and org_id='local';" \
    -c "insert into integration_settings (id,integration_id,org_id,user_id,config,created_at,updated_at) values (gen_random_uuid(),'github','local','local','$seeded'::jsonb,now(),now());" >/dev/null
}

# One response as {variant,method,label,status,headers,body}. Headers are the CRLF-split lines
# after the status line, blank lines, Date, and the Node transport hop-by-hop headers
# (Connection, Keep-Alive) dropped, the rest sorted. Those hop-by-hop headers are set by the
# Node recorder's HTTP server, not by the route contract.
normalise_jq='
  (split("\r\n") | map(select(. != ""))) as $lines
  | {status: $lines[0],
     headers: ($lines[1:] | map(select(test("^([Dd]ate|[Cc]onnection|[Kk]eep-[Aa]live): ") | not)) | sort)}'

native_rows=$work/native.jsonl
: >"$native_rows"
for variant in healthy mismatch corrupt; do
  seed_variant "$variant"
  start_server
  for req in "GET|none|" "GET|allowed|http://localhost:4173" \
    "GET|disallowed|https://untrusted.invalid" "OPTIONS|preflight-allowed|http://localhost:4173"; do
    IFS='|' read -r method label origin <<<"$req"
    hdr=()
    [[ -n $origin ]] && hdr+=(-H "Origin: $origin")
    [[ $method == OPTIONS ]] && hdr+=(-H 'Access-Control-Request-Method: GET')
    curl -sS --max-time 30 -X "$method" -D "$work/headers" -o "$work/body" "${hdr[@]}" \
      "http://127.0.0.1:$port/web/github/status"
    jq -nc --arg variant "$variant" --arg method "$method" --arg label "$label" \
      --rawfile raw "$work/headers" --rawfile body "$work/body" \
      "{variant:\$variant,method:\$method,label:\$label} + (\$raw | $normalise_jq) + {body:\$body}" \
      >>"$native_rows"
  done
  stop_server
done

original_rows=$work/original.jsonl
jq -c "
  .[] | {variant,method,label} + (.raw_headers | $normalise_jq) + {body}" "$recording" >"$original_rows"

count=$(wc -l <"$native_rows")
[[ $count == 12 ]] || { printf 'Expected 12 native responses, got %s.\n' "$count" >&2; exit 1; }
if ! diff -u <(jq -cS . "$original_rows") <(jq -cS . "$native_rows") >"$work/diff.txt"; then
  cat "$work/diff.txt" >&2
  printf 'FAIL: native GitHub status responses differ from the original recordings.\n' >&2
  exit 1
fi
printf 'PASS: %s original GitHub status CORS/auth responses matched exactly.\n' "$count"
