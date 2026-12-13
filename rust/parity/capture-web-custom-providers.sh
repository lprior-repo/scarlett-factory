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
if [[ ${1:-} == --inner ]]; then
  db=postgres://factory@127.0.0.1:54339/scarlett_rust_parity
  server=
  provider=
  cleanup() {
    if [[ -n $server ]]; then
      kill -TERM -- "-$server" 2>/dev/null || true
      wait "$server" 2>/dev/null || true
    fi
    if [[ -n $provider ]]; then
      kill -TERM -- "-$provider" 2>/dev/null || true
      wait "$provider" 2>/dev/null || true
    fi
    pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
  pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p 54339 -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null
  stop() {
    kill -TERM -- "-$server" 2>/dev/null || true
    wait "$server" 2>/dev/null || true
    kill -TERM -- "-$provider" 2>/dev/null || true
    wait "$provider" 2>/dev/null || true
    server=
    provider=
  }
  start() {
    local kind=$1 log deadline
    log="$LAB/$kind.log"
    if [[ $kind == original ]]; then
      setsid env -i PATH="$PATH" HOME="$LAB/home" DATABASE_URL="$db" SCARLETT_PARITY_DISPOSABLE_DB=yes \
        MASTRA_TELEMETRY_DISABLED=1 FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
        FACTORY_STATE_SECRET=oracle-local-only PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false \
        npm --prefix "$APP" run dev >"$log" 2>&1 &
    else
      setsid env -i PATH=/nonexistent HOME="$LAB/home" SCARLETT_PARITY_DISPOSABLE_DB=yes \
        DATABASE_URL="$NATIVE_DB" SCARLETT_PARITY_NATIVE_ONLY=yes \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= PORT=4127 HOST=127.0.0.1 \
        "$BINARY" >"$log" 2>&1 &
    fi
    server=$!
    setsid "$FIXTURE" "$LAB/$kind-requests.jsonl" >"$LAB/$kind-fixture.log" 2>&1 &
    provider=$!
    deadline=$((SECONDS + 55))
    while (( SECONDS < deadline )); do
      curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1 && return
      kill -0 "$server" 2>/dev/null || break
      sleep .2
    done
    cat "$log" >&2
    return 1
  }
  run_side() {
    local side=$1
    createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
    start "$side"
    node "$root/capture-web-custom-providers.mjs" >"$LAB/$side-http.json"
    stop
    dump_rows "$db" >"$LAB/$side-rows.json"
    dropdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
  }
  run_side original
  wire "$LAB/original-requests.jsonl" >"$LAB/original-wire.json"
  if [[ -n $BINARY ]]; then
    for pair in "http $root/web-custom-providers-original.json" \
      "rows $root/web-custom-providers-original-rows.json"; do
      read -r side pinned <<<"$pair"
      diff -u <(normalize "$pinned") <(normalize "$LAB/original-$side.json") ||
        { printf 'The original no longer matches the pinned %s recording.\n' "$side" >&2; exit 1; }
    done
    diff -u "$root/web-custom-providers-original-wire.json" "$LAB/original-wire.json" ||
      { printf 'The original no longer matches the pinned provider wire recording.\n' >&2; exit 1; }
    run_side native
    diff -u <(normalize "$root/web-custom-providers-original.json") <(normalize "$LAB/native-http.json")
    diff -u <(normalize "$root/web-custom-providers-original-rows.json") <(normalize "$LAB/native-rows.json")
    diff -u "$root/web-custom-providers-original-wire.json" <(wire "$LAB/native-requests.jsonl")
    printf "Matched %s custom provider requests, persisted rows and provider wire requests against the original.\n" \
      "$(jq 'length' "$LAB/native-http.json")"
  fi
  exit
fi
app=$(realpath -e -- "${1:?usage: capture-web-custom-providers.sh <Scarlett app checkout> [native binary]}")
binary=${2:-}
if [[ -n $binary ]]; then
  binary=$(realpath -e -- "$binary")
  [[ -x $binary ]]
fi
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- \
    /bin/bash "$root/capture-web-custom-providers.sh" "$app" ${binary:+"$binary"}
fi
export PATH="$HOME/.cargo/bin:$PATH"
native_db=$(sed -n 's/^ *DATABASE_URL=\(postgres:\/\/factory:[^ ]*\) SCARLETT_PARITY_NATIVE_ONLY=yes.*/\1/p' \
  "$root/capture-controller-om-overview-glm.sh")
[[ -n $native_db ]] || { printf 'The native database URL was not found.\n' >&2; exit 2; }
lab=$(mktemp -d "${TMPDIR:-/tmp}/pg.XXXXXX")
chmod 700 "$lab"
if [[ -z ${CAPTURE_KEEP_LAB:-} ]]; then trap 'rm -rf -- "$lab"' EXIT; fi
mkdir -p "$lab/home" "$lab/pgsock" "$lab/app"
rustc --edition=2024 "$root/provider-check-fixture.rs" -o "$lab/provider-check-fixture"
tar -C "$app" -cf - \
  --exclude=node_modules --exclude=.beads --exclude=.cargo --exclude=target \
  --exclude=.git --exclude=.jj --exclude=.direnv --exclude=.worktrees \
  --exclude='*.log' --exclude='.env' --exclude='.env.*' \
  --exclude=__pycache__ --exclude=.pytest_cache --exclude=.DS_Store \
  . | tar -xf - -C "$lab/app"
ln -s "$app/node_modules" "$lab/app/node_modules"
initdb -D "$lab/pgdata" --auth=trust --username=factory >/dev/null
status=0
bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / --tmpfs /run --bind "$lab" "$lab" \
  --proc /proc --dev /dev --setenv PATH "$PATH" --setenv HOME "$lab/home" --setenv APP "$lab/app" \
  --setenv LAB "$lab" --setenv BINARY "$binary" --setenv NATIVE_DB "$native_db" \
  --setenv FIXTURE "$lab/provider-check-fixture" \
  /bin/bash "$root/capture-web-custom-providers.sh" --inner || status=$?
if (( status != 0 )); then
  printf 'The capture did not match; the pinned recording was left unchanged.\n' >&2
  exit "$status"
fi
cp "$lab/original-http.json" "$root/web-custom-providers-original.json"
cp "$lab/original-rows.json" "$root/web-custom-providers-original-rows.json"
cp "$lab/original-wire.json" "$root/web-custom-providers-original-wire.json"
