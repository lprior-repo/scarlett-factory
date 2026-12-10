#!/usr/bin/env bash
# Runs the shipped FactoryDecisionDispatcher against the dist's real PgFactoryStorage inside a
# network-less bwrap namespace with a namespace-private Postgres. Each scenario gets its own database,
# migrated by the dist's own storage init. Usage: run-dispatcher-oracle.sh SHIPPED_SCARLETT_APP [SCENARIO...]
set -euo pipefail

SCENARIOS=(lanes-one-each expired-lease stale-binding)
DRIVER=${DRIVER:-drive.mjs}

run_inner() {
  local port=54339
  pg_ctl -D "$LAB/pgdata" -w -t 20 -o "-h 127.0.0.1 -p $port -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null
  trap 'pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true' EXIT
  local name db
  for name in "${SELECTED[@]}"; do
    db="oracle_${name//-/_}"
    createdb -h 127.0.0.1 -p "$port" -U factory "$db"
    DATABASE_URL="postgres://factory@127.0.0.1:$port/$db" node "$ROOT/$DRIVER" "$APP" "$name"
  done
}

if [[ ${1:-} == --inner ]]; then
  shift
  APP=${APP:?} LAB=${LAB:?} ROOT=${ROOT:?}
  SELECTED=("$@")
  run_inner
  exit 0
fi

app=${1:?usage: run-dispatcher-oracle.sh SHIPPED_SCARLETT_APP [SCENARIO...]}
shift || true
SELECTED=("${@:-${SCENARIOS[@]}}")
APP=$(realpath -e -- "$app")
ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
for tool in bwrap initdb pg_ctl createdb node; do
  command -v "$tool" >/dev/null || { printf 'Missing required tool: %s\n' "$tool" >&2; exit 2; }
done
LAB=$(mktemp -d "${TMPDIR:-/tmp}/dispatcher-oracle.XXXXXX")
chmod 700 "$LAB"
mkdir -p "$LAB/home" "$LAB/pgsock"
initdb -D "$LAB/pgdata" --auth=trust --username=factory >/dev/null
bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / --bind "$LAB" "$LAB" \
  --proc /proc --dev /dev --setenv PATH "$PATH" --setenv HOME "$LAB/home" --setenv TMPDIR "$LAB" \
  --setenv APP "$APP" --setenv LAB "$LAB" --setenv ROOT "$ROOT" --setenv DRIVER "$DRIVER" \
  /bin/bash "$ROOT/run-dispatcher-oracle.sh" --inner "${SELECTED[@]}"
