#!/usr/bin/env bash
set -euo pipefail

if [[ ${1:-} == --inner ]]; then
  cleanup() {
    pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
  mkdir -p "$LAB/pgsock" "$LAB/home" "$LAB/target"
  pg_ctl -D "$LAB/pgdata" -w -t 30 \
    -o "-h 127.0.0.1 -p 54339 -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null
  SCARLETT_PG_TEST_URL="postgres://factory@127.0.0.1:54339/postgres" \
    "$CARGO" test --locked --offline --manifest-path "$CRATE/Cargo.toml" \
    --test controller_turn_messages -- --ignored
  exit
fi

ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
CRATE=$(cd -- "$ROOT/.." && pwd -P)/mastra-pg
CARGO=$(rustup which cargo)
rustc_bin=$(rustup which rustc)
cargo_home=${CARGO_HOME:-$HOME/.cargo}
rustup_home=${RUSTUP_HOME:-$HOME/.rustup}
LAB=$(mktemp -d "${TMPDIR:-/tmp}/pg.XXXXXX")
trap 'rm -rf -- "$LAB"' EXIT
initdb -D "$LAB/pgdata" --auth=trust --username=factory >/dev/null
bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / --tmpfs /run --tmpfs /tmp \
  --bind "$LAB" "$LAB" --proc /proc --dev /dev \
  --setenv PATH "$PATH" --setenv HOME "$LAB/home" --setenv RUSTUP_HOME "$rustup_home" \
  --setenv CARGO_HOME "$cargo_home" --setenv CARGO_TARGET_DIR "$LAB/target" \
  --setenv LAB "$LAB" --setenv CARGO "$CARGO" --setenv CRATE "$CRATE" \
  --setenv RUSTC_SCOPED_INNER "" --setenv RUSTC "$rustc_bin" \
  /bin/bash "$ROOT/run-scoped-turn-lab.sh" --inner
