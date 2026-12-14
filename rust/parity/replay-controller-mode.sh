#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
if [[ -n ${UNITS_TEST:-} ]]; then
  exec "$UNITS_TEST" captured_mode_routes_match_recorded_receipts --ignored --test-threads=1 --nocapture
fi
if [[ ${1:-} == --inner ]]; then
  db=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity
  cleanup() { pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true; }
  trap cleanup EXIT
  pg_ctl -D "$LAB/pgdata" -w -t 15 -o "-h 127.0.0.1 -p 54339 -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null
  createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
  DATABASE_URL=$db SCARLETT_PARITY_DISPOSABLE_DB=yes \
    "$TEST_BINARY" captured_mode_routes_match_recorded_receipts --ignored --test-threads=1 --nocapture \
    | tee "$LAB/tests.log"
  grep -q -E '^test result: ok\. 1 passed; 0 failed' "$LAB/tests.log"
  exit
fi
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
test_binary=$("$root/replay-test-binary.sh")
: "${TMPDIR:?TMPDIR must name disk-backed scratch}"
lab=$(mktemp -d "$TMPDIR/mode.XXXXXX")
chmod 700 "$lab"
trap 'rm -rf -- "$lab"' EXIT
mkdir -p "$lab/home" "$lab/pgsock"
initdb -D "$lab/pgdata" --auth=trust --username=factory >/dev/null
bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / --tmpfs /run --bind "$lab" "$lab" \
  --proc /proc --dev /dev --setenv PATH "$PATH" --setenv HOME "$lab/home" --setenv LAB "$lab" \
  --setenv TEST_BINARY "$test_binary" \
  /bin/bash "$root/replay-controller-mode.sh" --inner
