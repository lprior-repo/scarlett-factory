#!/usr/bin/env bash
set -euo pipefail

repo=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd -P)
source_cases="$repo/rust/app-cases"
target_dir=${CARGO_TARGET_DIR:-"$HOME/.cache/scarlett-rust-anything-gate-target"}
build=${SCARLETT_NATIVE_BINARY:-"$target_dir/debug/dev"}
ui_dist=${MASTRACODE_UI_DIST:-}
port=${SCARLETT_REPLAY_PORT:-43119}
timeout=${SCARLETT_REPLAY_TIMEOUT:-60}
case_name=

usage() {
  printf 'Usage: %s [--build PATH] [--ui-dist DIR] [--port PORT] [--timeout SECONDS] [--case NAME]\n' "$0" >&2
}

while (($#)); do
  case $1 in
    --build)
      (($# >= 2)) || { usage; exit 2; }
      build=$2
      shift 2
      ;;
    --ui-dist)
      (($# >= 2)) || { usage; exit 2; }
      ui_dist=$2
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

ui_env=()
if [[ -z $ui_dist && ( -z $case_name || $case_name == factory-ui ) ]]; then
  printf 'Replaying factory-ui requires --ui-dist DIR or MASTRACODE_UI_DIST.\n' >&2
  exit 2
fi
if [[ -n $ui_dist ]]; then
  ui_dist=$(realpath -e -- "$ui_dist") || exit 2
  [[ -f $ui_dist/index.html && -s $ui_dist/index.html ]] || {
    printf 'Missing UI index.html in %s\n' "$ui_dist" >&2
    exit 2
  }
  ui_env=(--setenv MASTRACODE_UI_DIST "$ui_dist")
fi

if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  runner_args=(--build "$build" --port "$port" --timeout "$timeout")
  [[ -z $case_name ]] || runner_args+=(--case "$case_name")
  [[ -z $ui_dist ]] || runner_args+=(--ui-dist "$ui_dist")
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "${runner_args[@]}"
fi

for tool in bwrap initdb pg_ctl jq realpath; do
  command -v "$tool" >/dev/null || { printf 'Missing required tool: %s\n' "$tool" >&2; exit 2; }
done

if [[ -n ${RUST_ANYTHING_BIN:-} ]]; then
  recorder=$(command -v -- "$RUST_ANYTHING_BIN") || { printf 'Rust Anything CLI not found: %s\n' "$RUST_ANYTHING_BIN" >&2; exit 2; }
elif [[ -x $HOME/.local/share/mise/installs/node/20.20.2/bin/rust-anything ]]; then
  recorder=$HOME/.local/share/mise/installs/node/20.20.2/bin/rust-anything
else
  recorder=$(command -v rust-anything) || { printf 'Missing rust-anything (set RUST_ANYTHING_BIN or install it under Node 20.20.2)\n' >&2; exit 2; }
fi
recorder=$(realpath -e -- "$recorder")
node_bin=$(dirname -- "$recorder")
if [[ -n ${RUST_ANYTHING_BIN:-} ]]; then
  node_dir=$(command -v node) || { printf 'Node binary not found for the Rust Anything CLI\n' >&2; exit 2; }
else
  node_dir=$(mise exec node@20.20.2 -- which node) || { printf 'Node 20.20.2 not available for the Rust Anything CLI\n' >&2; exit 2; }
fi
node_dir=$(dirname -- "$(realpath -e -- "$node_dir")")
[[ -x $node_dir/node ]] || { printf 'Node executable not found: %s\n' "$node_dir/node" >&2; exit 2; }
database_port=${SCARLETT_REPLAY_PG_PORT:-54347}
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

recorded_reset=$(jq -er '.effects.db_reset' "$case_dir/repo/rust/app-cases/rust-anything.json")
recorded_port=$(printf '%s' "$recorded_reset" | sed -n 's/.*127\.0\.0\.1:\([0-9][0-9]*\)\/scarlett_rust_parity.*/\1/p')
if [[ -n $recorded_port && $recorded_port != "$database_port" ]]; then
  reset=${recorded_reset//$recorded_port/$database_port}
  jq --arg reset "$reset" '.effects.db_reset = $reset' \
    "$case_dir/repo/rust/app-cases/rust-anything.json" \
    >"$case_dir/rust-anything.json.tmp"
  mv -- "$case_dir/rust-anything.json.tmp" "$case_dir/repo/rust/app-cases/rust-anything.json"
fi

if [[ $schema_mode == sql-fallback ]]; then
  if [[ -z $schema_sql ]]; then
    schema_sql="$case_dir/whole-schema.sql"
    (. "$repo/rust/parity/sql/whole-schema.sh"; whole_schema_sql) >"$schema_sql"
  fi
  reset=$(jq -er '.effects.db_reset' "$case_dir/repo/rust/app-cases/rust-anything.json")
  printf -v quoted_schema '%q' "$schema_sql"
  reset+=" && psql \"\$DATABASE_URL\" -v ON_ERROR_STOP=1 -f $quoted_schema"
  reset+=" && psql -v ON_ERROR_STOP=1 -h 127.0.0.1 -p 54339 -U factory -d ${SCARLETT_PARITY_DB:-scarlett_rust_parity} -f $quoted_schema"
  jq --arg reset "$reset" '.effects.db_reset = $reset' \
    "$case_dir/repo/rust/app-cases/rust-anything.json" \
    >"$case_dir/rust-anything.json.tmp"
  mv -- "$case_dir/rust-anything.json.tmp" "$case_dir/repo/rust/app-cases/rust-anything.json"
fi

initdb -D "$case_dir/pgdata" --auth=trust --username=factory >/dev/null
replay_args=(--port "$port" --timeout "$timeout" --json)
[[ -z $case_name ]] || replay_args+=(--case "$case_name")

case $case_name in
  ''|luna-gitlab-access-token-base-url-token-type)
    rustc --edition=2024 "$repo/rust/parity/gitlab-status-fixture.rs" -o "$case_dir/gitlab-status-fixture"
    ;;
esac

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
  --setenv PATH "$node_bin:$node_dir:$PATH" \
  --setenv HOME "$case_dir/home" --setenv TMPDIR "$case_dir/tmp" \
  --setenv LAB "$case_dir" --setenv CASES_REPO "$case_dir/repo" \
  --setenv CANDIDATE "$shim" --setenv RECORDER "$recorder" \
  --setenv PORT "$port" \
  --setenv REPLAY_CASE "$case_name" \
  --setenv PGHOST 127.0.0.1 --setenv PGPORT "$database_port" --setenv PGUSER factory --setenv PGPASSWORD factory \
  --setenv DATABASE_URL "$database_url" \
  --setenv PGHOST 127.0.0.1 --setenv PGPORT 54339 --setenv PGUSER factory --setenv PGPASSWORD factory \
  --setenv DATABASE_URL postgres://factory:factory@127.0.0.1:54339/${SCARLETT_PARITY_DB:-scarlett_rust_parity} \
  --setenv SCARLETT_PARITY_DISPOSABLE_DB yes \
  --setenv SCARLETT_PARITY_NATIVE_ONLY yes \
  "${ui_env[@]}" \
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
fixture_pid=
cleanup() {
  if [[ -n $fixture_pid ]]; then
    kill -TERM "$fixture_pid" 2>/dev/null || true
    wait "$fixture_pid" 2>/dev/null || true
  fi
  pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
}
trap cleanup EXIT

case $REPLAY_CASE in
  ''|luna-github-webhook-secret-rejects-invalid-signature)
    openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:2048 >"$LAB/github-app-key.pem" 2>"$LAB/github-app-key.log" || {
      cat "$LAB/github-app-key.log" >&2
      exit 1
    }
    GITHUB_APP_PRIVATE_KEY=$(<"$LAB/github-app-key.pem")
    export GITHUB_APP_PRIVATE_KEY GITHUB_APP_ID=1 GITHUB_APP_CLIENT_ID=app-replay
    export GITHUB_APP_CLIENT_SECRET=app-replay-client-secret GITHUB_APP_SLUG=app-replay
    export GITHUB_APP_WEBHOOK_SECRET=app-replay-github-webhook
    ;;
esac
case $REPLAY_CASE in
  ''|luna-gitlab-access-token-base-url-token-type|luna-gitlab-webhook-secret-rejects-invalid-token)
    export GITLAB_ACCESS_TOKEN=synthetic-gitlab-token GITLAB_ACCESS_TOKEN_TYPE=group
    export GITLAB_BASE_URL=http://127.0.0.1:43933/success
    export GITLAB_WEBHOOK_SECRET=app-replay-gitlab-webhook SCARLETT_PARITY_LOCAL_GITLAB_STATUS=yes
    ;;
esac
case $REPLAY_CASE in
  ''|luna-mcp-public-url)
    export MASTRACODE_PUBLIC_URL=https://factory.example.test/base
    export MASTRA_FACTORY_MCP_AUTHORIZATION_SERVER=https://auth.example.test
    ;;
esac
if [[ -x $LAB/gitlab-status-fixture ]]; then
  "$LAB/gitlab-status-fixture" "$LAB/gitlab-status.requests.jsonl" >"$LAB/gitlab-status.log" 2>&1 &
  fixture_pid=$!
  for ((attempt=0; ; attempt++)); do
    if curl -fsS --max-time 1 http://127.0.0.1:43933/health >/dev/null 2>&1; then break; fi
    if ((attempt >= 50)) || ! kill -0 "$fixture_pid" 2>/dev/null; then
      cat "$LAB/gitlab-status.log" >&2
      printf 'GitLab status fixture did not become ready.\n' >&2
      exit 1
    fi
    sleep .1
  done
fi

"$RECORDER" app replay "$CASES_REPO" --build "$CANDIDATE" "$@"
INNER
