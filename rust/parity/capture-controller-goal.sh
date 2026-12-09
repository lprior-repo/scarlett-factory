#!/usr/bin/env bash
set -euo pipefail

root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
if [[ ${1:-} == --inner ]]; then
  db=postgres://factory@127.0.0.1:54339/scarlett_rust_parity
  server=
  cleanup() {
    if [[ -n $server ]]; then
      kill "$server" 2>/dev/null || true
      wait "$server" 2>/dev/null || true
    fi
    pg_ctl -D "$LAB/pgdata" -m fast -w -t 10 stop >/dev/null 2>&1 || true
  }
  trap cleanup EXIT

  pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p 54339 -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null
  createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity

  ready() {
    for i in $(seq 1 60); do
      if curl -sf http://127.0.0.1:4127/api/agent-controller > /dev/null 2>&1; then
        return 0
      fi
      sleep 1
    done
    echo "Original server did not become ready" >&2
    return 1
  }

  log="$LAB/original.log"
  setsid env -i PATH="$PATH" HOME="$HOME" DATABASE_URL="$db" SCARLETT_PARITY_DISPOSABLE_DB=yes \
    MASTRA_TELEMETRY_DISABLED=1 FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
    FACTORY_STATE_SECRET=oracle-local-only PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false \
    npm --prefix "$APP" run dev >"$log" 2>&1 &
  server=$!
  ready

  if ! SCARLETT_SSE_LAB_PID=$server node "$root/capture-controller-goal.mjs" >"$LAB/http.json"; then
    echo "Capture failed" >&2
    exit 1
  fi
  cat "$LAB/http.json"
  exit
fi

app=$(realpath -e -- "${1:?usage: capture-controller-goal.sh SHIPPED_FACTORY_APP}")
for file in "$app"/.env*; do
  [[ ! -e $file || ${file##*/} == .env.example ]] || { printf 'Refusing runtime env file: %s\n' "$file" >&2; exit 2; }
done
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "$root/capture-controller-goal.sh" "$app"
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
  /bin/bash "$root/capture-controller-goal.sh" --inner
