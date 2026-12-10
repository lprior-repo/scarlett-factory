# Sourced by record-jira-platform-status.sh and replay-jira-platform-status.sh.
# Starts a disposable PostgreSQL cluster in a fresh initdb directory, listening on a loopback
# port chosen at run time. Callers run inside a loopback-only network namespace, so the port is
# private. Sets JIRA_STATUS_DATABASE_URL and JIRA_STATUS_PG_ROOT. Fails closed: no createdb or
# app start happens unless this cluster's own pg_ctl status confirms it is running.
set -euo pipefail

JIRA_STATUS_PG_ROOT=
JIRA_STATUS_DATABASE_URL=

jira_status_pg_start() {
  local tool
  for tool in initdb pg_ctl createdb; do
    command -v "$tool" >/dev/null || { printf 'Missing %s.\n' "$tool" >&2; return 2; }
  done
  mkdir -p -- "${TMPDIR:-/tmp}"
  JIRA_STATUS_PG_ROOT=$(mktemp -d "${TMPDIR:-/tmp}/jira-status-pg.XXXXXX") || return 1
  local data=$JIRA_STATUS_PG_ROOT/data port attempt
  initdb -D "$data" --auth=trust --username=factory --no-locale --encoding=UTF8 \
    >"$JIRA_STATUS_PG_ROOT/initdb.log" 2>&1 || {
      cat "$JIRA_STATUS_PG_ROOT/initdb.log" >&2
      return 1
    }
  for ((attempt = 0; attempt < 20; attempt++)); do
    port=$((20000 + RANDOM % 20000))
    if pg_ctl -D "$data" -w -t 30 -o "-h 127.0.0.1 -p $port -k $JIRA_STATUS_PG_ROOT" \
      -l "$JIRA_STATUS_PG_ROOT/postgres.log" start >/dev/null 2>&1; then
      pg_ctl -D "$data" status >/dev/null 2>&1 || return 1
      createdb -h 127.0.0.1 -p "$port" -U factory scarlett_rust_parity || return 1
      JIRA_STATUS_DATABASE_URL=postgres://factory:factory@127.0.0.1:$port/scarlett_rust_parity
      return 0
    fi
  done
  cat "$JIRA_STATUS_PG_ROOT/postgres.log" >&2 2>/dev/null || true
  printf 'Could not start a disposable PostgreSQL cluster.\n' >&2
  return 1
}

# Stops the cluster. The initdb directory is removed only when the caller succeeded; a failed
# run keeps it so its postgres.log can be read.
jira_status_pg_stop() {
  local status=$1
  [[ -n $JIRA_STATUS_PG_ROOT ]] || return 0
  pg_ctl -D "$JIRA_STATUS_PG_ROOT/data" -w -m fast stop >/dev/null 2>&1 || true
  if ((status == 0)); then
    rm -rf -- "$JIRA_STATUS_PG_ROOT"
  else
    printf 'Kept disposable PostgreSQL directory for inspection: %s\n' "$JIRA_STATUS_PG_ROOT" >&2
  fi
  JIRA_STATUS_PG_ROOT=
}
