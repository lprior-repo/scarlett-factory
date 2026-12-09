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
  export SCARLETT_NATIVE_BINARY="$build"
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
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
mkdir -p "$case_dir/home" "$case_dir/pgsock" "$case_dir/tmp" "$case_dir/repo/rust"
cleanup() { rm -rf -- "$case_dir"; }
trap cleanup EXIT
cp -a "$source_cases" "$case_dir/repo/rust/"

# Replay the Luna inputs from 6129943a with their configured app settings.
# These profiles reproduce the saved responses against shipped `npm run dev`.
# Keep the issuer separate: enabling it changes which native units mount.
case_profile() {
  case $1 in
    luna-mcp-public-url) printf '%s\n' mcp ;;
    luna-github-webhook-secret-rejects-invalid-signature|\
    luna-gitlab-webhook-secret-rejects-invalid-token|\
    luna-gitlab-access-token-base-url-token-type) printf '%s\n' source-control ;;
    *) printf '%s\n' default ;;
  esac
}
profiles=(default mcp source-control)
if [[ -n $case_name ]]; then
  profiles=("$(case_profile "$case_name")")
fi

if [[ " ${profiles[*]} " == *" source-control "* ]]; then
  for tool in rustc openssl curl; do
    command -v "$tool" >/dev/null || { printf 'Missing required tool: %s\n' "$tool" >&2; exit 2; }
  done
  rustc --edition=2024 "$repo/rust/parity/gitlab-status-fixture.rs" -o "$case_dir/gitlab-status-fixture"
  openssl genrsa -out "$case_dir/github-app-key.pem" 2048
fi

if [[ $schema_mode == sql-fallback ]]; then
  if [[ -z $schema_sql ]]; then
    schema_sql="$case_dir/whole-schema.sql"
    (. "$repo/rust/parity/sql/whole-schema.sh"; whole_schema_sql) >"$schema_sql"
  fi
  reset=$(jq -er '.effects.db_reset' "$case_dir/repo/rust/app-cases/rust-anything.json")
  printf -v quoted_schema '%q' "$schema_sql"
  reset+=" && psql -v ON_ERROR_STOP=1 -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory -d ${SCARLETT_PARITY_DB:-scarlett_rust_parity} -f $quoted_schema"
  jq --arg reset "$reset" '.effects.db_reset = $reset' \
    "$case_dir/repo/rust/app-cases/rust-anything.json" \
    >"$case_dir/rust-anything.json.tmp"
  mv -- "$case_dir/rust-anything.json.tmp" "$case_dir/repo/rust/app-cases/rust-anything.json"
fi

if [[ -z $case_name ]]; then
  manifest="$case_dir/repo/rust/app-cases/rust-anything.json"
  names=$(jq -er '.recorded[]' "$manifest")
  while IFS= read -r name; do
    profile=$(case_profile "$name")
    profile_cases="$case_dir/$profile/rust/app-cases"
    mkdir -p -- "$profile_cases/http"
    # A body or effects file is optional; the request/response TOML is not.
    case_http="$case_dir/repo/rust/app-cases/http"
    cp -- "$case_http/$name.toml" "$profile_cases/http/"
    for suffix in body effects; do
      if [[ -f $case_http/$name.$suffix ]]; then
        cp -- "$case_http/$name.$suffix" "$profile_cases/http/"
      fi
    done
    printf '%s\n' "$name" >>"$profile_cases/names"
  done <<<"$names"
  for profile in "${profiles[@]}"; do
    profile_cases="$case_dir/$profile/rust/app-cases"
    jq --rawfile names "$profile_cases/names" \
      '.recorded = ($names | split("\n") | map(select(length > 0)))' \
      "$manifest" >"$profile_cases/rust-anything.json"
  done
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
  --setenv PARITY_DIR "$repo/rust/parity" \
  --setenv REPLAY_CASE "$case_name" \
  --setenv PORT "$port" --setenv SCARLETT_PARITY_PG_PORT "$SCARLETT_PARITY_PG_PORT" \
  --setenv PGHOST 127.0.0.1 --setenv PGPORT "$SCARLETT_PARITY_PG_PORT" --setenv PGUSER factory --setenv PGPASSWORD factory \
  --setenv DATABASE_URL postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity} \
  --setenv SCARLETT_PARITY_DISPOSABLE_DB yes \
  --setenv SCARLETT_PARITY_NATIVE_ONLY yes \
  --setenv MASTRA_SKIP_DOTENV true \
  --setenv FACTORY_CREDENTIAL_ENCRYPTION_KEY AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
  --setenv FACTORY_STATE_SECRET scarlett-isolated-recording \
  --setenv MASTRA_TELEMETRY_DISABLED 1 \
  /bin/bash -s -- "${profiles[0]}" "${replay_args[@]}" <<'INNER'
set -euo pipefail
pg_ctl -D "$LAB/pgdata" -w -t 15 \
  -o "-h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -k $LAB/pgsock" \
  -l "$LAB/pg.log" start >/dev/null
replay_cleanup() { pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true; }
trap replay_cleanup EXIT

run_profile() (
  local profile=$1 cases_repo=$2
  shift 2
  local -a settings=()
  case $profile in
    mcp)
      settings=(MASTRACODE_PUBLIC_URL=https://factory.example.test/base
        MASTRA_FACTORY_MCP_AUTHORIZATION_SERVER=https://auth.example.test)
      ;;
    source-control)
      "$LAB/gitlab-status-fixture" "$LAB/gitlab-requests.jsonl" >"$LAB/gitlab.log" 2>&1 &
      local fixture_pid=$!
      trap 'kill -TERM "$fixture_pid" 2>/dev/null || true; wait "$fixture_pid" 2>/dev/null || true' EXIT
      source "$PARITY_DIR/lib/wait-ready.sh"
      if ! WAIT_READY_TIMEOUT_S=10 wait_ready http://127.0.0.1:43933/health "$fixture_pid" --noproxy '*'; then
        cat "$LAB/gitlab.log" >&2
        return 1
      fi
      local key
      key=$(<"$LAB/github-app-key.pem")
      settings=(GITHUB_APP_ID=1 "GITHUB_APP_PRIVATE_KEY=$key" GITHUB_APP_CLIENT_ID=replay
        GITHUB_APP_CLIENT_SECRET=synthetic-client-secret GITHUB_APP_SLUG=scarlett-replay
        GITHUB_APP_WEBHOOK_SECRET=synthetic-github-webhook-secret
        GITLAB_ACCESS_TOKEN=synthetic-gitlab-token GITLAB_ACCESS_TOKEN_TYPE=group
        GITLAB_BASE_URL=http://127.0.0.1:43933/success GITLAB_WEBHOOK_SECRET=synthetic-gitlab-webhook-secret)
      ;;
  esac
  env "${settings[@]}" "$RECORDER" app replay "$cases_repo" --build "$CANDIDATE" "$@"
)

profile=$1
shift
if [[ -n $REPLAY_CASE ]]; then
  run_profile "$profile" "$CASES_REPO" "$@"
  exit
fi
status=0
reports=()
for profile in default mcp source-control; do
  report="$LAB/$profile.json"
  run_profile "$profile" "$LAB/$profile" "$@" >"$report" || status=1
  test -s "$report" || exit 1
  reports+=("$report")
done
jq -s '
  . as $reports | .[0] + {
    passed: (map(.passed) | add), total: (map(.total) | add), skipped: (map(.skipped) | add),
    failures: (map(.failures) | add), report: ($reports | map(.report) | join(", ")),
    groups: (map(.groups // []) | add | group_by(.id)
      | map(.[0] + {cases: (map(.cases) | add)}) | sort_by(-.cases, .id)),
    fallback: {
      cases: (map(.fallback.cases) | add), total: (map(.fallback.total) | add),
      names: (map(.fallback.names) | add)
    }
  } | .fallback.rate = (if .fallback.total > 0 then .fallback.cases / .fallback.total else 0 end)
' "${reports[@]}"
exit "$status"
INNER
