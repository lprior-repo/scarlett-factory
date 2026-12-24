#!/usr/bin/env bash
# Starts a private PostgreSQL cluster on a unix socket, runs the command with
# SCARLETT_PG_TEST_URL and DATABASE_URL pointing at it, then stops the cluster
# and removes its data. Nothing listens on a TCP port, except with
# --workflow-lab: some scarlett-runtime tests name a fixed loopback address and
# login, so the cluster then also listens on 127.0.0.1:54339 while it runs.
# Usage: with-disposable-postgres.sh [--workflow-lab] COMMAND [ARGS...]
# Set PG_LAB_USER to a non-root user when running as root: initdb refuses root.
set -euo pipefail
port=55432
listen=''
if [[ "${1:-}" == --workflow-lab ]]; then
  port=54339
  listen=127.0.0.1
  shift
fi
(( $# >= 1 )) || {
  echo 'Usage: with-disposable-postgres.sh [--workflow-lab] COMMAND [ARGS...]' >&2
  exit 2
}
here="$(dirname -- "${BASH_SOURCE[0]}")"
bash "$here/require-tool.sh" postgres

pg_user="${PG_LAB_USER:-}"
if [[ "$(id -u)" == 0 ]]; then
  [[ -n "$pg_user" ]] || {
    echo 'PostgreSQL initdb refuses to run as root: run as a normal user, or set PG_LAB_USER to one.' >&2
    exit 2
  }
  as_pg() { runuser -u "$pg_user" -- "$@"; }
else
  as_pg() { "$@"; }
fi

work=$(mktemp -d "${TMPDIR:-/tmp}/scarlett-pg-XXXXXX")
data="$work/data"
sock="$work/sock"
mkdir -p -- "$sock"
cleanup() {
  as_pg pg_ctl -D "$data" -m immediate stop >/dev/null 2>&1 || true
  rm -rf -- "$work"
}
trap cleanup EXIT
if [[ "$(id -u)" == 0 ]]; then
  chown "$pg_user" "$work" "$sock"
fi

if ! as_pg initdb -D "$data" -U scarlett --auth-local=trust --auth-host=scram-sha-256 -E UTF8 >"$work/initdb.log" 2>&1; then
  cat "$work/initdb.log" >&2
  exit 1
fi
if ! as_pg pg_ctl -D "$data" -l "$work/pg.log" -w \
  -o "-k $sock -c listen_addresses='$listen' -c port=$port -c max_connections=400 -c fsync=off" start >"$work/start.log" 2>&1; then
  cat "$work/start.log" >&2
  tail -n 20 "$work/pg.log" >&2 2>/dev/null || true
  exit 1
fi

url="postgres://scarlett@localhost:$port/postgres?host=$sock"
export SCARLETT_PG_TEST_URL="$url" DATABASE_URL="$url"
sql() { as_pg psql -XAtq -v ON_ERROR_STOP=1 -h "$sock" -p "$port" -U scarlett -d postgres -c "$1"; }
[[ "$(sql "SELECT count(*) FROM pg_available_extensions WHERE name = 'vector'")" == 1 ]] || {
  echo 'The pgvector extension is missing: install it with "sudo apt-get install postgresql-16-pgvector".' >&2
  exit 1
}
if [[ -n "$listen" ]]; then
  sql "CREATE ROLE factory LOGIN CREATEDB PASSWORD 'factory'"
  sql 'CREATE DATABASE scarlett_pg_workflow_test OWNER factory'
  export SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes
  export SCARLETT_PG_WORKFLOW_TEST_URL="postgres://factory:factory@$listen:$port/scarlett_pg_workflow_test"
fi
"$@"
