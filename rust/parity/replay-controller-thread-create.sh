#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}"
fi
port=${REPLAY_PGPORT:-54339}
lab=$(mktemp -d "${TMPDIR:-/tmp}/pg.XXXXXX")
cleanup() {
  pg_ctl -D "$lab/pgdata" -m fast -w stop >/dev/null 2>&1 || true
  rm -rf -- "$lab"
}
trap cleanup EXIT
initdb -D "$lab/pgdata" --auth=trust --username=factory --no-locale >/dev/null
pg_ctl -D "$lab/pgdata" -w -t 15 -o "-h 127.0.0.1 -p $port -c unix_socket_directories=" -l "$lab/pg.log" start >/dev/null
createdb -h 127.0.0.1 -p $port -U factory scarlett_rust_parity
for file in whole-schema-mastra.sql whole-schema-work-items.sql whole-schema-projects-runs.sql whole-schema-intake-integrations.sql whole-schema-boards.sql; do
  psql -Xq -h 127.0.0.1 -p $port -U factory -d scarlett_rust_parity -v ON_ERROR_STOP=1 -f "$root/$file" >/dev/null
done
export DATABASE_URL=postgres://factory@127.0.0.1:$port/scarlett_rust_parity
export SCARLETT_PARITY_DISPOSABLE_DB=yes
bash "$root/sql/factory-controller-thread-create-glm-fixtures.sh" "$DATABASE_URL"
cargo test --locked --offline --manifest-path "$root/../app/Cargo.toml" -p dev replay_captured_thread_create_receipts -- --ignored --nocapture
