#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
project=e6a00000-0000-4000-8000-000000000001
windows=(
  '?from=2026-01-01&to=2026-01-08'
  '?from=2026-01-02&to=2026-01-04'
  '?from=2026-01-05T00:00:00.000Z&to=2026-01-07T00:00:00.000Z'
  '?from=2025-12-20&to=2026-01-10'
)
if [[ ${1:-} == --inner ]]; then
  db=$NATIVE_DB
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
  stop() {
    kill -TERM -- "-$server" 2>/dev/null || true
    wait "$server" 2>/dev/null || true
    server=
  }
  start() {
    local side=$1 log deadline
    log="$LAB/$side.log"
    if [[ $side == original ]]; then
      setsid env -i PATH="$PATH" HOME="$LAB/home" DATABASE_URL="$db" SCARLETT_PARITY_DISPOSABLE_DB=yes \
        MASTRA_TELEMETRY_DISABLED=1 FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
        FACTORY_STATE_SECRET=oracle-local-only PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false \
        npm --prefix "$LAB/app" run dev >"$log" 2>&1 &
    else
      setsid env -i PATH=/nonexistent HOME="$LAB/home" SCARLETT_PARITY_DISPOSABLE_DB=yes \
        DATABASE_URL="$db" SCARLETT_PARITY_NATIVE_ONLY=yes \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= PORT=4127 HOST=127.0.0.1 \
        "$BINARY" >"$log" 2>&1 &
    fi
    server=$!
    deadline=$((SECONDS + 90))
    while (( SECONDS < deadline )); do
      curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1 && return
      kill -0 "$server" 2>/dev/null || break
      sleep .2
    done
    cat "$log" >&2
    return 1
  }
  run_side() {
    local side=$1 index=0
    createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
    for file in whole-schema-mastra.sql whole-schema-work-items.sql whole-schema-projects-runs.sql \
      whole-schema-intake-integrations.sql whole-schema-boards.sql; do
      psql -Xq -h 127.0.0.1 -p 54339 -U factory -d scarlett_rust_parity -v ON_ERROR_STOP=1 -f "$root/$file" >/dev/null
    done
    psql -Xq -h 127.0.0.1 -p 54339 -U factory -d scarlett_rust_parity -v ON_ERROR_STOP=1 \
      -f "$root/sql/factory-metrics-boards-fixtures.sql" >/dev/null
    start "$side"
    for query in "${windows[@]}"; do
      index=$((index + 1))
      curl -fsS --max-time 10 "http://127.0.0.1:4127/web/factory/projects/$project/metrics$query" \
        >"$LAB/$side-$index.json"
    done
    stop
    if [[ $side == native ]] && grep -q "Native metrics" "$LAB/$side.log"; then
      printf 'The native server did not serve every metrics window itself.\n' >&2
      exit 1
    fi
    dropdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
  }
  normalize() { jq -S . "$1"; }
  run_side original
  run_side native
  index=0
  for query in "${windows[@]}"; do
    index=$((index + 1))
    if ! diff -u <(normalize "$LAB/original-$index.json") <(normalize "$LAB/native-$index.json"); then
      printf 'Metrics window %s differed from the original.\n' "$query" >&2
      exit 1
    fi
  done
  printf 'Matched %s metrics windows with custom boards, resting, terminal, undeclared and absent board phases against the original.\n' "$index"
  exit 0
fi
app=$(realpath -e -- "${1:?usage: capture-web-metrics-boards.sh <Scarlett app checkout> [native binary]}")
binary=${2:-}
if [[ -n $binary ]]; then
  binary=$(realpath -e -- "$binary")
  [[ -x $binary ]]
fi
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- \
    /bin/bash "$root/capture-web-metrics-boards.sh" "$app" ${binary:+"$binary"}
fi
native_db=$(sed -n 's/^ *DATABASE_URL=\(postgres:\/\/factory:[^ ]*\) SCARLETT_PARITY_NATIVE_ONLY=yes.*/\1/p' \
  "$root/capture-controller-om-overview-glm.sh")
[[ -n $native_db ]] || { printf 'The native database URL was not found.\n' >&2; exit 2; }
lab=$(mktemp -d "${TMPDIR:-/tmp}/pg.XXXXXX")
chmod 700 "$lab"
if [[ -z ${CAPTURE_KEEP_LAB:-} ]]; then trap 'rm -rf -- "$lab"' EXIT; fi
mkdir -p "$lab/home" "$lab/pgsock" "$lab/app"
tar -C "$app" -cf - \
  --exclude=node_modules --exclude=.beads --exclude=.cargo --exclude=target \
  --exclude=.git --exclude=.jj --exclude=.direnv --exclude=.worktrees \
  --exclude='*.log' --exclude='.env' --exclude='.env.*' \
  --exclude=__pycache__ --exclude=.pytest_cache --exclude=.DS_Store \
  . | tar -xf - -C "$lab/app"
ln -s "$app/node_modules" "$lab/app/node_modules"
initdb -D "$lab/pgdata" --auth=trust --username=factory >/dev/null
status=0
bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / --tmpfs /run --bind "$lab" "$lab" \
  --proc /proc --dev /dev --setenv PATH "$PATH" --setenv HOME "$lab/home" \
  --setenv LAB "$lab" --setenv BINARY "$binary" --setenv NATIVE_DB "$native_db" \
  /bin/bash "$root/capture-web-metrics-boards.sh" --inner || status=$?
exit "$status"
