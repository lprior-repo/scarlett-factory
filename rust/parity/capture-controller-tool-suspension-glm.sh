#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
dump_rows() {
  local db=$1 mode=$2
  local t_excl="TRUE" m_excl="TRUE" s_excl="TRUE" v_excl="TRUE"
  if [[ -n $mode ]]; then
    t_excl="id NOT LIKE 'ts-glm-r%'"
    m_excl="thread_id NOT LIKE 'ts-glm-r%'"
    s_excl="\"threadId\" NOT LIKE 'ts-glm-r%'"
    v_excl="metadata->>'thread_id' NOT LIKE 'ts-glm-r%'"
  fi
  local threads messages states vectors
  threads=$(psql -XqAt -v ON_ERROR_STOP=1 -v t_excl="$t_excl" "$db" <<'SQL'
SELECT COALESCE(json_agg(json_build_object('id',id,'resourceId',"resourceId") ORDER BY id),'[]'::json)
FROM mastra_threads WHERE id LIKE 'ts-glm-%' AND :t_excl;
SQL
)
  messages=$(psql -XqAt -v ON_ERROR_STOP=1 -v m_excl="$m_excl" "$db" <<'SQL'
SELECT COALESCE(json_agg(json_build_object('id',id,'threadId',thread_id) ORDER BY id),'[]'::json)
FROM mastra_messages WHERE thread_id LIKE 'ts-glm-%' AND :m_excl;
SQL
)
  states=$(psql -XqAt -v ON_ERROR_STOP=1 -v s_excl="$s_excl" "$db" <<'SQL'
SELECT COALESCE(json_agg(json_build_object('threadId',"threadId",'type',type) ORDER BY "threadId",type),'[]'::json)
FROM mastra_thread_state WHERE "threadId" LIKE 'ts-glm-%' AND :s_excl;
SQL
)
  if [[ $(psql -XqAt "$db" -c "SELECT to_regclass('memory_messages') IS NOT NULL") == t ]]; then
    vectors=$(psql -XqAt -v ON_ERROR_STOP=1 -v v_excl="$v_excl" "$db" <<'SQL'
SELECT COALESCE(json_agg(json_build_object('id',id,'threadId',metadata->>'thread_id') ORDER BY id),'[]'::json)
FROM memory_messages WHERE metadata->>'thread_id' LIKE 'ts-glm-%' AND :v_excl;
SQL
)
  else
    vectors='[]'
  fi
  jq -n --argjson threads "$threads" --argjson messages "$messages" \
    --argjson states "$states" --argjson vectors "$vectors" \
    '{threads:$threads,messages:$messages,states:$states,vectors:$vectors}'
}
if [[ ${1:-} == --inner ]]; then
  pg_port=${CAPTURE_PG_PORT:-54339}
  http_port=${CAPTURE_HTTP_PORT:-4127}
  db=postgres://factory@127.0.0.1:${pg_port}/scarlett_rust_parity
  server=
  cleanup() {
    if [[ -n $server ]]; then
      kill -TERM -- "-$server" 2>/dev/null || true
      wait "$server" 2>/dev/null || true
    fi
    pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
  pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p ${pg_port} -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null
  createdb -h 127.0.0.1 -p ${pg_port} -U factory scarlett_rust_parity
  start() {
    local kind=$1
    log="$LAB/$kind.log"
    if [[ $kind == original ]]; then
      setsid env -i PATH="$PATH" HOME="$LAB/home" DATABASE_URL="$db" SCARLETT_PARITY_DISPOSABLE_DB=yes \
        MASTRA_TELEMETRY_DISABLED=1 FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
        FACTORY_STATE_SECRET=oracle-local-only PORT=${http_port} HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false \
        npm --prefix "$APP" run dev >"$log" 2>&1 &
    else
      setsid env -i PATH=/nonexistent HOME="$LAB/home" SCARLETT_PARITY_DISPOSABLE_DB=yes \
        DATABASE_URL=postgres://factory:factory@127.0.0.1:${pg_port}/scarlett_rust_parity SCARLETT_PARITY_NATIVE_ONLY=yes \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= PORT=${http_port} \
        "$BINARY" >"$log" 2>&1 &
    fi
    server=$!
    local deadline=$((SECONDS + 55))
    while (( SECONDS < deadline )); do
      curl -fsS --max-time 1 "http://127.0.0.1:${http_port}/health" >/dev/null 2>&1 && return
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
  if [[ ${NATIVE_ONLY:-no} == yes ]]; then
    [[ -n $BINARY ]] || { printf 'Native-only replay requires a candidate binary.\n' >&2; exit 2; }
    cp "$root/rust-controller-tool-suspension-glm-original.json" "$LAB/original.json"
    start native
    stop
    "$root/sql/factory-controller-tool-suspension-glm-fixtures.sh" "$db"
    dump_rows "$db" "" >"$LAB/native-before.json"
    start native
    CAPTURE_HTTP_PORT=${http_port} BASE="http://127.0.0.1:${http_port}" "$HELPER" >"$LAB/native.json"
    stop
    dump_rows "$db" active >"$LAB/native-rows.json"
    jq -n --slurpfile native "$LAB/native.json" --slurpfile before "$LAB/native-before.json" --slurpfile rows "$LAB/native-rows.json" \
      '{requests:$native[0], before:$before[0], after:$rows[0]}' >"$LAB/native-full.json"
    diff -u <(jq -cS . "$LAB/original.json") <(jq -cS . "$LAB/native-full.json")
    printf 'Matched %s saved controller tool suspension cases against the native candidate.\n' \
      "$(jq '.requests | length' "$LAB/native.json") HTTP requests"
    exit
  fi
  start original
  stop
  $root/sql/factory-controller-tool-suspension-glm-fixtures.sh "$db"
  dump_rows "$db" "" >"$LAB/before.json"
  start original
  CAPTURE_HTTP_PORT=${http_port} BASE="http://127.0.0.1:${http_port}" "$HELPER" >"$LAB/http.json"
  stop
  dump_rows "$db" active >"$LAB/rows.json"
  jq -n --slurpfile http "$LAB/http.json" --slurpfile before "$LAB/before.json" --slurpfile rows "$LAB/rows.json" \
    '{requests:$http[0], before:$before[0], after:$rows[0]}' >"$LAB/original.json"
  if [[ -n $BINARY ]]; then
    dropdb -h 127.0.0.1 -p ${pg_port} -U factory scarlett_rust_parity
    createdb -h 127.0.0.1 -p ${pg_port} -U factory scarlett_rust_parity
    start native
    stop
    $root/sql/factory-controller-tool-suspension-glm-fixtures.sh "$db"
    dump_rows "$db" "" >"$LAB/native-before.json"
    start native
    CAPTURE_HTTP_PORT=${http_port} BASE="http://127.0.0.1:${http_port}" "$HELPER" >"$LAB/native.json"
    stop
    dump_rows "$db" active >"$LAB/native-rows.json"
    jq -n --slurpfile native "$LAB/native.json" --slurpfile before "$LAB/native-before.json" --slurpfile rows "$LAB/native-rows.json" \
      '{requests:$native[0], before:$before[0], after:$rows[0]}' >"$LAB/native-full.json"
    diff_status=0
    diff -u \
      <(jq -cS . "$LAB/original.json") \
      <(jq -cS . "$LAB/native-full.json") || diff_status=$?
    if (( diff_status != 0 )); then exit "$diff_status"; fi
    printf "Matched %s controller tool suspension cases against the original.\n" \
      "$(jq '.requests | length' "$LAB/native.json")"
  fi
  exit
fi
app=$(realpath -e -- "${1:?usage: capture-controller-tool-suspension-glm.sh SHIPPED_FACTORY_APP [NATIVE_BINARY]}")
binary=${2:-}
if [[ -n $binary ]]; then
  [[ -x $binary ]] || { printf 'Native binary not executable: %s\n' "$binary" >&2; exit 2; }
fi
for file in "$app"/.env*; do
  [[ ! -e $file || ${file##*/} == .env.example ]] || { printf 'Refusing runtime env file: %s\n' "$file" >&2; exit 2; }
done
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "$root/capture-controller-tool-suspension-glm.sh" "$app" ${binary:+"$binary"}
fi
target_dir=${CARGO_TARGET_DIR:-}
if [[ -z $target_dir ]]; then
  if [[ ${TARGET_REAPER_RUN_ROOT:-} == /* ]]; then
    target_dir="$TARGET_REAPER_RUN_ROOT/cargo-target"
  else
    target_dir="$HOME/.cache/tmp/scarlett-controller-tool-suspension-target"
  fi
fi
mkdir -p -- "$target_dir"
export CARGO_TARGET_DIR=$target_dir
cargo build --locked --manifest-path "$root/../app/Cargo.toml" --bin capture-controller-tool-suspension
helper=$(realpath -e -- "$CARGO_TARGET_DIR/debug/capture-controller-tool-suspension")
lab=$(mktemp -d "${TMPDIR:-$HOME/.cache/tmp}/pg.XXXXXX")
chmod 700 "$lab"
trap 'rm -rf -- "$lab"' EXIT
if [[ ${NATIVE_ONLY:-no} == yes ]]; then
  inner_path=/usr/bin:/bin
  mkdir -p "$lab/home" "$lab/pgsock"
else
  inner_path=$PATH
  mkdir -p "$lab/home" "$lab/pgsock" "$lab/app"
  tar --exclude=./node_modules --exclude=./.mastra --exclude=./.git --exclude=./.beads --exclude=./tmp \
    -cf - -C "$app" . | tar -xf - -C "$lab/app"
  ln -s "$app/node_modules" "$lab/app/node_modules"
fi
initdb -D "$lab/pgdata" --auth=trust --username=factory >/dev/null
status=0
bwrap_env=(--setenv LAB "$lab" --setenv BINARY "$binary" --setenv HELPER "$helper" --setenv NATIVE_ONLY "${NATIVE_ONLY:-no}" \
  --setenv CAPTURE_PG_PORT "${CAPTURE_PG_PORT:-54339}" --setenv CAPTURE_HTTP_PORT "${CAPTURE_HTTP_PORT:-4127}")
if [[ ${NATIVE_ONLY:-no} != yes ]]; then bwrap_env+=(--setenv APP "$lab/app"); fi
bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / --tmpfs /run --bind "$lab" "$lab" \
  --proc /proc --dev /dev --setenv PATH "$inner_path" --setenv HOME "$lab/home" \
  "${bwrap_env[@]}" \
  /bin/bash "$root/capture-controller-tool-suspension-glm.sh" --inner || status=$?
if (( status != 0 )); then exit "$status"; fi
if [[ ${NATIVE_ONLY:-no} != yes ]]; then
  cp "$lab/original.json" "$root/rust-controller-tool-suspension-glm-original.json"
  [[ -n $binary && -f "$lab/native-full.json" ]] && cp "$lab/native-full.json" "$root/rust-controller-tool-suspension-glm-native.json"
fi
exit "${status:-0}"
