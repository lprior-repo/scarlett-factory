#!/usr/bin/env bash
set -euo pipefail

app=$(realpath -e -- "${1:?usage: $0 PINNED_FACTORY_APP}")
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
for tool in bwrap initdb pg_ctl createdb curl jq npm node; do
  command -v "$tool" >/dev/null || { printf 'Missing required tool: %s\n' "$tool" >&2; exit 2; }
done
for file in "$app"/.env*; do
  [[ ! -e $file || ${file##*/} == .env.example ]] || { printf 'Refusing runtime env file\n' >&2; exit 2; }
done
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" \
    run -- /bin/bash "${BASH_SOURCE[0]}" "$app"
fi
lab=$(mktemp -d "${TMPDIR:-/tmp}/pg.XXXXXX")
chmod 700 "$lab"
trap 'rm -rf -- "$lab"' EXIT
mkdir -p "$lab/home" "$lab/pgsock" "$lab/mastra" "$lab/app/.mastra"
for item in package.json package-lock.json pnpm-workspace.yaml tsconfig.json vendor node_modules; do
  [[ ! -e $app/$item ]] || ln -s "$app/$item" "$lab/app/$item"
done
cp -a "$app/src" "$lab/app/src"
initdb -D "$lab/pgdata" --auth=trust --username=factory >/dev/null
bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / --bind "$lab" "$lab" \
  --bind "$root" "$root" --bind "$lab/mastra" "$lab/app/.mastra" --proc /proc --dev /dev \
  --setenv PATH "$PATH" --setenv APP "$lab/app" --setenv ROOT "$root" --setenv LAB "$lab" \
  /usr/bin/bash -euo pipefail -c '
    pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p 54339 -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null
    server=""
    cleanup() {
      [[ -z $server ]] || kill -TERM -- -"$server" 2>/dev/null || true
      pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
    }
    trap cleanup EXIT
    createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
    setsid env -i PATH="$PATH" HOME="$LAB/home" PGHOST=127.0.0.1 PGPORT=54339 PGUSER=factory \
      DATABASE_URL=postgres://factory@127.0.0.1:54339/scarlett_rust_parity \
      SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 \
      FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
      FACTORY_STATE_SECRET=oracle-local-only PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false \
      npm --prefix "$APP" run dev >"$LAB/original.log" 2>&1 &
    server=$!
    deadline=$((SECONDS + 60))
    while (( SECONDS < deadline )); do
      if curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1; then break; fi
      kill -0 "$server" || { cat "$LAB/original.log" >&2; exit 1; }
      sleep .2
    done
    curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null || { cat "$LAB/original.log" >&2; exit 1; }
    node "$ROOT/capture-controller-live-model-original.mjs" >"$ROOT/factory-controller-live-model-original.jsonl"
    kill -TERM -- -"$server" 2>/dev/null || true
    wait "$server" 2>/dev/null || true
    server=""
    printf "Captured %s original HTTP cases in a network-isolated synthetic lab.\n" "$(jq -s length "$ROOT/factory-controller-live-model-original.jsonl")"
  ' bash
