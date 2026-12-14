#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
if [[ ${1:-} == --inner ]]; then
  db=postgres://factory@127.0.0.1:54339/scarlett_rust_parity
  export DATABASE_URL=$db SCARLETT_PARITY_DISPOSABLE_DB=yes
  cleanup() { pg_ctl -D "$LAB/pgdata" -m fast stop >/dev/null 2>&1 || true; }
  trap cleanup EXIT
  pg_ctl -D "$LAB/pgdata" -w -t 15 -o "-h 127.0.0.1 -p 54339 -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null
  createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
  for schema in mastra intake-integrations projects-runs; do
    psql -Xq -v ON_ERROR_STOP=1 -h 127.0.0.1 -p 54339 -U factory -d "$db" -f "$root/whole-schema-$schema.sql"
  done
  "$root/sql/factory-controller-om-overview-glm-fixtures.sh" "$db"
  "$TEST_BINARY" om_overview --ignored --test-threads=1 --nocapture | tee "$LAB/tests.log"
  grep -q -E '^test result: ok\. 2 passed; 0 failed' "$LAB/tests.log"
  exit
fi
test_binary=$(bash "$root/replay-test-binary.sh")
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- \
    /bin/bash "$root/replay-controller-om-overview.sh"
fi
lab=$(mktemp -d "${TMPDIR:-/tmp}/pg.XXXXXX")
chmod 700 "$lab"
trap 'rm -rf -- "$lab"' EXIT
mkdir -p "$lab/home" "$lab/pgsock"
initdb -D "$lab/pgdata" --auth=trust --username=factory >/dev/null
bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / --tmpfs /run --bind "$lab" "$lab" \
  --proc /proc --dev /dev --setenv PATH "$PATH" --setenv HOME "$lab/home" \
  --setenv LAB "$lab" --setenv TEST_BINARY "$test_binary" \
  /bin/bash "$root/replay-controller-om-overview.sh" --inner
