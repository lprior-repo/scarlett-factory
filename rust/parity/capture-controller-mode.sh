#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
if [[ ${1:-} == --inner ]]; then
  app=$APP
  binary=${BINARY:-}
  db=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity
  pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p 54339 -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null
  server=
  cleanup() {
    [[ -z $server ]] || kill -TERM -- -"$server" 2>/dev/null || true
    pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
  run_one() {
    local kind=$1
    dropdb -h 127.0.0.1 -p 54339 -U factory --if-exists scarlett_rust_parity
    createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
    if [[ $kind == original ]]; then
      setsid env -i PATH="$PATH" HOME="$LAB/home" DATABASE_URL="$db" \
        SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
        FACTORY_STATE_SECRET=oracle-local-only PORT=4127 HOST=127.0.0.1 \
        MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$app" run dev >"$LAB/$kind.log" 2>&1 &
    else
      setsid env -i PATH=/nonexistent HOME="$LAB/home" DATABASE_URL="$db" \
        SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_NATIVE_ONLY=yes \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= PORT=4127 \
        "$binary" >"$LAB/$kind.log" 2>&1 &
    fi
    server=$!
    local deadline=$((SECONDS + 60))
    while (( SECONDS < deadline )); do
      curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1 && break
      kill -0 "$server" || { cat "$LAB/$kind.log" >&2; return 1; }
      sleep .2
    done
    if (( SECONDS >= deadline )); then cat "$LAB/$kind.log" >&2; return 1; fi
    node "$root/capture-controller-mode.mjs" >"$LAB/$kind-http.json"
    psql -XqAt -v ON_ERROR_STOP=1 "$db" -c \
      "SELECT COALESCE(json_agg(json_build_object('id',id,'resourceId',\"resourceId\",'title',title,'metadata',metadata) ORDER BY id),'[]'::json) FROM mastra_threads WHERE id='mode-oracle-thread';" \
      >"$LAB/$kind-rows.json"
    jq --slurpfile rows "$LAB/$kind-rows.json" '. + {storedRows:$rows[0]}' \
      "$LAB/$kind-http.json" >"$LAB/$kind.json"
    kill -TERM -- -"$server" 2>/dev/null || true
    wait "$server" 2>/dev/null || true
    server=
  }
  if [[ -n $binary ]]; then
    run_one original
    run_one native
    diff -u <(jq -cS 'del(.before,.transitions,.stateAfterInvalidMode)' "$LAB/original.json") \
      <(jq -cS 'del(.before,.transitions,.stateAfterInvalidMode)' "$LAB/native.json")
    printf 'Matched %s mode-route requests, stream events, and stored rows.\n' "$(jq -r '.requests | length' "$LAB/original.json")"
  else
    run_one original
    jq -cS . "$LAB/original.json"
  fi
  exit
fi
app=$(realpath -e -- "${1:?usage: capture-controller-mode.sh SHIPPED_FACTORY_APP [NATIVE_BINARY]}")
binary=${2:-}
for file in "$app"/.env*; do
  [[ ! -e $file || ${file##*/} == .env.example ]] || { printf 'Refusing runtime env file: %s\n' "$file" >&2; exit 2; }
done
if [[ -n $binary ]]; then binary=$(realpath -e -- "$binary"); [[ -x $binary ]] || exit 2; fi
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "$root/capture-controller-mode.sh" "$app" "$binary"
fi
lab=$(mktemp -d "${TMPDIR:-/tmp}/mode.XXXXXX")
trap 'rm -rf -- "$lab"' EXIT
mkdir -p "$lab/home" "$lab/pgsock" "$lab/mastra" "$lab/app"
tar --exclude=./node_modules --exclude=./.mastra --exclude=./.git --exclude=./.beads --exclude=./tmp \
  -cf - -C "$app" . | tar -xf - -C "$lab/app"
ln -s /home/lewis/.cache/scarlett-session-pinned.d7jxqg/node_modules "$lab/app/node_modules"
initdb -D "$lab/pgdata" --auth=trust --username=factory >/dev/null
PATH="$HOME/.local/share/mise/installs/node/20.20.2/bin:$PATH" \
  bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / --tmpfs /run --bind "$lab" "$lab" \
  --proc /proc --dev /dev --setenv PATH "$PATH" --setenv HOME "$lab/home" --setenv APP "$lab/app" \
  --setenv BINARY "$binary" --setenv LAB "$lab" --setenv ROOT "$root" \
  /bin/bash "$root/capture-controller-mode.sh" --inner
