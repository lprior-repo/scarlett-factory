#!/usr/bin/env bash
set -euo pipefail

root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
if [[ ${1:-} == --inner ]]; then
  db=postgres://factory@127.0.0.1:54339/scarlett_rust_parity
  server=
  cleanup() {
    if [[ -n $server ]]; then
      kill -TERM -- "-$server" 2>/dev/null || true
      wait "$server" 2>/dev/null || true
    fi
    pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
  pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p 54339 -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null
  createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
  start_app() {
    local log="$LAB/$1.log" deadline=$((SECONDS + 90))
    if [[ $1 == original ]]; then
      setsid env -i PATH="$PATH" HOME="$LAB/home" DATABASE_URL="$db" SCARLETT_PARITY_DISPOSABLE_DB=yes \
        MASTRA_TELEMETRY_DISABLED=1 FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
        FACTORY_STATE_SECRET=oracle-local-only PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false \
        npm --prefix "$APP" run dev >"$log" 2>&1 &
    else
      setsid env -i PATH=/nonexistent HOME="$LAB/home" SCARLETT_PARITY_DISPOSABLE_DB=yes \
        DATABASE_URL=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity \
        SCARLETT_PARITY_NATIVE_ONLY=yes \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= PORT=4127 \
        "$BINARY" >"$log" 2>&1 &
    fi
    server=$!
    while (( SECONDS < deadline )); do
      curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1 && return
      kill -0 "$server" 2>/dev/null || break
      sleep .2
    done
    cat "$log" >&2
    return 1
  }
  seed() {
    local deadline=$((SECONDS + 30))
    while (( SECONDS < deadline )); do
      psql -XqAt -v ON_ERROR_STOP=1 "$db" -c "SELECT 1 FROM mastra_threads LIMIT 1" >/dev/null 2>&1 && break
      sleep .2
    done
    psql -XqAt -v ON_ERROR_STOP=1 "$db" -f "$LAB/goal-read-fixtures.sql"
  }
  replay() {
    local kind=$1 line name method path body status
    : >"$LAB/$kind.jsonl"
    while IFS= read -r line; do
      [[ -n $line ]] || continue
      name=$(jq -r .name <<<"$line"); method=$(jq -r .method <<<"$line"); path=$(jq -r .path <<<"$line")
      body=$(jq -r ".body // empty" <<<"$line")
      local -a args=(-sS --max-time 10 -X "$method" -D "$LAB/headers" -o "$LAB/body" -w "%{http_code}")
      while IFS= read -r -d "" header; do args+=(-H "$header"); done < <(jq -j "(.headers // {}) | to_entries[] | \"\(.key): \(.value)\\u0000\"" <<<"$line")
      if [[ -n $body ]]; then args+=(-H "content-type: application/json" --data-binary "$body"); fi
      status=$(curl "${args[@]}" "http://127.0.0.1:4127$path")
      jq -ncS --arg name "$name" --argjson status "$status" --rawfile headers "$LAB/headers" --rawfile body "$LAB/body" \
        '{name:$name,status:$status,body:(if $body == "" then null else ($body|fromjson) end)}' >>"$LAB/$kind.jsonl"
    done < "$ROOT/factory-controller-goal-read-inputs.jsonl"
  }
  for kind in original native; do
    if [[ $kind == native && -z ${BINARY:-} ]]; then continue; fi
    start_app "$kind"
    psql -XqAt -v ON_ERROR_STOP=1 "$db" -c 'TRUNCATE mastra_thread_state, mastra_threads, factory_projects' >/dev/null
    seed
    replay "$kind"
    if [[ -n ${KEEP:-} ]]; then
      psql -XqAt "$db" -c "SELECT \"threadId\", type, value FROM mastra_thread_state ORDER BY 1,2" >"$KEEP/goal-read-$kind-state.txt"
      psql -XqAt "$db" -c "SELECT id, \"resourceId\" FROM mastra_threads WHERE id LIKE 'goal-read-%' OR id = '11111111-2222-4333-8444-555555555555' ORDER BY 1" >"$KEEP/goal-read-$kind-threads.txt"
    fi
    kill -TERM -- "-$server" 2>/dev/null || true
    wait "$server" 2>/dev/null || true
    server=
  done
  if [[ -n ${KEEP:-} ]]; then
    cp "$LAB/original.jsonl" "$KEEP/goal-read-original.jsonl"
    [[ ! -f $LAB/native.jsonl ]] || cp "$LAB/native.jsonl" "$KEEP/goal-read-native.jsonl"
  fi
  if [[ -f $LAB/native.jsonl ]]; then
    if diff -u <(jq -cS . "$LAB/original.jsonl") <(jq -cS . "$LAB/native.jsonl"); then
      printf 'Matched %s controller goal read HTTP cases against the shipped original.\n' "$(jq -s length "$LAB/original.jsonl")"
    else
      exit 1
    fi
  else
    jq -cS . "$LAB/original.jsonl" >"$LAB/original-sorted.jsonl"
    jq -s '{requests:map({name,status,body})}' "$LAB/original-sorted.jsonl"
  fi
  exit
fi

app=$(realpath -e -- "${1:?usage: factory-controller-goal-read-capture.sh SHIPPED_FACTORY_APP [NATIVE_BINARY]}")
binary=${2:-}
[[ -z $binary ]] || binary=$(realpath -e -- "$binary")
for file in "$app"/.env*; do
  [[ ! -e $file || ${file##*/} == .env.example ]] || { printf 'Refusing runtime env file: %s\n' "$file" >&2; exit 2; }
done
for tool in bwrap initdb pg_ctl createdb psql curl jq npm node; do
  command -v "$tool" >/dev/null || { printf 'Missing required tool: %s\n' "$tool" >&2; exit 2; }
done
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" \
    run -- /bin/bash "${BASH_SOURCE[0]}" "$app" ${binary:+"$binary"}
fi
lab=$(mktemp -d "${TMPDIR:-/tmp}/pg.XXXXXX")
chmod 700 "$lab"
trap 'rm -rf -- "$lab"' EXIT
mkdir -p "$lab/home" "$lab/pgsock" "$lab/app"
tar --exclude=./node_modules --exclude=./.mastra --exclude=./.git --exclude=./.beads --exclude=./tmp \
  -cf - -C "$app" . | tar -xf - -C "$lab/app"
ln -s "$app/node_modules" "$lab/app/node_modules"
cp "$root/factory-controller-goal-read-fixtures.sql" "$lab/goal-read-fixtures.sql"
initdb -D "$lab/pgdata" --auth=trust --username=factory >/dev/null
keep_args=()
[[ -z ${KEEP:-} ]] || keep_args=(--bind "$KEEP" "$KEEP")
bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / --tmpfs /run --bind "$lab" "$lab" \
  "${keep_args[@]}" \
  --proc /proc --dev /dev --setenv PATH "$PATH" --setenv HOME "$lab/home" --setenv APP "$lab/app" \
  --setenv LAB "$lab" --setenv BINARY "$binary" --setenv ROOT "$root" --setenv KEEP "${KEEP:-}" \
  /bin/bash "$root/factory-controller-goal-read-capture.sh" --inner
