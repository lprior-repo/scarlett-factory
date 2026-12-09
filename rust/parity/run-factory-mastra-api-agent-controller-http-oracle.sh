#!/usr/bin/env bash
set -euo pipefail

app=$(realpath -e -- "${1:?usage: $0 SHIPPED_FACTORY_APP NATIVE_BINARY}")
binary=$(realpath -e -- "${2:?usage: $0 SHIPPED_FACTORY_APP NATIVE_BINARY}")
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
[[ -x $binary ]] || { printf 'Rust binary is not executable: %s\n' "$binary" >&2; exit 2; }
for file in "$app"/.env*; do
  [[ ! -e $file || ${file##*/} == .env.example ]] || { printf 'Refusing runtime env file: %s\n' "$file" >&2; exit 2; }
done
for tool in bwrap initdb pg_ctl createdb dropdb curl jq npm node; do
  command -v "$tool" >/dev/null || { printf 'Missing required tool: %s\n' "$tool" >&2; exit 2; }
done
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" \
    run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
: "${SCARLETT_PARITY_PG_PORT:?set SCARLETT_PARITY_PG_PORT to the isolated PostgreSQL port}"
lab=$(mktemp -d "${TMPDIR:?missing capped scratch TMPDIR}/pg.XXXXXX")
chmod 700 "$lab"
trap 'rm -rf -- "$lab"; rmdir -- "$app/.mastra" "$app/src/mastra/public" 2>/dev/null || true' EXIT
mkdir -p "$lab/home" "$lab/pgsock" "$lab/mastra" "$lab/public" "$app/.mastra" "$app/src/mastra/public"
initdb -D "$lab/pgdata" --auth=trust --username=factory >/dev/null
bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / --bind "$lab" "$lab" \
  --bind "$lab/mastra" "$app/.mastra" --bind "$lab/public" "$app/src/mastra/public" --proc /proc --dev /dev \
    --setenv PATH "$PATH" --setenv HOME "$lab/home" --setenv APP "$app" \
    --setenv BINARY "$binary" --setenv LAB "$lab" --setenv ROOT "$root" \
    --setenv SCARLETT_PARITY_PG_PORT "$SCARLETT_PARITY_PG_PORT" --setenv SCARLETT_PARITY_DB "${SCARLETT_PARITY_DB:-scarlett_rust_parity}" \
  /bin/bash -euo pipefail -c '
    pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null || exit 1
    pg_ctl -D "$LAB/pgdata" status >/dev/null || exit 1
    server=""
    cleanup() { [[ -z $server ]] || kill -TERM -- -"$server" 2>/dev/null || true; pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true; }
    trap cleanup EXIT
    start_app() {
      local kind=$1 log="$LAB/$1.log" deadline=$((SECONDS + 60))
      if [[ $kind == original ]]; then
        setsid env -i PATH="$PATH" HOME="$LAB/home" PGHOST=127.0.0.1 PGPORT=$SCARLETT_PARITY_PG_PORT PGUSER=factory \
          DATABASE_URL=postgres://factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity} \
          SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 \
          FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
          FACTORY_STATE_SECRET=oracle-local-only PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$APP" run dev >"$log" 2>&1 &
      else
        setsid env -i PATH=/nonexistent HOME="$LAB/home" \
          DATABASE_URL=postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity} \
          SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_NATIVE_ONLY=yes \
          FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= PORT=4127 \
          "$BINARY" >"$log" 2>&1 &
      fi
      server=$!
      while (( SECONDS < deadline )); do
        curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1 && return
        kill -0 "$server" || { cat "$log" >&2; return 1; }
        sleep .2
      done
      cat "$log" >&2; return 1
    }
    stop_app() { kill -TERM -- -"$server" 2>/dev/null || true; wait "$server" 2>/dev/null || true; server=""; }
    replay() {
      while IFS= read -r line; do
        [[ -n $line ]] || continue
        name=$(jq -r .name <<<"$line"); method=$(jq -r .method <<<"$line"); path=$(jq -r .path <<<"$line")
        body=$(jq -r ".body // empty" <<<"$line")
        args=(-gsS --max-time 10 -X "$method" -D "$LAB/headers" -o "$LAB/body" -w "%{http_code}")
        while IFS= read -r -d "" header; do args+=(-H "$header"); done < <(jq -j "(.headers // {}) | to_entries[] | \"\(.key): \(.value)\\u0000\"" <<<"$line")
        if [[ -n $body ]]; then args+=(-H "content-type: application/json" --data-binary "$body"); fi
        status=$(curl "${args[@]}" "http://127.0.0.1:4127$path")
        jq -nc --arg name "$name" --argjson status "$status" --rawfile headers "$LAB/headers" --rawfile body "$LAB/body" \
          "{name:\$name,status:\$status,body:(if \$body == \"\" then null else (try (\$body|fromjson|walk(if type == \"string\" then gsub(\"[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}\";\"<uuid>\") else . end)) catch \$body) end),headers:(\$headers|split(\"\\n\")|map(sub(\"\\r$\";\"\")|capture(\"^(?<key>[^:]+): *(?<value>.*)$\")|.key|=ascii_downcase|select(.key == \"content-type\" or .key == \"vary\" or (.key|startswith(\"access-control-\"))))|from_entries)}"
      done < "$ROOT/factory-mastra-api-agent-controller-inputs.jsonl"
    }
    for kind in original native; do
      dropdb -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory --if-exists ${SCARLETT_PARITY_DB:-scarlett_rust_parity}
      createdb -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity}
      start_app "$kind"
      psql -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory -d "${SCARLETT_PARITY_DB:-scarlett_rust_parity}" -v ON_ERROR_STOP=1 -q -f "$ROOT/factory-mastra-api-owner-transfer-fixtures.sql"
      seeded=$(psql -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory -d "${SCARLETT_PARITY_DB:-scarlett_rust_parity}" -At -c "select count(*) from mastra_threads where id like \$\$owner-t-%\$\$")
      [[ $seeded == 6 ]] || { printf "owner-transfer seed produced %s rows\n" "$seeded" >&2; exit 1; }
      psql -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory -d "${SCARLETT_PARITY_DB:-scarlett_rust_parity}" -v ON_ERROR_STOP=1 -q -f "$ROOT/factory-mastra-api-owner-read-fault-fixtures.sql"
      replay >"$LAB/$kind.jsonl"
      stop_app
      psql -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory -d "${SCARLETT_PARITY_DB:-scarlett_rust_parity}" -At -c "select to_jsonb(t) from (select id, \"resourceId\", title, metadata, (\"createdAt\" is not null) as has_created_at, (\"updatedAt\" is not null) as has_updated_at from mastra_threads order by id) t" >"$LAB/$kind.threads"
    done
    diff -u <(jq -cS . "$LAB/original.jsonl") <(jq -cS . "$LAB/native.jsonl")
    uuid="[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}"; diff -u <(jq -cS . "$LAB/original.threads" | sed -E "s/$uuid/UUID/g" | sort) <(jq -cS . "$LAB/native.threads" | sed -E "s/$uuid/UUID/g" | sort)
    printf "Matched %s AgentController discovery HTTP cases against the shipped original.\n" "$(jq -s length "$LAB/original.jsonl")"
  ' bash
