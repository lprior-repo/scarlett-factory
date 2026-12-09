#!/usr/bin/env bash
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi

app=${1:?usage: replay-whole-schema.sh SHIPPED_APP}
app=$(realpath -e -- "$app")
parity=$(cd "$(dirname "$0")" && pwd -P)
stage=$(cd "$parity/../.." && pwd -P)
for file in "$app"/.env*; do
  [[ ! -e $file || ${file##*/} == .env.example ]] || {
    echo "Refusing runtime env file: $file" >&2
    exit 2
  }
done
for tool in bwrap initdb pg_ctl createdb psql pg_dump curl npm node; do
  command -v "$tool" >/dev/null || { echo "Missing required tool: $tool" >&2; exit 2; }
done

lab=$(mktemp -d "${TMPDIR:-/tmp}/whole-schema-replay.XXXXXX")
trap 'rm -rf "$lab"' EXIT
chmod 700 "$lab"
mkdir -p "$lab/home" "$lab/mastra"
initdb -D "$lab/pgdata" --auth=trust --username=schema_check --no-locale >"$lab/initdb.log"

bwrap --unshare-net --unshare-pid --die-with-parent --clearenv \
  --ro-bind / / --bind "$lab" "$lab" \
  --bind "$lab/mastra" "$app/.mastra" \
  --proc /proc --dev /dev --chdir "$lab" \
  --setenv PATH "$PATH" --setenv HOME "$lab/home" \
  --setenv APP "$app" --setenv LAB "$lab" --setenv STAGE "$stage" \
  /bin/bash -euo pipefail -c '
    # TCP only: a socket under a nested TMPDIR exceeds the 107-byte Unix socket path limit.
    pg_ctl -D "$LAB/pgdata" -w -t 15 -o "-h 127.0.0.1 -p 55439 -c unix_socket_directories=" -l "$LAB/pg.log" start >/dev/null || exit 1
    pg_ctl -D "$LAB/pgdata" status >/dev/null || exit 1
    server=""
    cleanup() {
      [[ -z $server ]] || kill -TERM -- -"$server" 2>/dev/null || true
      [[ -z $server ]] || wait "$server" 2>/dev/null || true
      pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
    }
    trap cleanup EXIT
    createdb -h 127.0.0.1 -p 55439 -U schema_check original
    psql -h 127.0.0.1 -p 55439 -U schema_check -d original -Xq -v ON_ERROR_STOP=1 \
      -c "DROP SCHEMA public CASCADE; CREATE SCHEMA public"
    createdb -h 127.0.0.1 -p 55439 -U schema_check fresh
    env -i PATH="$PATH" HOME="$HOME" PGHOST=127.0.0.1 PGPORT=55439 PGUSER=schema_check \
      DATABASE_URL=postgres://schema_check@127.0.0.1:55439/original \
      SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 \
      FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
      FACTORY_STATE_SECRET=oracle-local-only PORT=4127 HOST=127.0.0.1 \
      setsid env MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$APP" run dev >"$LAB/app.log" 2>&1 &
    server=$!
    deadline=$((SECONDS + 120))
    until curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1; do
      kill -0 "$server" || { cat "$LAB/app.log" >&2; exit 1; }
      (( SECONDS < deadline )) || { echo "Original app did not become ready within 120 seconds" >&2; cat "$LAB/app.log" >&2; exit 1; }
      sleep .2
    done
    # Health answers before background migrations finish: wait until relations, columns and
    # constraints in public stay unchanged for five seconds.
    previous=""
    stable=0
    while (( stable < 10 )); do
      count=$(psql -h 127.0.0.1 -p 55439 -U schema_check -d original -XAtq -c "
        SELECT (SELECT count(*) FROM pg_class WHERE relnamespace = '\''public'\''::regnamespace)
          || '\'':'\'' || (SELECT count(*) FROM pg_attribute a JOIN pg_class c ON c.oid = a.attrelid
            WHERE c.relnamespace = '\''public'\''::regnamespace AND a.attnum > 0 AND NOT a.attisdropped)
          || '\'':'\'' || (SELECT count(*) FROM pg_constraint WHERE connamespace = '\''public'\''::regnamespace)")
      if [[ $count == "$previous" ]]; then ((stable += 1)); else stable=0; fi
      previous=$count
      sleep .5
    done
    pg_dump -h 127.0.0.1 -p 55439 -U schema_check -d original --schema-only \
      --no-owner --no-privileges --no-comments >"$LAB/original-schema.sql"
    psql -h 127.0.0.1 -p 55439 -U schema_check -d fresh -Xq -v ON_ERROR_STOP=1 \
      -c "DROP SCHEMA public CASCADE; CREATE SCHEMA public"
    psql -h 127.0.0.1 -p 55439 -U schema_check -d fresh -Xq -v ON_ERROR_STOP=1 \
      -f <(. "$STAGE/rust/parity/sql/whole-schema.sh"; whole_schema_sql)
    pg_dump -h 127.0.0.1 -p 55439 -U schema_check -d fresh --schema-only \
      --no-owner --no-privileges --no-comments >"$LAB/fresh-schema.sql"
    sed -E "/^\\\\(un)?restrict [^[:space:]]+$/d" "$LAB/original-schema.sql" >"$LAB/original-normalized.sql"
    sed -E "/^\\\\(un)?restrict [^[:space:]]+$/d" "$LAB/fresh-schema.sql" >"$LAB/fresh-normalized.sql"
    if diff -u "$LAB/original-normalized.sql" "$LAB/fresh-normalized.sql"; then
      printf "Full public schema diff: clean (tables, constraints, indexes, function, trigger).\n"
    else
      printf "Full public schema diff: FAILED.\n" >&2
      exit 1
    fi
  '
