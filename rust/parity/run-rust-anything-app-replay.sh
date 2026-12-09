#!/usr/bin/env bash
set -euo pipefail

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

if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  runner_args=(--build "$build" --port "$port" --timeout "$timeout")
  [[ -z $case_name ]] || runner_args+=(--case "$case_name")
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "${runner_args[@]}"
fi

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
database_port=54347
database_url="postgres://factory:factory@127.0.0.1:$database_port/scarlett_rust_parity"

schema_mode=native
schema_sql=
if [[ ! -f $repo/rust/parity/factory-fresh-schema.rs ]] || ! grep -q 'ensure_public_schema' "$repo/rust/app/src/main.rs"; then
  schema_mode=sql-fallback
  if [[ -n ${SCARLETT_SCHEMA_SQL:-} ]]; then
    schema_sql=$(realpath -e -- "$SCARLETT_SCHEMA_SQL") || {
      printf 'SCARLETT_SCHEMA_SQL does not name a file: %s\n' "$SCARLETT_SCHEMA_SQL" >&2
      exit 2
    }
  fi
  printf 'NOTE: native fresh-schema startup is absent; using replay-only whole-schema fallback: %s\n' "${schema_sql:-sql/whole-schema.sh}" >&2
fi

case_dir=$(mktemp -d "$TMPDIR/app-replay.XXXXXX")
chmod 700 "$case_dir"
mkdir -p "$case_dir/home" "$case_dir/tmp" "$case_dir/repo/rust"
cleanup() { rm -rf -- "$case_dir"; }
trap cleanup EXIT
cp -a "$source_cases" "$case_dir/repo/rust/"

if [[ $schema_mode == sql-fallback ]]; then
  if [[ -z $schema_sql ]]; then
    schema_sql="$case_dir/whole-schema.sql"
    (. "$repo/rust/parity/sql/whole-schema.sh"; whole_schema_sql) >"$schema_sql"
  fi
  reset=$(jq -er '.effects.db_reset' "$case_dir/repo/rust/app-cases/rust-anything.json")
  printf -v quoted_schema '%q' "$schema_sql"
  reset+=" && psql \"\$DATABASE_URL\" -v ON_ERROR_STOP=1 -f $quoted_schema"
  jq --arg reset "$reset" '.effects.db_reset = $reset' \
    "$case_dir/repo/rust/app-cases/rust-anything.json" \
    >"$case_dir/rust-anything.json.tmp"
  mv -- "$case_dir/rust-anything.json.tmp" "$case_dir/repo/rust/app-cases/rust-anything.json"
fi

initdb -D "$case_dir/pgdata" --auth=trust --username=factory >/dev/null
replay_args=(--port "$port" --timeout "$timeout" --json)
[[ -z $case_name ]] || replay_args+=(--case "$case_name")

node_free_path=()
IFS=: read -ra path_dirs <<<"$PATH"
for dir in "${path_dirs[@]}"; do
  [[ $dir == /* && -d $dir ]] || continue
  if [[ -e $dir/node || -e $dir/nodejs || -e $dir/npm || -e $dir/npx ]]; then
    filtered_dir="$case_dir/node-free/${#node_free_path[@]}"
    mkdir -p "$filtered_dir"
    for tool in "$dir"/*; do
      case ${tool##*/} in
        node|nodejs|npm|npx) ;;
        *) ln -s -- "$tool" "$filtered_dir/${tool##*/}" ;;
      esac
    done
    node_free_path+=("$filtered_dir")
  else
    node_free_path+=("$dir")
  fi
done
node_free_path=$(IFS=:; printf '%s' "${node_free_path[*]}")
shim="$case_dir/candidate"
{
  printf '#!/bin/bash\n'
  printf 'export PATH=%q\n' "$node_free_path"
  printf 'for name in node nodejs npm npx; do\n'
  printf '  if command -v "$name" >&2; then exit 125; fi\n'
  printf 'done\n'
  printf 'exec %q "$@"\n' "$build"
} >"$shim"
chmod 700 "$shim"

bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / \
  --bind "$case_dir" "$case_dir" --proc /proc --dev /dev \
  --setenv PATH "$node_bin:$PATH" \
  --setenv HOME "$case_dir/home" --setenv TMPDIR "$case_dir/tmp" \
  --setenv LAB "$case_dir" --setenv CASES_REPO "$case_dir/repo" \
  --setenv CANDIDATE "$shim" --setenv RECORDER "$recorder" \
  --setenv PORT "$port" \
  --setenv PGHOST 127.0.0.1 --setenv PGPORT "$database_port" --setenv PGUSER factory --setenv PGPASSWORD factory \
  --setenv DATABASE_URL "$database_url" \
  --setenv SCARLETT_PARITY_DISPOSABLE_DB yes \
  --setenv SCARLETT_PARITY_NATIVE_ONLY yes \
  --setenv FACTORY_CREDENTIAL_ENCRYPTION_KEY AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
  --setenv FACTORY_STATE_SECRET scarlett-isolated-recording \
  --setenv MASTRA_TELEMETRY_DISABLED 1 \
  /bin/bash -s -- "${replay_args[@]}" <<'INNER'
set -euo pipefail
if ! pg_ctl -D "$LAB/pgdata" -w -t 15 \
  -o "-h 127.0.0.1 -p $PGPORT -c unix_socket_directories=''" \
  -l "$LAB/pg.log" start >/dev/null; then
  cat "$LAB/pg.log" >&2
  exit 1
fi
cleanup() { pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true; }
trap cleanup EXIT
"$RECORDER" app replay "$CASES_REPO" --build "$CANDIDATE" "$@"
INNER
