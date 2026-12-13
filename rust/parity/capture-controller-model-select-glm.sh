#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
pg_port=${MODEL_SELECT_PG_PORT:-54339}
http_port=${MODEL_SELECT_HTTP_PORT:-4127}
db="postgres://factory@127.0.0.1:${pg_port}/scarlett_rust_parity"
native_db="postgres://factory:factory@127.0.0.1:${pg_port}/scarlett_rust_parity"
base="http://127.0.0.1:${http_port}"

seed() {
  psql -XqAt -v ON_ERROR_STOP=1 "$1" <<'SQL'
INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt")
VALUES
  ('ms-cold-thread','local','Cold model selection','{}',now() - interval '1 day',now() - interval '1 day'),
  ('ms-foreign-thread','foreign-synthetic','Foreign synthetic','{"currentModelId":"synthetic/before"}',now() - interval '1 day',now() - interval '1 day');
SQL
}

dump_threads() {
  psql -XqAt -v ON_ERROR_STOP=1 "$1" <<'SQL'
SELECT COALESCE(json_agg(json_build_object('id',id,'resourceId',"resourceId",'title',title,'metadata',metadata) ORDER BY id),'[]'::json)
FROM mastra_threads WHERE id LIKE 'ms-%';
SQL
}

if [[ ${1:-} == --inner ]]; then
  server=
  cleanup() {
    if [[ -n $server ]]; then
      kill -TERM -- "-$server" 2>/dev/null || true
      wait "$server" 2>/dev/null || true
    fi
    pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
  pg_ctl -D "$LAB/pgdata" -w -t 15 -o "-h 127.0.0.1 -p ${pg_port} -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null
  createdb -h 127.0.0.1 -p "${pg_port}" -U factory scarlett_rust_parity
  start() {
    local kind=$1
    log="$LAB/$kind.log"
    if [[ $kind == original ]]; then
      setsid env -i PATH="$PATH" HOME="$LAB/home" DATABASE_URL="$db" SCARLETT_PARITY_DISPOSABLE_DB=yes \
        MASTRA_TELEMETRY_DISABLED=1 FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
        FACTORY_STATE_SECRET=oracle-local-only PORT="${http_port}" HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false \
        npm --prefix "$APP" run dev >"$log" 2>&1 &
    else
      setsid env -i PATH=/nonexistent HOME="$LAB/home" SCARLETT_PARITY_DISPOSABLE_DB=yes \
        DATABASE_URL="$native_db" SCARLETT_PARITY_NATIVE_ONLY=yes \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= PORT="${http_port}" \
        "$BINARY" >"$log" 2>&1 &
    fi
    server=$!
    local deadline=$((SECONDS + 150))
    while (( SECONDS < deadline )); do
      curl -fsS --max-time 1 "${base}/health" >/dev/null 2>&1 && return
      kill -0 "$server" 2>/dev/null || break
      sleep .2
    done
    cat "$log" >&2
    return 1
  }
  stop() {
    kill -TERM -- "-$server" 2>/dev/null || true
    wait "$server" 2>/dev/null || true
    server=
  }
  capture() {
    local kind=$1
    start "$kind"
    stop
    seed "$db"
    dump_threads "$db" >"$LAB/$kind-before.json"
    start "$kind"
    MS_BASE="$base" node "$root/capture-controller-model-select-glm.mjs" >"$LAB/$kind-http.json"
    stop
    dump_threads "$db" >"$LAB/$kind-threads.json"
    jq -n --slurpfile http "$LAB/$kind-http.json" --slurpfile before "$LAB/$kind-before.json" \
      --slurpfile threads "$LAB/$kind-threads.json" \
      '{requests:$http[0], threads_before:$before[0], threads_after:$threads[0]}' >"$LAB/$kind-full.json"
  }
  capture original
  if [[ -n $BINARY ]]; then
    dropdb -h 127.0.0.1 -p "${pg_port}" -U factory scarlett_rust_parity
    createdb -h 127.0.0.1 -p "${pg_port}" -U factory scarlett_rust_parity
    capture native
    diff -u <(jq -cS . "$LAB/original-full.json") <(jq -cS . "$LAB/native-full.json") || { echo "controller model-select replay diverged from the original" >&2; exit 1; }
    printf "Matched %s controller model select cases against the original.\n" \
      "$(jq '.requests | length' "$LAB/native-full.json")"
  fi
  exit
fi

app=$(realpath -e -- "${1:?usage: capture-controller-model-select-glm.sh SHIPPED_FACTORY_APP [NATIVE_BINARY]}")
binary=${2:-}
if [[ -n $binary ]]; then
  binary=$(realpath -e -- "$binary")
  [[ -x $binary ]]
fi
for file in "$app"/.env*; do
  [[ ! -e $file || ${file##*/} == .env.example ]] || { printf 'Refusing runtime env file: %s\n' "$file" >&2; exit 2; }
done
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- \
    /bin/bash "$root/capture-controller-model-select-glm.sh" "$app" ${binary:+"$binary"}
fi
lab=$(mktemp -d "${TMPDIR:-/tmp}/pg.XXXXXX")
chmod 700 "$lab"
trap 'rm -rf -- "$lab"' EXIT
mkdir -p "$lab/home" "$lab/pgsock" "$lab/app"
tar --exclude=./node_modules --exclude=./.mastra --exclude=./.git --exclude=./.beads --exclude=./tmp \
  -cf - -C "$app" . | tar -xf - -C "$lab/app"
ln -s "$app/node_modules" "$lab/app/node_modules"
initdb -D "$lab/pgdata" --auth=trust --username=factory >/dev/null
bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / --tmpfs /run --bind "$lab" "$lab" \
  --proc /proc --dev /dev --setenv PATH "$PATH" --setenv HOME "$lab/home" --setenv APP "$lab/app" \
  --setenv LAB "$lab" --setenv BINARY "$binary" --setenv MODEL_SELECT_PG_PORT "$pg_port" \
  --setenv MODEL_SELECT_HTTP_PORT "$http_port" \
  /bin/bash "$root/capture-controller-model-select-glm.sh" --inner
cp "$lab/original-full.json" "$root/rust-controller-model-select-glm-original.json"