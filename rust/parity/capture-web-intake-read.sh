#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
native_password=$(sed -n 's/.*strip_prefix("postgres:\/\/factory:\([^"]*\)@127.0.0.1:").*/\1/p' "$root/../app/src/main.rs")
[[ -n $native_password ]]
if [[ ${1:-} == --inner ]]; then
  db="postgres://factory@localhost/scarlett_rust_parity?host=$LAB/pgsock"
  native_db="postgres://factory:$native_password@127.0.0.1:54339/scarlett_rust_parity"
  python3 - "$LAB/pgsock" <<'PY' &
import socket, socketserver, sys
class Forward(socketserver.BaseRequestHandler):
    def handle(self):
        upstream = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        upstream.connect(sys.argv[1] + "/.s.PGSQL.5432")
        def pump(source, target):
            while True:
                data = source.recv(65536)
                if not data:
                    break
                target.sendall(data)
        import threading
        threading.Thread(target=pump, args=(self.request, upstream), daemon=True).start()
        pump(upstream, self.request)
class Server(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True
Server(("127.0.0.1", 54339), Forward).serve_forever()
PY
  server=
  cleanup() {
    if [[ -n $server ]]; then
      kill -TERM -- "-$server" 2>/dev/null || true
      wait "$server" 2>/dev/null || true
    fi
  }
  trap cleanup EXIT
  createdb -h "$LAB/pgsock" -U factory scarlett_rust_parity
  python3 "$root/intake-read-provider-standin.py" "$LAB/leaf.pem" "$LAB/leaf-key.pem" "$LAB/standin.log" 2>"$LAB/standin.err" &
  standin=$!
  for _ in $(seq 200); do
    curl -s --max-time 1 -o /dev/null --cacert "$LAB/ca.pem" https://api.github.com/probe && break
    kill -0 "$standin" 2>/dev/null || { cat "$LAB/standin.err" >&2; exit 1; }
    sleep .2
  done
  start() {
    local kind=$1 log deadline
    log="$LAB/$kind.log"
    if [[ $kind == original ]]; then
      setsid env -i PATH="$PATH" HOME="$LAB/home" DATABASE_URL="$db" SCARLETT_PARITY_DISPOSABLE_DB=yes \
        GITHUB_ACCESS_TOKEN=offline-oracle-token GITLAB_ACCESS_TOKEN=offline-gitlab-token GITLAB_BASE_URL=http://127.0.0.1:4128 \
        NODE_EXTRA_CA_CERTS="$LAB/ca.pem" \
        MASTRA_TELEMETRY_DISABLED=1 FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
        MASTRACODE_GITHUB_RECONCILE_ENABLED=false \
        FACTORY_STATE_SECRET=oracle-local-only PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false \
        npm --prefix "$APP" run dev >"$log" 2>&1 &
    else
      setsid env -i PATH=/nonexistent HOME="$LAB/home" SCARLETT_PARITY_DISPOSABLE_DB=yes \
        DATABASE_URL="$native_db" SCARLETT_PARITY_NATIVE_ONLY=yes SCARLETT_PARITY_GITHUB_CA_FILE="$LAB/ca.pem" \
        GITHUB_ACCESS_TOKEN=offline-oracle-token GITLAB_ACCESS_TOKEN=offline-gitlab-token GITLAB_BASE_URL=http://127.0.0.1:4128 \
        SCARLETT_PARITY_SOURCE_CONTROL=github,gitlab \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= PORT=4127 \
        "$BINARY" >"$log" 2>&1 &
    fi
    server=$!
    deadline=$((SECONDS + 55))
    while (( SECONDS < deadline )); do
      curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1 && return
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
  dump_rows() {
    psql -XqAt -v ON_ERROR_STOP=1 "$db" <<'SQL'
SELECT jsonb_build_object(
  'installations', (SELECT COALESCE(jsonb_agg(to_jsonb(i) - 'created_at' ORDER BY i.id), '[]'::jsonb) FROM source_control_installations i),
  'repositories', (SELECT COALESCE(jsonb_agg(to_jsonb(r) - 'created_at' - 'updated_at' ORDER BY r.id), '[]'::jsonb) FROM source_control_repositories r),
  'connections', (SELECT COALESCE(jsonb_agg(to_jsonb(c) - 'created_at' ORDER BY c.id), '[]'::jsonb) FROM factory_project_source_control_connections c),
  'projectRepositories', (SELECT COALESCE(jsonb_agg(to_jsonb(p) - 'created_at' - 'updated_at' ORDER BY p.id), '[]'::jsonb) FROM factory_project_repositories p),
  'orgSettings', (SELECT COALESCE(jsonb_agg(to_jsonb(s) - 'id' - 'created_at' - 'updated_at' ORDER BY s.org_id), '[]'::jsonb) FROM intake_org_settings s),
  'subscriptions', (SELECT COALESCE(jsonb_agg(to_jsonb(b) - 'id' - 'created_at' - 'updated_at' ORDER BY b.org_id, b.integration_id, b.source_id, b.factory_project_id), '[]'::jsonb) FROM intake_source_subscriptions b),
  'migrations', (SELECT COALESCE(jsonb_agg(m.name ORDER BY m.name), '[]'::jsonb) FROM intake_data_migrations m),
  'audit', (SELECT count(*) FROM audit_events));
SQL
  }
  set_config() {
    psql -Xq -v ON_ERROR_STOP=1 "$db" -c "UPDATE intake_org_settings SET config = '$1'::jsonb WHERE org_id = 'local'"
  }
  run() {
    local kind=$1
    start "$kind"
    dump_rows >"$LAB/$kind-before.json"
    : >"$LAB/standin.log"
    STAGE=github node "$root/capture-web-intake-read.mjs" >"$LAB/$kind-github.json" 2>"$LAB/$kind.mjs.err" || { cat "$LAB/$kind.mjs.err" >&2; return 1; }
    sort "$LAB/standin.log" >"$LAB/$kind-github.reads"
    stop
    dump_rows >"$LAB/$kind-after.json"
    diff -u "$LAB/$kind-before.json" "$LAB/$kind-after.json" >"$LAB/$kind-github-writes.diff" || { cat "$LAB/$kind-github-writes.diff" >&2; return 1; }
    set_config "$CONFIG_BOTH"
    start "$kind"
    dump_rows >"$LAB/$kind-before.json"
    : >"$LAB/standin.log"
    STAGE=both node "$root/capture-web-intake-read.mjs" >"$LAB/$kind-both.json" 2>"$LAB/$kind.mjs.err" || { cat "$LAB/$kind.mjs.err" >&2; return 1; }
    sort "$LAB/standin.log" >"$LAB/$kind-both.reads"
    stop
    dump_rows >"$LAB/$kind-after.json"
    diff -u "$LAB/$kind-before.json" "$LAB/$kind-after.json" >"$LAB/$kind-both-writes.diff" || { cat "$LAB/$kind-both-writes.diff" >&2; return 1; }
    set_config "$CONFIG_OFF"
    start "$kind"
    dump_rows >"$LAB/$kind-before.json"
    : >"$LAB/standin.log"
    STAGE=off node "$root/capture-web-intake-read.mjs" >"$LAB/$kind-off.json" 2>"$LAB/$kind.mjs.err" || { cat "$LAB/$kind.mjs.err" >&2; return 1; }
    sort "$LAB/standin.log" >"$LAB/$kind-off.reads"
    stop
    dump_rows >"$LAB/$kind-after.json"
    diff -u "$LAB/$kind-before.json" "$LAB/$kind-after.json" >"$LAB/$kind-off-writes.diff" || { cat "$LAB/$kind-off-writes.diff" >&2; return 1; }
    set_config "$CONFIG_MISSING"
    start "$kind"
    dump_rows >"$LAB/$kind-before.json"
    : >"$LAB/standin.log"
    STAGE=failing node "$root/capture-web-intake-read.mjs" >"$LAB/$kind-failing.json" 2>"$LAB/$kind.mjs.err" || { cat "$LAB/$kind.mjs.err" >&2; return 1; }
    sort "$LAB/standin.log" >"$LAB/$kind-failing.reads"
    stop
    dump_rows >"$LAB/$kind-after.json"
    diff -u "$LAB/$kind-before.json" "$LAB/$kind-after.json" >"$LAB/$kind-failing-writes.diff" || { cat "$LAB/$kind-failing-writes.diff" >&2; return 1; }
    set_config "$CONFIG_FAILING"
    start "$kind"
    dump_rows >"$LAB/$kind-before.json"
    : >"$LAB/standin.log"
    STAGE=failing2 node "$root/capture-web-intake-read.mjs" >"$LAB/$kind-failing2.json" 2>"$LAB/$kind.mjs.err" || { cat "$LAB/$kind.mjs.err" >&2; return 1; }
    sort "$LAB/standin.log" >"$LAB/$kind-failing2.reads"
    stop
    dump_rows >"$LAB/$kind-after.json"
    diff -u "$LAB/$kind-before.json" "$LAB/$kind-after.json" >"$LAB/$kind-failing2-writes.diff" || { cat "$LAB/$kind-failing2-writes.diff" >&2; return 1; }
    set_config "$CONFIG_GITHUB"
  }
  CONFIG_GITHUB='{"github":{"enabled":true,"sourceIds":["f3000000-0000-4000-8000-000000000001","f3000000-0000-4000-8000-000000000002","f3000000-0000-4000-8000-000000000003","f3000000-0000-4000-8000-000000000005","f3000000-0000-4000-8000-000000000009"]}}'
  CONFIG_BOTH='{"github":{"enabled":true,"sourceIds":["f3000000-0000-4000-8000-000000000001","f3000000-0000-4000-8000-000000000002","f3000000-0000-4000-8000-000000000004"]},"gitlab":{"enabled":true,"sourceIds":["gitlab-project:eyJ2ZXJzaW9uIjoyLCJob3N0IjoiMTI3LjAuMC4xOjQxMjgiLCJwcm9qZWN0SWQiOiI5OTAyIn0","gitlab-project:eyJ2ZXJzaW9uIjoyLCJob3N0IjoiMTI3LjAuMC4xOjQxMjgiLCJwcm9qZWN0SWQiOiI5OTAxIn0","gitlab-project:eyJ2ZXJzaW9uIjoyLCJob3N0IjoiMTI3LjAuMC4xOjQxMjgiLCJwcm9qZWN0SWQiOiI5OTk5In0","not-a-gitlab-source"]}}'
  CONFIG_FAILING='{"github":{"enabled":true,"sourceIds":["f3000000-0000-4000-8000-000000000008","f3000000-0000-4000-8000-000000000002"]}}'
  CONFIG_MISSING='{"github":{"enabled":true,"sourceIds":["f3000000-0000-4000-8000-000000000007","f3000000-0000-4000-8000-000000000001"]}}'
  CONFIG_OFF='{"github":{"enabled":false,"sourceIds":["f3000000-0000-4000-8000-000000000001"]},"gitlab":{"enabled":true,"sourceIds":null}}'
  start original
  stop
  "$root/sql/factory-web-intake-read-fixtures.sh" "$db"
  pg_dump -h "$LAB/pgsock" -U factory -Fc -f "$LAB/baseline.dump" scarlett_rust_parity
  run original
  for stage in github both off failing failing2; do
    jq -s --rawfile reads "$LAB/original-$stage.reads" '{requests:.[0], upstreamReads:($reads | split("\n") | map(select(length > 0)))}' \
      "$LAB/original-$stage.json" >"$LAB/original-$stage.pin"
  done
  jq -n --slurpfile github "$LAB/original-github.pin" --slurpfile both "$LAB/original-both.pin" --slurpfile off "$LAB/original-off.pin" \
    --slurpfile failing "$LAB/original-failing.pin" --slurpfile failing2 "$LAB/original-failing2.pin" \
    '{github:$github[0], both:$both[0], off:$off[0], failing:$failing[0], failing2:$failing2[0]}' >"$LAB/original.json"
  if [[ -n $BINARY ]]; then
    dropdb -h "$LAB/pgsock" -U factory scarlett_rust_parity
    createdb -h "$LAB/pgsock" -U factory scarlett_rust_parity
  for _ in $(seq 200); do
    curl -s --max-time 1 -o /dev/null --cacert "$LAB/ca.pem" https://api.github.com/probe && break
    kill -0 "$standin" 2>/dev/null || { cat "$LAB/standin.err" >&2; exit 1; }
    sleep .2
  done
    pg_restore -h "$LAB/pgsock" -U factory --no-owner --no-privileges -d scarlett_rust_parity "$LAB/baseline.dump"
    run native
    for stage in github both off failing failing2; do
      jq -s --rawfile reads "$LAB/native-$stage.reads" '{requests:.[0], upstreamReads:($reads | split("\n") | map(select(length > 0)))}' \
        "$LAB/native-$stage.json" >"$LAB/native-$stage.pin"
      diff -u "$LAB/original-$stage.pin" "$LAB/native-$stage.pin"
    done
    printf "Matched %s web intake read cases against the original.\n" \
      "$(jq -s 'map(length) | add' "$LAB/native-github.json" "$LAB/native-both.json" "$LAB/native-off.json" "$LAB/native-failing.json" "$LAB/native-failing2.json")"
  fi
  exit
fi
app=$(realpath -e -- "${1:?usage: capture-web-intake-read.sh <Scarlett app checkout> [native binary]}")
binary=${2:-}
if [[ -n $binary ]]; then
  binary=$(realpath -e -- "$binary")
  [[ -x $binary ]]
fi
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- \
    /bin/bash "$root/capture-web-intake-read.sh" "$app" ${binary:+"$binary"}
fi
lab=$(mktemp -d "${TMPDIR:-/tmp}/pg.XXXXXX")
chmod 700 "$lab"
mkdir -p "$lab/home" "$lab/pgsock" "$lab/app" "$lab/mastra"
tar -C "$app" -cf - \
  --exclude=node_modules --exclude=.beads --exclude=.cargo --exclude=target \
  --exclude=.git --exclude=.jj --exclude=.direnv --exclude=.worktrees \
  --exclude='*.log' --exclude='.env' --exclude='.env.*' \
  --exclude=__pycache__ --exclude=.pytest_cache --exclude=.DS_Store \
  . | tar -xf - -C "$lab/app"
ln -s "$app/node_modules" "$lab/app/node_modules"
initdb -D "$lab/pgdata" --auth=trust --username=factory >/dev/null
openssl req -x509 -newkey rsa:2048 -nodes -keyout "$lab/ca-key.pem" -out "$lab/ca.pem" -days 2 \
  -subj /CN=intake-read-lab-ca -addext 'basicConstraints=critical,CA:TRUE' 2>/dev/null
openssl req -newkey rsa:2048 -nodes -keyout "$lab/leaf-key.pem" -out "$lab/leaf.csr" -subj /CN=api.github.com 2>/dev/null
printf 'subjectAltName=DNS:api.github.com\nbasicConstraints=CA:FALSE\n' >"$lab/leaf.ext"
openssl x509 -req -in "$lab/leaf.csr" -CA "$lab/ca.pem" -CAkey "$lab/ca-key.pem" -CAcreateserial -out "$lab/leaf.pem" -days 2 -extfile "$lab/leaf.ext" 2>/dev/null
printf '127.0.0.1 localhost\n127.0.0.1 api.github.com\n' >"$lab/hosts"
printf 'hosts: files dns\n' >"$lab/nsswitch.conf"
# PostgreSQL: host user, own network namespace, unix socket only.
bwrap --unshare-net --die-with-parent --ro-bind / / --bind "$lab" "$lab" --dev /dev --proc /proc -- \
  postgres -D "$lab/pgdata" -k "$lab/pgsock" -c listen_addresses= >"$lab/pg.log" 2>&1 &
PG=$!
pg_stop() { kill -INT "$PG" 2>/dev/null || true; wait "$PG" 2>/dev/null || true; }
trap 'pg_stop; [[ -n ${KEEP_LAB:-} ]] || rm -rf -- "$lab"; [[ -z ${KEEP_LAB:-} ]] || echo "LAB=$lab" >${KEEP_LAB}' EXIT
ready=0
for _ in $(seq 100); do
  if psql -h "$lab/pgsock" -U factory -d postgres -Atqc 'select 1' >/dev/null 2>&1; then ready=1; break; fi
  sleep .2
done
(( ready )) || { cat "$lab/pg.log" >&2; exit 1; }
# App lab: uid 0 in its own user and network namespace so the stand-ins can bind 443 and 4128.
bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --uid 0 --gid 0 --cap-add ALL \
  --ro-bind / / --bind "$lab" "$lab" --bind "$lab/mastra" "$lab/app/.mastra" --proc /proc --dev /dev \
  --ro-bind "$lab/hosts" /etc/hosts --ro-bind "$lab/nsswitch.conf" /etc/nsswitch.conf \
  --setenv PATH "$PATH" --setenv HOME "$lab/home" --setenv APP "$lab/app" \
  --setenv LAB "$lab" --setenv BINARY "$binary" \
  /bin/bash "$root/capture-web-intake-read.sh" --inner
cp "$lab/original.json" "$root/web-intake-read-original.json"
