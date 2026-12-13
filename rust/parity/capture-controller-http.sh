#!/usr/bin/env bash
set -euo pipefail
requests=${1:?request JSONL is required}
base=http://127.0.0.1:4127
work=$(mktemp -d "${LAB:?}/capture-http.XXXXXX")
trap 'rm -rf -- "$work"' EXIT
while IFS= read -r request; do
  [[ -n $request ]] || continue
  name=$(jq -r .name <<<"$request")
  method=$(jq -r .method <<<"$request")
  path=$(jq -r .path <<<"$request")
  args=(-sS --max-time 5 --path-as-is -X "$method" -D "$work/headers" -o "$work/body" -w "%{http_code}")
  while IFS= read -r -d '' header; do args+=(-H "$header"); done < <(jq -j '(.headers // {}) | to_entries[] | "\(.key): \(.value)\u0000"' <<<"$request")
  if jq -e 'has("body")' <<<"$request" >/dev/null; then
    body=$(jq -r '.body | if type == "string" then . else tojson end' <<<"$request")
    args+=(--data-binary "$body")
  fi
  status=$(curl "${args[@]}" "$base$path")
  expected=$(jq -r '.expect_status // empty' <<<"$request")
  if [[ -n $expected && $status != "$expected" ]]; then
    printf 'Request %s returned %s; expected %s.\n' "$name" "$status" "$expected" >&2
    cat "$work/body" >&2
    exit 1
  fi
  if [[ -n $expected ]]; then continue; fi
  content_type=$(awk 'tolower($1) == "content-type:" { sub(/^[^:]*:[[:space:]]*/, ""); sub(/\r$/, ""); value = $0 } END { print value }' "$work/headers")
  jq -nc --arg name "$name" --arg status "$status" --arg content_type "$content_type" \
    --rawfile body "$work/body" \
    '{name:$name,status:($status|tonumber),contentType:(if $content_type == "" then null else $content_type end),body:(if ($content_type|startswith("application/json")) then ($body|fromjson) else $body end),raw:(if ($content_type|startswith("application/json")) then null else $body end)}'
done < "$requests" | jq -s .
