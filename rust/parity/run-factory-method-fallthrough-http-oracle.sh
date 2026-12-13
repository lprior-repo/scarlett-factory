#!/usr/bin/env bash
set -euo pipefail

app=$(realpath -e -- "${1:?usage: run-factory-method-fallthrough-http-oracle.sh SHIPPED_FACTORY_APP NATIVE_DEV_BINARY DIOXUS_PUBLIC_DIR}")
probe=$(realpath -e -- "${2:?native dev binary required}")
ui_dist=$(realpath -e -- "${3:?Dioxus public dir required}")
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
[[ -f $ui_dist/index.html ]] || { echo "Dioxus index.html missing: $ui_dist/index.html" >&2; exit 2; }
for file in "$app"/.env*; do
  [[ ! -e $file || ${file##*/} == .env.example ]] || { echo "Refusing runtime env file: $file" >&2; exit 2; }
done
for tool in bwrap initdb pg_ctl createdb curl jq npm node; do
  command -v "$tool" >/dev/null || { echo "Missing required tool: $tool" >&2; exit 2; }
done
lab=$(mktemp -d "${TMPDIR:-/tmp}/factory-method-fallthrough.XXXXXX")
chmod 700 "$lab"
mkdir -p "$lab/home" "$lab/mastra" "$lab/pgsock"
initdb -D "$lab/pgdata" --auth=trust --username=factory >/dev/null
cp "$root/method-fallthrough-inputs.jsonl" "$lab/inputs.jsonl"

cat >"$lab/inner.sh" <<'INNER'
set -euo pipefail
cd "$APP"
pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p 54339 -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null
encryption_key=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
server=""

wait_ready() {
  local log=$1 deadline=$((SECONDS + 60))
  while (( SECONDS < deadline )); do
    curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1 && return 0
    kill -0 "$server" 2>/dev/null || { cat "$log" >&2; return 1; }
    sleep .2
  done
  cat "$log" >&2
  return 1
}

start_original() {
  setsid env -i PATH="$PATH" HOME="$HOME" PGHOST=127.0.0.1 PGPORT=54339 PGUSER=factory \
    DATABASE_URL=postgres://factory@127.0.0.1:54339/scarlett_rust_parity SCARLETT_PARITY_DISPOSABLE_DB=yes \
    MASTRA_TELEMETRY_DISABLED=1 npm_config_update_notifier=false \
    GITHUB_ACCESS_TOKEN=offline-oracle-token FACTORY_CREDENTIAL_ENCRYPTION_KEY="$encryption_key" FACTORY_STATE_SECRET=oracle-local-only \
    PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false \
    npm --prefix "$APP" run dev >"$LAB/original.log" 2>&1 &
  server=$!
  wait_ready "$LAB/original.log"
}

start_native() {
  setsid env -i PATH="$1" HOME="$LAB/home" \
    DATABASE_URL=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity \
    SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_NATIVE_ONLY=yes \
    GITHUB_ACCESS_TOKEN=offline-oracle-token FACTORY_CREDENTIAL_ENCRYPTION_KEY="$encryption_key" FACTORY_STATE_SECRET=oracle-local-only PORT=4127 \
    MASTRACODE_UI_DIST="$UI_DIST" "$PROBE" >"$LAB/native.log" 2>&1 &
  server=$!
  wait_ready "$LAB/native.log"
}

stop_server() {
  kill -TERM -- "-$server" 2>/dev/null || kill -TERM "$server" 2>/dev/null || true
  wait "$server" 2>/dev/null || true
  server=""
}

# One normalized line per case: status, content-type, allow, vary, access-control-*, and the parsed body.
replay() {
  local output=$1 name method path status rc
  : >"$output"
  while IFS=$'\t' read -r name method path; do
    rc=0
    status=$(curl -sS --max-time 5 --path-as-is -X "$method" -D "$LAB/headers" -o "$LAB/body" \
      -w '%{http_code}' "http://127.0.0.1:4127$path" 2>>"$LAB/curl.err") || rc=$?
    if (( rc != 0 )); then
      if [[ $rc != 28 || $method != GET || $path != /api/background-tasks/stream || $status != 200 ]] ||
        ! grep -iq '^content-type: text/event-stream' "$LAB/headers"; then
        printf 'Transport failure %s (curl %s, HTTP %s)\n' "$name" "$rc" "$status" >&2
        exit 1
      fi
    fi
    jq -ncS --arg name "$name" --argjson status "$status" --rawfile headers "$LAB/headers" \
      --rawfile body "$LAB/body" -f "$LAB/normalize.jq" >>"$output"
    : >"$LAB/headers"; : >"$LAB/body"
  done <"$LAB/cases"
}

jq -r '[.name, .method, .path] | @tsv' "$LAB/inputs.jsonl" >"$LAB/cases"
start_original
replay "$LAB/original"
stop_server
start_native "$APP/node_modules/.bin:$PATH"
replay "$LAB/native"
stop_server
start_native /nonexistent
replay "$LAB/isolated"
stop_server
jq -cS '
  if .name == "mf-0111-GET" then
    .body["code-agent"].instructions |= (split("\n") | map(
      if startswith("Common binaries: ") then
        "Common binaries: " + (ltrimstr("Common binaries: ") | split(", ") | map(split(": ")[0] + ": not found") | join(", "))
      else . end) | join("\n"))
  else . end' "$LAB/native" | cmp - "$LAB/isolated"

count=$(wc -l <"$LAB/inputs.jsonl")
# Known differences: reported and counted, never passing, and they do not fail the other cases.
# GET / and GET /api: Studio HTML vs the Dioxus shell; route parity is unproven (rust/MAP.md).
known_names=(mf-0001-GET mf-root-GET)
paste -d '\t' "$LAB/original" "$LAB/native" | while IFS=$'\t' read -r o n; do
  if [[ $o != "$n" ]]; then
    name=$(printf '%s' "$o" | jq -r .name)
    if [[ " ${known_names[*]} " == *" $name "* ]]; then
      echo x >>"$LAB/known"
      printf 'KNOWN-DIFFERENT %s\n  original: %s\n  native:   %s\n' "$name" "$o" "$n" >&2
    else
      printf 'DIFF %s\n  original: %s\n  native:   %s\n' "$name" "$o" "$n" >&2
      echo x >>"$LAB/differ"
    fi
  fi
done
differ=0; known=0
[[ -f $LAB/differ ]] && differ=$(wc -l <"$LAB/differ")
[[ -f $LAB/known ]] && known=$(wc -l <"$LAB/known")
printf 'method fallthrough: %s cases, %s differ, %s known-different (%s)\n' \
  "$count" "$differ" "$known" "${known_names[*]}"
(( differ == 0 )) || exit 1
printf 'method fallthrough oracle parity passed (%s known-different excluded)\n' "$known"
INNER

cat >"$lab/normalize.jq" <<'JQ'
{
  name: $name,
  status: $status,
  body: (if $body == "" then null else (try ($body | fromjson) catch $body) end),
  headers: ($headers | split("\n") | map(sub("\r$"; "")) | map(select(length > 0))
    | map(capture("^(?<key>[^:]+): *(?<value>.*)$"))
    | map(.key |= ascii_downcase)
    | map(select(.key == "content-type" or .key == "vary" or .key == "allow" or (.key | startswith("access-control-"))))
    | from_entries)
}
JQ

bwrap --unshare-net --unshare-pid --die-with-parent --clearenv \
  --ro-bind / / --bind "$lab" "$lab" --bind "$lab/mastra" "$app/.mastra" \
  --proc /proc --dev /dev --setenv PATH "$PATH" --setenv HOME "$lab/home" \
  --setenv APP "$app" --setenv PROBE "$probe" --setenv LAB "$lab" --setenv UI_DIST "$ui_dist" \
  /bin/bash "$lab/inner.sh"
