#!/usr/bin/env bash
set -euo pipefail
requests=${1:?request JSONL is required}
base=http://127.0.0.1:${CAPTURE_HTTP_PORT:-4127}
work=$(mktemp -d "${LAB:?}/capture-http.XXXXXX")
export TMPDIR=$work
trap 'rm -rf -- "$work"' EXIT
while IFS= read -r request; do
  [[ -n $request ]] || continue
  name=$(jq -r .name <<<"$request")
  method=$(jq -r .method <<<"$request")
  path=$(jq -r .path <<<"$request")
  args=(-sS --max-time "${CAPTURE_HTTP_TIMEOUT:-5}" --path-as-is -X "$method" -D "$work/headers" -o "$work/body" -w "%{http_code}")
  while IFS= read -r -d '' header; do args+=(-H "$header"); done < <(jq -j --arg base "$base" '(.headers // {}) | to_entries[] | (if .value == "{{BASE}}" then "\(.key): \($base)" elif .value == "" then "\(.key);" else "\(.key): \(.value)" end) + "\u0000"' <<<"$request")
  if jq -e 'has("body") or has("body_repeat")' <<<"$request" >/dev/null; then
    if jq -e 'has("body_repeat")' <<<"$request" >/dev/null; then
      byte=$(jq -er '.body_repeat.byte | select(type == "number" and floor == . and . >= 0 and . <= 255)' <<<"$request")
      length=$(jq -er '.body_repeat.length | select(type == "number" and floor == . and . >= 0)' <<<"$request")
      printf -v tr_byte '\\%03o' "$byte"
      head -c "$length" /dev/zero | tr '\000' "$tr_byte" >"$work/request"
    else
      jq -j '.body | if type == "string" then . else tojson end' <<<"$request" >"$work/request"
    fi
    if jq -e ".omit_content_type == true" <<<"$request" >/dev/null; then args+=(-H "Content-Type:"); fi
    args+=(--data-binary "@$work/request")
  fi
  status=$(curl "${args[@]}" "$base$path")
  expected=$(jq -r '.expect_status // empty' <<<"$request")
  if [[ -n $expected && $status != "$expected" ]]; then
    printf 'Request %s returned %s; expected %s.\n' "$name" "$status" "$expected" >&2
    cat "$work/body" >&2
    exit 1
  fi
  if [[ -n $expected ]]; then continue; fi
  awk -F ': *' 'tolower($1) ~ /^(content-type|vary|access-control-allow-origin|retry-after|cache-control)$/ {
      name = tolower($1); sub(/^[^:]*:[[:space:]]*/, ""); sub(/\r$/, ""); print name "\t" $0
    }' "$work/headers" >"$work/selected"
  jq -c --argjson status "$status" \
    --rawfile fields "$work/selected" --rawfile body "$work/body" '
    . as $request |
    ($fields | split("\n") | map(select(length>0) | split("\t") | {(.[0]):.[1]}) | add) as $headers |
    ($request.response_headers // ["content-type","vary"] | map(. as $key | {($key):($headers[$key] // null)}) | add) as $selected_headers |
    (($headers["content-type"] // "") | startswith("application/json")) as $json |
    {name:$request.name,status:$status} +
    (if $request.response=="capture" then
       {contentType:$headers["content-type"],bodyText:$body,body:($body|try fromjson catch null)}
     else
       (if $request.response=="headers" then {headers:$selected_headers}
        elif $request.response=="cors" then {headers:($selected_headers + {"access-control-allow-origin":$headers["access-control-allow-origin"]})}
        elif $request.response=="body" then {} else {contentType:$headers["content-type"]} end) +
       {body:(if $json then ($body|fromjson) else $body end)} +
       (if $request.response then {} else {raw:(if $json then null else $body end)} end)
     end)' <<<"$request"
done < "$requests" | jq -s .
