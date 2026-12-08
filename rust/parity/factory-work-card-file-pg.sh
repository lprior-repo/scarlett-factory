#!/usr/bin/env bash
# Private PostgreSQL proof for file_work_card (parity factory-work-item-create-pg.rs): one
# transaction over the Work card, its issue source and board row, on the shipped schema.
# A disposable cluster is initialised, started on a private Unix socket only (no TCP, never
# port 54339, never the live service), and the dev bin test runs against the shipped schema.
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
CRATE="$ROOT/app"
CARGO_HOME_DIR=${CARGO_HOME:-$HOME/.cargo}
# Rustup default toolchain, called directly: the ~/.cargo/bin shims re-enter a systemd scope.
CARGO_REAL=${CARGO_REAL:-$HOME/.rustup/toolchains/1.97.1-x86_64-unknown-linux-gnu/bin/cargo}

if [[ ${1:-} == --inner ]]; then
  LAB=$2
  initdb -D "$LAB/pgdata" --auth=trust --username=factory >/dev/null
  pg_ctl -D "$LAB/pgdata" -w -t 20 -l "$LAB/pg.log" \
    -o "-c listen_addresses= -k $LAB/pgsock -c fsync=off" start >/dev/null
  trap 'pg_ctl -D "$LAB/pgdata" -w -m fast stop >/dev/null 2>&1 || true' EXIT
  createdb -h "$LAB/pgsock" -U factory workcard
  cd "$CRATE"
  # The global config sets rustc-wrapper to rustc-scoped, which re-enters systemd-run and
  # would escape the namespace. Override it on the command line.
  env -u RUSTC_WRAPPER -u RUSTC RUSTC="${CARGO_REAL%/cargo}/rustc" \
    SCARLETT_PG_WORK_CARD_DISPOSABLE=yes \
    SCARLETT_PG_WORK_CARD_TEST_URL="postgres://factory@localhost/workcard?host=$LAB/pgsock" \
    "$CARGO_REAL" --config 'build.rustc-wrapper=""' test --offline --bin dev \
    file_work_card_is_one_transaction_on_the_shipped_schema -- --ignored --nocapture
  exit
fi

for tool in bwrap initdb pg_ctl createdb; do
  command -v "$tool" >/dev/null || { printf 'Missing required tool: %s\n' "$tool" >&2; exit 2; }
done
[[ -x $CARGO_REAL ]] || { printf 'Missing cargo: %s\n' "$CARGO_REAL" >&2; exit 2; }

LAB=$(mktemp -d "${TMPDIR:-/tmp}/factory-work-card-file-pg.XXXXXX")
chmod 700 "$LAB"
mkdir -p "$LAB/pgsock"

bwrap --unshare-net --unshare-pid --die-with-parent \
  --ro-bind / / --proc /proc --dev /dev \
  --bind "$LAB" "$LAB" --bind "$CRATE" "$CRATE" --bind "$CARGO_HOME_DIR" "$CARGO_HOME_DIR" \
  "$0" --inner "$LAB"
status=$?
rm -rf "$LAB"
exit "$status"
