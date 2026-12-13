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
  ready() {
    local deadline=$((SECONDS + 150))
    while (( SECONDS < deadline )); do
      curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1 && return
      kill -0 "$server" 2>/dev/null || break
      sleep .2
    done
    cat "$log" >&2
    return 1
  }
  log="$LAB/original.log"
  setsid env -i PATH="$PATH" HOME="$HOME" DATABASE_URL="$db" SCARLETT_PARITY_DISPOSABLE_DB=yes \
    MASTRA_TELEMETRY_DISABLED=1 FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
    FACTORY_STATE_SECRET=oracle-local-only PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false \
    npm --prefix "$APP" run dev >"$log" 2>&1 &
  server=$!
  ready
  psql -XqAt -v ON_ERROR_STOP=1 "$db" <<'SQL'
INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt")
VALUES ('steer-cold-thread','local','Cold steer synthetic','{}',now(),now()),
       ('steer-foreign-thread','steer-foreign-res','Foreign steer synthetic','{}',now(),now())
ON CONFLICT (id) DO NOTHING;
SQL
  jq -sc '
    {name:"create",path:"/api/agent-controller/code/sessions",body:{sessionId:"steer-live",resourceId:"local"},origin:true,contentType:true},
    (.[] | if .name=="steer_oversize_413" then .body=("x" * 5242880) else . end)
  ' "$root/capture-controller-steer.jsonl" >"$LAB/cases"
  jq -c '
    {name,method:"POST",path:(.path + if .query then "?" + .query else "" end),response:"body",
     headers:((if .origin then {origin:"http://127.0.0.1:4127"} else {} end) +
              (if .contentType then {"content-type":"application/json"} else {} end))} +
    (if has("body") then {body} else {} end)
  ' "$LAB/cases" >"$LAB/requests"
  if ! bash "$root/capture-controller-http.sh" "$LAB/requests" >"$LAB/http.json"; then
    cat "$LAB/original.log" >&2
    exit 1
  fi
  jq -e --slurpfile cases "$LAB/cases" '
    if .[0].status != 200 or (.[0].body.resourceId|type) != "string" or length != ($cases|length)
    then error("controller session creation or capture failed") else . end |
    . as $rows | {requests:[range(1;length) as $i |
      $cases[$i] + {status:$rows[$i].status,response:$rows[$i].body} |
      if has("live") then .live = $rows[0].body.resourceId else . end
    ]}' "$LAB/http.json"
  exit
fi

app=$(realpath -e -- "${1:?usage: capture-controller-steer.sh SHIPPED_FACTORY_APP}")
for file in "$app"/.env*; do
  [[ ! -e $file || ${file##*/} == .env.example ]] || { printf 'Refusing runtime env file: %s\n' "$file" >&2; exit 2; }
done
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "$root/capture-controller-steer.sh" "$app"
fi
lab=$(mktemp -d "${TMPDIR:-/tmp}/pg.XXXXXX")
trap 'rm -rf -- "$lab"' EXIT
mkdir -p "$lab/home" "$lab/pgsock" "$lab/app"
tar --exclude=./node_modules --exclude=./.mastra --exclude=./.git --exclude=./.beads --exclude=./tmp \
  -cf - -C "$app" . | tar -xf - -C "$lab/app"
ln -s "$app/node_modules" "$lab/app/node_modules"
initdb -D "$lab/pgdata" --auth=trust --username=factory >/dev/null
bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / --tmpfs /run --bind "$lab" "$lab" \
  --proc /proc --dev /dev --setenv PATH "$PATH" --setenv HOME "$lab/home" --setenv APP "$lab/app" \
  --setenv LAB "$lab" \
  /bin/bash "$root/capture-controller-steer.sh" --inner
