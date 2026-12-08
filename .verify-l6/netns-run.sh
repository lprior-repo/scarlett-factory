#!/bin/bash
# Usage: netns-run.sh REPLAY_SCRIPT ORIG_ROOT FIXTURE CANDIDATE   (run inside unshare --user --map-current-user --net)
set -uo pipefail
ip link set lo up 2>/dev/null || true
V=$(cd "$(dirname "$0")" && pwd)
PG=54347; DB=scarlett_rust_parity_9001_1
pg_ctl -D "$V/pgdata" -w -t 30 -o "-h 127.0.0.1 -p $PG -k $V/pgsock" -l "$V/postgres.log" start >/dev/null || exit 8
export PGPASSWORD=factory
psql -h 127.0.0.1 -p $PG -U factory -d postgres -Xqc "DROP DATABASE IF EXISTS $DB" -c "CREATE DATABASE $DB TEMPLATE scarlett_rust_parity_template" >/dev/null || { pg_ctl -D "$V/pgdata" -m fast stop >/dev/null; exit 7; }
export SCARLETT_PARITY_PG_PORT=$PG SCARLETT_PARITY_DB=$DB SCARLETT_PARITY_DISPOSABLE_DB=yes DATABASE_URL=postgres://factory:factory@127.0.0.1:$PG/$DB
bash "$@"; rc=$?
pg_ctl -D "$V/pgdata" -w -m fast stop >/dev/null 2>&1
exit $rc
