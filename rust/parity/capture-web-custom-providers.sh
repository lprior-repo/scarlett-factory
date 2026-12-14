#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
dump_rows() {
  psql -XqAt -v ON_ERROR_STOP=1 "$1" <<'SQL'
SELECT jsonb_build_object(
  'user', COALESCE((SELECT jsonb_agg(jsonb_build_object(
      'id', provider_id, 'name', name, 'url', url, 'models', models, 'auth', auth_scheme,
      'key', api_key IS NOT NULL, 'headers', headers IS NOT NULL, 'check', last_check)
      ORDER BY provider_id) FROM user_custom_providers WHERE provider_id LIKE 'capture-%'), '[]'::jsonb),
  'org', COALESCE((SELECT jsonb_agg(jsonb_build_object(
      'id', provider_id, 'name', name, 'url', url, 'models', models)
      ORDER BY provider_id) FROM custom_providers WHERE provider_id LIKE 'capture-%'), '[]'::jsonb));
SQL
}
normalize() {
  jq -cS 'walk(if type == "object" and has("latencyMs") then .latencyMs = 0
    elif type == "object" and has("at") and has("ok") then .at = "normalized" else . end)' "$1"
}
wire() {
  jq -sSc 'map({method,path,body:(if .body == "" then null else (.body | fromjson? // .body) end),
    headers:(.headers | map({key:(.[0]|ascii_downcase),value:.[1]}) | from_entries
      | with_entries(select(.key=="authorization" or .key=="x-api-key" or (.key|startswith("x-")))))}) | sort' "$1"
}
case ${1:-} in
  --capture)
    "$LAB/provider-check-fixture" "$LAB/$2-requests.jsonl" >"$LAB/$2-fixture.log" 2>&1 &
    fixture=$!
    trap 'kill -TERM "$fixture" 2>/dev/null || true; wait "$fixture" 2>/dev/null || true' EXIT
    CAPTURE_HTTP_TIMEOUT=8 bash "$root/capture-controller-http.sh" "$root/capture-web-custom-providers.jsonl" >"$LAB/$2-http.json" ;;
  --snapshot)
    side=$2
    dump_rows "$3" >"$LAB/$side-rows.json"
    wire "$LAB/$side-requests.jsonl" >"$LAB/$side-wire.json"
    if [[ -n $BINARY ]]; then
      diff -u <(normalize "$root/web-custom-providers-original.json") <(normalize "$LAB/$side-http.json")
      diff -u <(normalize "$root/web-custom-providers-original-rows.json") <(normalize "$LAB/$side-rows.json")
      diff -u "$root/web-custom-providers-original-wire.json" "$LAB/$side-wire.json"
      printf 'Matched %s %s custom provider requests, persisted rows and provider wire requests.\n' \
        "$(jq 'length' "$LAB/$side-http.json")" "$side"
    fi ;;
  *) exec bash "$root/capture-controller-lab.sh" web-custom-providers "$@" ;;
esac
