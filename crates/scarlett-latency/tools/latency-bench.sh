#!/usr/bin/env bash
set -euo pipefail
storage="${1:?usage: latency-bench.sh tmpfs|disk [scarlett-latency args]}"
shift
port="${LAB_PORT:?set LAB_PORT}"
root="$(cd "$(dirname -- "${BASH_SOURCE[0]}")/../../.." && pwd)"
case "$storage" in
  tmpfs) base="${LATENCY_TMPFS_DIR:-/dev/shm}" ;;
  disk) base="${LATENCY_DISK_DIR:-$root/target/latency-pg}" ;;
  *) echo "storage must be tmpfs or disk" >&2; exit 2 ;;
esac
mkdir -p -- "$base"
work="$(mktemp -d "$base/scarlett-latency-XXXXXX")"
sock="$work/sock"
mkdir -p -- "$sock"
cleanup() {
  pg_ctl -D "$work/data" -m immediate stop >/dev/null 2>&1 || true
  rm -rf -- "$work"
}
trap cleanup EXIT
initdb -D "$work/data" -U scarlett --auth-local=trust -E UTF8 >"$work/initdb.log" 2>&1
pg_ctl -D "$work/data" -l "$work/pg.log" -w \
  -o "-k $sock -c listen_addresses='127.0.0.1' -c port=$port -c max_connections=200 -c fsync=on -c synchronous_commit=on -c full_page_writes=on -c extension_control_path='/tmp/scarlett-pgvector/usr/share/postgresql:\$system' -c dynamic_library_path='/tmp/scarlett-pgvector/usr/lib/postgresql:\$libdir'" \
  start >"$work/start.log" 2>&1
url="postgres://scarlett@127.0.0.1:$port/postgres"
psql -XAtq -h 127.0.0.1 -p "$port" -U scarlett -d postgres -c "SELECT 'fsync=' || current_setting('fsync') || ' synchronous_commit=' || current_setting('synchronous_commit')" >&2
df -PT "$work" | tail -n 1 >&2
DATABASE_URL="$url" "$root/target/release/scarlett-latency" --storage "$storage" --sync-dir "$work" "$@"
