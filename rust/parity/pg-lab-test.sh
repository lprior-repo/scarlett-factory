#!/usr/bin/env bash
set -euo pipefail

if (($# < 1)); then
  printf 'Usage: %s CRATE_DIR [cargo test args...]\n' "${0##*/}" >&2
  exit 2
fi

if [[ -z ${PG_LAB_INSIDE:-} ]]; then
  netns=${PG_LAB_NETNS:-$HOME/src/scarlett-port-lab/netns-run.sh}
  [[ -x $netns ]] || { printf 'netns-run.sh not found: %s\n' "$netns" >&2; exit 2; }
  exec env PG_LAB_INSIDE=1 "$netns" bash "$(realpath -- "${BASH_SOURCE[0]}")" "$@"
fi

crate=$(realpath -e -- "$1")
shift
toolchain=${PG_LAB_TOOLCHAIN:-$HOME/.rustup/toolchains/1.97.1-x86_64-unknown-linux-gnu/bin}
[[ -x $toolchain/cargo && -x $toolchain/rustc ]] || { printf 'toolchain not found: %s\n' "$toolchain" >&2; exit 2; }

port=55432
work=$(mktemp -d "${TMPDIR:-/tmp}/pg-lab-test-XXXXXX")
sock="$work/sock"
data="$work/data"
mkdir -p "$sock"

cleanup() {
  pg_ctl -D "$data" -m immediate stop >/dev/null 2>&1 || true
  rm -rf -- "$work"
}
trap cleanup EXIT

initdb -D "$data" -U factory --auth=trust -E UTF8 >"$work/initdb.log" 2>&1 || {
  printf 'initdb failed:\n' >&2
  tail -20 "$work/initdb.log" >&2
  exit 1
}
pg_ctl -D "$data" -l "$work/pg.log" -w \
  -o "-k $sock -c listen_addresses='' -c port=$port" start >"$work/start.log" 2>&1 || {
  printf 'private Postgres failed to start:\n' >&2
  cat "$work/start.log" >&2
  tail -20 "$work/pg.log" >&2
  exit 1
}

export PATH="$toolchain:$PATH"
export CARGO_BUILD_RUSTC="$toolchain/rustc" CARGO_BUILD_RUSTDOC="$toolchain/rustdoc"
export RUSTC_WRAPPER= RUSTC_WORKSPACE_WRAPPER=
export CARGO_NET_OFFLINE=${CARGO_NET_OFFLINE:-true}
export SCARLETT_PG_TEST_URL="postgres://factory@localhost:$port/postgres?host=$sock"

cd -- "$crate"
status=0
timeout "${PG_LAB_TIMEOUT:-240}" "$toolchain/cargo" test "$@" || status=$?
exit "$status"
