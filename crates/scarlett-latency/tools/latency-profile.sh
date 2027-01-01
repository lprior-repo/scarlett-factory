#!/usr/bin/env bash
set -euo pipefail
storage="${1:?usage: latency-profile.sh tmpfs|disk OPERATION [scale-percent]}"
operation="${2:?operation name}"
scale="${3:-20}"
port="${LAB_PORT:?set LAB_PORT}"
root="$(cd "$(dirname -- "${BASH_SOURCE[0]}")/../../.." && pwd)"
case "$storage" in
  tmpfs) base="${LATENCY_TMPFS_DIR:-/dev/shm}" ;;
  disk) base="${LATENCY_DISK_DIR:-$root/target/latency-pg}" ;;
  *) echo "storage must be tmpfs or disk" >&2; exit 2 ;;
esac
out="${LATENCY_PROFILE_OUT:-/tmp/latency-profile}/$storage-$operation"
mkdir -p -- "$base" "$out"
work="$(mktemp -d "$base/scarlett-latency-XXXXXX")"
mkdir -p -- "$work/sock"
pg_pid=''
cleanup() {
  if [[ -n "$pg_pid" ]]; then
    kill -INT "$pg_pid" 2>/dev/null || true
    wait "$pg_pid" 2>/dev/null || true
  fi
  rm -rf -- "$work"
}
trap cleanup EXIT
initdb -D "$work/data" -U scarlett --auth-local=trust -E UTF8 >"$work/initdb.log" 2>&1
perf record -q -F 1999 -e cpu-clock:u -o "$out/postgres.data" -- postgres -D "$work/data" \
  -k "$work/sock" -c listen_addresses=127.0.0.1 -c port="$port" -c max_connections=200 \
  -c fsync=on -c synchronous_commit=on \
  -c shared_preload_libraries=pg_stat_statements -c pg_stat_statements.track_planning=on \
  -c pg_stat_statements.max=2000 -c track_io_timing=on -c track_wal_io_timing=on \
  -c extension_control_path='/tmp/scarlett-pgvector/usr/share/postgresql:$system' \
  -c dynamic_library_path='/tmp/scarlett-pgvector/usr/lib/postgresql:$libdir' \
  >"$out/pg.log" 2>&1 &
pg_pid=$!
until pg_isready -q -h 127.0.0.1 -p "$port"; do sleep 0.2; done
url="postgres://scarlett@127.0.0.1:$port/postgres"
psql -XAtq -h 127.0.0.1 -p "$port" -U scarlett -d postgres -c 'CREATE EXTENSION pg_stat_statements'
status=0
DATABASE_URL="$url" perf record -q -F 1999 -e cpu-clock:u -o "$out/bench.data" -- \
  "$root/target/release/scarlett-latency" --storage "$storage" --sync-dir "$work" \
  --only "$operation" --scale-percent "$scale" --limit-us 1000000000 >"$out/result.txt" 2>"$out/bench.err" || status=$?
psql -XAq -h 127.0.0.1 -p "$port" -U scarlett -d postgres -F ' | ' -c "SELECT round((total_exec_time + total_plan_time)::numeric, 1) AS total_ms, calls, plans, round((total_plan_time / greatest(plans, 1))::numeric, 4) AS plan_ms_each, round((total_exec_time / greatest(calls, 1))::numeric, 4) AS exec_ms_each, round(shared_blks_hit::numeric / greatest(calls, 1), 1) AS hit_each, round(wal_bytes::numeric / greatest(calls, 1)) AS wal_bytes_each, left(regexp_replace(query, '\\s+', ' ', 'g'), 70) AS statement FROM pg_stat_statements WHERE query NOT LIKE '%pg_stat_statements%' ORDER BY total_exec_time + total_plan_time DESC LIMIT 12" >"$out/statements.txt"
psql -XAq -h 127.0.0.1 -p "$port" -U scarlett -d postgres -F ' | ' -c "SELECT context, writes, round(write_time::numeric, 1) AS write_ms, fsyncs, round(fsync_time::numeric, 1) AS fsync_ms FROM pg_stat_io WHERE object = 'wal' AND (writes > 0 OR fsyncs > 0)" -c "SELECT xact_commit FROM pg_stat_database WHERE datname = 'postgres'" >"$out/wal.txt"
kill -INT "$pg_pid"
wait "$pg_pid" || true
pg_pid=''
perf report -i "$out/bench.data" --no-children --sort dso,sym --stdio 2>/dev/null | sed -n 1,60p >"$out/bench-report.txt"
perf report -i "$out/postgres.data" --no-children --sort comm,dso,sym --stdio 2>/dev/null | sed -n 1,80p >"$out/postgres-report.txt"
exit "$status"
