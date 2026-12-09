#!/usr/bin/env bash
set -euo pipefail

root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
tcp_db=postgres://factory@127.0.0.1:54339/scarlett_rust_parity

if [[ ${1:-} == --inner ]]; then
  server=
  cleanup() {
    if [[ -n $server ]]; then
      kill -TERM -- "-$server" 2>/dev/null || true
      wait "$server" 2>/dev/null || true
    fi
  }
  trap cleanup EXIT
  pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p 54339 -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null
  createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
  log="$LAB/original.log"
  setsid env -i PATH="$PATH" HOME="$HOME" DATABASE_URL="$tcp_db" SCARLETT_PARITY_DISPOSABLE_DB=yes \
    MASTRA_TELEMETRY_DISABLED=1 FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
    FACTORY_STATE_SECRET=oracle-local-only PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false \
    npm --prefix "$APP" run dev >"$log" 2>&1 &
  server=$!
  deadline=$((SECONDS + 90))
  until curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1; do
    kill -0 "$server" 2>/dev/null || break
    (( SECONDS < deadline )) || break
    sleep .2
  done
  curl -fsS --max-time 2 http://127.0.0.1:4127/health >/dev/null || { cat "$log" >&2; exit 1; }
  psql -XqAt -v ON_ERROR_STOP=1 "$tcp_db" <<'SQL'
INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt","createdAtZ","updatedAtZ")
VALUES ('owner-glm-foreign','owner-glm-foreign-resource','Foreign synthetic','{"ownerId":"someone-else"}',now() - interval '1 day',now() - interval '1 day',now() - interval '1 day',now() - interval '1 day');
INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt","createdAtZ","updatedAtZ")
VALUES ('owner-glm-ownerless','local','Ownerless synthetic','{"customTag":"kept"}',now() - interval '1 day',now() - interval '1 day',now() - interval '1 day',now() - interval '1 day');
INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt","createdAtZ","updatedAtZ")
VALUES ('owner-glm-unstarted-thread','owner-glm-unstarted','Unstarted session thread','{"ownerId":"mastra-code"}',now() - interval '1 day',now() - interval '1 day',now() - interval '1 day',now() - interval '1 day');
SQL
  node "$root/capture-controller-thread-owner-glm.mjs" >"$LAB/http.json" || { cat "$log" >&2; exit 1; }
  psql -XqAt -v ON_ERROR_STOP=1 "$tcp_db" >"$LAB/rows.json" <<'SQL'
SELECT COALESCE(json_agg(json_build_object(
  'id', id, 'resourceId', "resourceId", 'title', title, 'metadata', metadata,
  'updatedAtTouched', "updatedAtZ" > now() - interval '1 minute') ORDER BY id), '[]'::json)
FROM mastra_threads WHERE id LIKE 'owner-glm-%';
SQL
  jq --slurpfile rows "$LAB/rows.json" \
    '{requests:[.[]|select(.name|startswith("create_")|not)], threads:$rows[0]}' "$LAB/http.json" >"$LAB/original.json"
  exit
fi

app=$(realpath -e -- "${1:?usage: capture-controller-thread-owner-glm.sh SHIPPED_FACTORY_APP}")
for file in "$app"/.env*; do
  [[ ! -e $file || ${file##*/} == .env.example ]] || { printf 'Refusing runtime env file: %s\n' "$file" >&2; exit 2; }
done
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- \
    /bin/bash "$root/capture-controller-thread-owner-glm.sh" "$app"
fi
for tool in bwrap initdb pg_ctl createdb psql curl jq npm node; do
  command -v "$tool" >/dev/null || { printf 'Missing required tool: %s\n' "$tool" >&2; exit 2; }
done
lab=$(mktemp -d "${TMPDIR:-/tmp}/pg.XXXXXX")
chmod 700 "$lab"
stop() {
  rm -rf -- "$lab"
}
trap stop EXIT
mkdir -p "$lab/home" "$lab/pgsock" "$lab/app"
tar --exclude=./node_modules --exclude=./.mastra --exclude=./.git --exclude=./.beads --exclude=./tmp \
  -cf - -C "$app" . | tar -xf - -C "$lab/app"
ln -s "$app/node_modules" "$lab/app/node_modules"
initdb -D "$lab/pgdata" --auth=trust --username=factory >/dev/null
bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / --tmpfs /run --bind "$lab" "$lab" \
  --proc /proc --dev /dev --setenv PATH "$PATH" --setenv HOME "$lab/home" --setenv APP "$lab/app" \
  --setenv LAB "$lab" --setenv ROOT "$root" \
  /bin/bash "$root/capture-controller-thread-owner-glm.sh" --inner
cat "$lab/original.json"
