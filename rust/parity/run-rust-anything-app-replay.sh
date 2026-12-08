#!/usr/bin/env bash
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/scratch-wrap.sh" "${BASH_SOURCE[0]}" "$@"

repo=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd -P)
source_cases="$repo/rust/app-cases"
target_dir=${CARGO_TARGET_DIR:-"$HOME/.cache/scarlett-rust-anything-gate-target"}
build=${SCARLETT_NATIVE_BINARY:-"$target_dir/debug/dev"}
port=${SCARLETT_REPLAY_PORT:-43119}
timeout=${SCARLETT_REPLAY_TIMEOUT:-60}
case_name=

usage() {
  printf 'Usage: %s [--build PATH] [--port PORT] [--timeout SECONDS] [--case NAME]\n' "$0" >&2
}

while (($#)); do
  case $1 in
    --build)
      (($# >= 2)) || { usage; exit 2; }
      build=$2
      shift 2
      ;;
    --port)
      (($# >= 2)) || { usage; exit 2; }
      port=$2
      shift 2
      ;;
    --timeout)
      (($# >= 2)) || { usage; exit 2; }
      timeout=$2
      shift 2
      ;;
    --case)
      (($# >= 2)) || { usage; exit 2; }
      case_name=$2
      shift 2
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      printf 'Unknown argument: %s\n' "$1" >&2
      usage
      exit 2
      ;;
  esac
done

build=$(realpath -e -- "$build")
[[ -x $build ]] || { printf 'Native build is not executable: %s\n' "$build" >&2; exit 2; }
[[ -f $source_cases/rust-anything.json ]] || { printf 'Missing app recording: %s\n' "$source_cases/rust-anything.json" >&2; exit 2; }

for tool in bwrap initdb pg_ctl jq realpath; do
  command -v "$tool" >/dev/null || { printf 'Missing required tool: %s\n' "$tool" >&2; exit 2; }
done

if [[ -n ${RUST_ANYTHING_BIN:-} ]]; then
  recorder=$(command -v -- "$RUST_ANYTHING_BIN") || { printf 'Rust Anything CLI not found: %s\n' "$RUST_ANYTHING_BIN" >&2; exit 2; }
elif command -v mise >/dev/null; then
  recorder=$(mise exec node@20.20.2 -- which rust-anything)
else
  recorder=$(command -v rust-anything) || { printf 'Missing rust-anything (or mise with Node 20)\n' >&2; exit 2; }
fi
recorder=$(realpath -e -- "$recorder")
node_bin=$(dirname -- "$recorder")

schema_mode=native
schema_sql=
if [[ ! -f $repo/rust/parity/factory-fresh-schema.rs ]] || ! grep -q 'ensure_public_schema' "$repo/rust/app/src/main.rs"; then
  schema_mode=sql-fallback
  schema_sql=${SCARLETT_SCHEMA_SQL:-"$repo/rust/parity/whole-schema.sql"}
  schema_sql=$(realpath -e -- "$schema_sql") || {
    printf 'Native startup schema bootstrap is absent and the fallback SQL was not found.\n' >&2
    printf 'Expected: %s/rust/parity/whole-schema.sql (or set SCARLETT_SCHEMA_SQL).\n' "$repo" >&2
    exit 2
  }
  printf 'NOTE: native fresh-schema startup is absent; using replay-only whole-schema.sql fallback: %s\n' "$schema_sql" >&2
fi

case_dir=$(mktemp -d "${TMPDIR:-$HOME/.cache/tmp}/scarlett-rust-anything-app-replay.XXXXXX")
chmod 700 "$case_dir"
mkdir -p "$case_dir/home" "$case_dir/pgsock" "$case_dir/tmp" "$case_dir/repo/rust"
cleanup() { rm -rf -- "$case_dir"; }
trap cleanup EXIT
cp -a "$source_cases" "$case_dir/repo/rust/"

if [[ $schema_mode == sql-fallback ]]; then
  reset=$(jq -er '.effects.db_reset' "$case_dir/repo/rust/app-cases/rust-anything.json")
  printf -v quoted_schema '%q' "$schema_sql"
  reset+=" && psql -v ON_ERROR_STOP=1 -h 127.0.0.1 -p 54339 -U factory -d scarlett_rust_parity -f $quoted_schema"
  jq --arg reset "$reset" '.effects.db_reset = $reset' \
    "$case_dir/repo/rust/app-cases/rust-anything.json" \
    >"$case_dir/rust-anything.json.tmp"
  mv -- "$case_dir/rust-anything.json.tmp" "$case_dir/repo/rust/app-cases/rust-anything.json"
fi

initdb -D "$case_dir/pgdata" --auth=trust --username=factory >/dev/null
replay_args=(--port "$port" --timeout "$timeout" --json)
[[ -z $case_name ]] || replay_args+=(--case "$case_name")

bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / \
  --bind "$case_dir" "$case_dir" --proc /proc --dev /dev \
  --setenv PATH "$node_bin:$PATH" \
  --setenv HOME "$case_dir/home" --setenv TMPDIR "$case_dir/tmp" \
  --setenv LAB "$case_dir" --setenv CASES_REPO "$case_dir/repo" \
  --setenv CANDIDATE "$build" --setenv RECORDER "$recorder" \
  --setenv PORT "$port" \
  --setenv PGHOST 127.0.0.1 --setenv PGPORT 54339 --setenv PGUSER factory --setenv PGPASSWORD factory \
  --setenv DATABASE_URL postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity \
  --setenv SCARLETT_PARITY_DISPOSABLE_DB yes \
  --setenv SCARLETT_PARITY_NATIVE_ONLY yes \
  --setenv FACTORY_CREDENTIAL_ENCRYPTION_KEY AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
  --setenv FACTORY_STATE_SECRET scarlett-isolated-recording \
  --setenv MASTRA_TELEMETRY_DISABLED 1 \
  /bin/bash -s -- "${replay_args[@]}" <<'INNER'
set -euo pipefail
pg_ctl -D "$LAB/pgdata" -w -t 15 \
  -o "-h 127.0.0.1 -p 54339 -k $LAB/pgsock" \
  -l "$LAB/pg.log" start >/dev/null
cleanup() { pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true; }
trap cleanup EXIT
"$RECORDER" app replay "$CASES_REPO" --build "$CANDIDATE" "$@"
INNER
