#!/usr/bin/env bash
set -euo pipefail
PG_PORT=${SCARLETT_PARITY_PG_PORT:-54339}

if (($# != 4)); then
  printf 'Usage: %s LAB NATIVE_RUST_ANYTHING CANDIDATE DIOXUS_PUBLIC_DIR\n' "${0##*/}" >&2
  exit 2
fi
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
if [[ -n ${SCARLETT_PARITY_REPO:-} ]]; then
  repo=$(realpath -e -- "$SCARLETT_PARITY_REPO")
else
  repo=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd -P)
fi
lab_source=$(realpath -e -- "$1")
if [[ $2 == */* ]]; then
  recorder_path=$2
else
  recorder_path=$(command -v "$2") || { printf 'Rust Anything CLI was not found: %s\n' "$2" >&2; exit 2; }
fi
recorder_dir=$(realpath -e -- "$(dirname -- "$recorder_path")")
recorder="$recorder_dir/${recorder_path##*/}"
candidate=$(realpath -e -- "$3")
public_dir=$(realpath -e -- "$4")
[[ -d $lab_source && -f $lab_source/package.json ]] || { printf 'Invalid shipped lab: %s\n' "$lab_source" >&2; exit 2; }
[[ -x $recorder ]] || { printf 'Rust Anything CLI is not executable: %s\n' "$recorder" >&2; exit 2; }
[[ -x $candidate ]] || { printf 'Candidate is not executable: %s\n' "$candidate" >&2; exit 2; }
[[ -f $public_dir/index.html ]] || { printf 'Dioxus public index.html is missing: %s\n' "$public_dir" >&2; exit 2; }
for tool in bwrap initdb pg_ctl createdb dropdb psql curl jq realpath git cp setsid node npm rustc; do
  command -v "$tool" >/dev/null || { printf 'Missing required tool: %s\n' "$tool" >&2; exit 2; }
done
# Native registries are pinned to the locked package; a lab an online original refreshed would diverge.
bash "$repo/rust/parity/refresh-factory-provider-registries.sh" --check-lab "$lab_source"

# Pinned to an absolute Node 24.14.0 (the version the oauth-start trace ran the app under); a mise shim may resolve
# differently. SCARLETT_REPLAY_NODE overrides it. The check below still enforces the shipped engines floor.
node_path=$(realpath -e -- "${SCARLETT_REPLAY_NODE:-$HOME/.local/share/mise/installs/node/24.14.0/bin/node}")
node_version=$("$node_path" -p 'process.versions.node')
IFS=. read -r node_major node_minor _ <<<"$node_version"
if ((node_major < 22 || (node_major == 22 && node_minor < 19))); then
  printf 'The shipped lab requires Node >=22.19.0; found %s\n' "$node_version" >&2
  exit 2
fi
node_bin=$(dirname -- "$node_path")
recorder_bin=$(dirname -- "$recorder")
summary="${TARGET_REAPER_ARTIFACT_DIR:?missing scratch evidence directory}/summary.tsv"
: > "$summary"
# Host cargo is a wrapper that calls systemd-run --user, which fails inside --clearenv; use the real 1.97.1 toolchain cargo.
cargo_path=$(${RUSTUP:-$HOME/.cargo/bin/rustup} which --toolchain 1.97.1 cargo) || { printf "Cannot resolve the pinned 1.97.1 cargo through rustup.\n" >&2; exit 2; }
cargo_bin=$(dirname -- "$cargo_path")
cargo_home=${CARGO_HOME:?CARGO_HOME must name the shared cargo cache}
rustup_home=${RUSTUP_HOME:-$HOME/.rustup}
host_tmp="$HOME/.cache/tmp"
mkdir -p -- "$host_tmp"
export TMPDIR="${TMPDIR:-$host_tmp}"
export PGPORT=$PG_PORT
replay_only=${SCARLETT_REPLAY_ONLY:-}
# One database per run: concurrent runs never share a name, and the run's Postgres dies with its namespace.
export SCARLETT_PARITY_DB="scarlett_rust_parity_${$}_${RANDOM}"
# Ports are picked per run so concurrent agents never bind the same listener.
free_port() {
  local port
  for port in $(shuf -i 20000-60000 -n 400); do
    [[ $port != "${1:-}" ]] && ! ss -Htln "sport = :$port" | grep -q . && { printf '%s\n' "$port"; return 0; }
  done
  return 1
}
export SCARLETT_PARITY_PG_PORT=${SCARLETT_PARITY_PG_PORT:-$(free_port)}
export SCARLETT_PARITY_HTTP_PORT=$(free_port "$SCARLETT_PARITY_PG_PORT")
export SCARLETT_PARITY_WARMUP_PORT=$(free_port "$SCARLETT_PARITY_PG_PORT")
[[ -n $SCARLETT_PARITY_PG_PORT && -n $SCARLETT_PARITY_HTTP_PORT && -n $SCARLETT_PARITY_WARMUP_PORT ]] || { printf 'No free loopback ports for this run.\n' >&2; exit 2; }
# Short prefix: oracles' Postgres Unix socket path must stay under 107 bytes.
run_root=$(mktemp -d "$host_tmp/sr.XXXXXX")
chmod 700 "$run_root"
# Per-invocation logs outlive the run workspace; the sandbox sees only this directory.
replay_logs_dir="$host_tmp/replay-logs/${run_root##*/}"
mkdir -p -- "$replay_logs_dir"
mkdir -p "$run_root/home/.cache/tmp" "$run_root/tmp" "$run_root/pgsock" "$run_root/logs" "$run_root/output" "$run_root/lab"
# Cargo runs inside the sandbox (fake-provider build): the shared cargo home is an overlay whose writes land
# in a discarded tmpfs, so shipped Node code cannot change the host Cargo config or cache; rustup home found
# without HOME, a sandbox-owned target dir (repo is read-only there), and no rustc-scoped wrapper: the shared
# cargo config sets it, but it needs systemd-run --user, which the sandbox cannot reach.
cargo_env=(--overlay-src "$cargo_home" --tmp-overlay "$cargo_home" --setenv CARGO_HOME "$cargo_home" --setenv RUSTUP_HOME "$rustup_home"
  --setenv CARGO_NET_OFFLINE true --setenv RUSTC_WRAPPER '' --setenv CARGO_TARGET_DIR "$run_root/cargo-target")
if [[ -n ${RUSTUP_TOOLCHAIN:-} ]]; then cargo_env+=(--setenv RUSTUP_TOOLCHAIN "$RUSTUP_TOOLCHAIN"); fi
rustc --edition=2024 "$repo/rust/parity/provider-check-fixture.rs" -o "$run_root/output/provider-check-fixture"
rustc --edition=2024 "$repo/rust/parity/gitlab-projects-fixture.rs" -o "$run_root/output/gitlab-projects-fixture"
rustc --edition=2024 "$repo/rust/parity/gitlab-status-fixture.rs" -o "$run_root/output/gitlab-status-fixture"
rustc --edition=2024 "$repo/rust/parity/jira-platform-connect-fixture.rs" -o "$run_root/output/jira-platform-connect-fixture"
rustc --edition=2024 "$repo/rust/parity/gitlab-issue-read-fixture.rs" -o "$run_root/output/gitlab-issue-read-fixture"
rustc --edition=2024 "$repo/rust/parity/gitlab-merge-request-read-fixture.rs" -o "$run_root/output/gitlab-merge-request-read-fixture"
feed_checks_bin=
if [[ -z $replay_only || ",$replay_only," == *,replay-factory-work-item-patch.sh,* ]]; then
  cargo build -q --manifest-path "$repo/rust/parity-harness-rs/Cargo.toml" --bin factory-feed-checks
  feed_checks_bin="${CARGO_TARGET_DIR:-$repo/rust/parity-harness-rs/target}/debug/factory-feed-checks"
fi
cargo build -q --manifest-path "$repo/rust/parity-harness-rs/Cargo.toml" --bin generate-factory-request-gate-routes
route_generator="${CARGO_TARGET_DIR:-$repo/rust/parity-harness-rs/target}/debug/generate-factory-request-gate-routes"
units_test=$(cargo test --no-run --manifest-path "$repo/rust/app/Cargo.toml" --message-format=json | jq -r 'select(.reason == "compiler-artifact" and .profile.test and (.target.kind | index("bin"))) | .executable' | sed -n '1p')
[[ -x $units_test ]] || { printf 'Could not build the app unit-test binary.\n' >&2; exit 2; }
lab="$run_root/lab/original"
mkdir "$lab"
# A private reflink copy of the shipped lab: the run never writes into the shared copy, and its trap removes it.
cp -a --reflink=always -- "$lab_source/." "$lab/"
# The shipped lab may carry a Postgres data directory and log from an earlier run; the copy would
# otherwise hold symlinks into the original, and oracles' own Postgres writes there.
for scratch in .mastra .cache tmp logs pgdata pgsock; do
  if [[ -e $lab/$scratch || -L $lab/$scratch ]]; then rm -rf -- "$lab/$scratch"; fi
  mkdir -p -- "$lab/$scratch"
done
rm -f -- "$lab/pg.log"
if [[ -d $lab/node_modules/.cache || -L $lab/node_modules/.cache ]]; then
  rm -rf -- "$lab/node_modules/.cache"
fi
mkdir -p "$lab/node_modules/.cache"
# The board-paths replay runs the candidate's original fallback from the private lab, so that candidate is built with the lab as its compiled-in root.
board_candidate="$run_root/cargo-target-board/debug/dev"
RUST_ANYTHING_REPO="$lab" CARGO_TARGET_DIR="$run_root/cargo-target-board" "$cargo_path" build -q --manifest-path "$repo/rust/app/Cargo.toml" --bin dev

<<<<<<< HEAD
=======
# One trap owns the per-run workspace and servers; the database and Postgres are dropped inside the sandbox.
cleanup() {
  if [[ -n ${server_pid:-} ]]; then kill -TERM -- "-$server_pid" 2>/dev/null || true; fi
  if [[ ${SCARLETT_REPLAY_KEEP_TMP:-no} == yes ]]; then
    printf "Replay workspace retained: %s\n" "$run_root" >&2
  else
    rm -rf -- "$run_root"
  fi
}
trap cleanup EXIT

>>>>>>> origin/port/pg-lab-test
tmp_mount_args=(--bind "$run_root/tmp" /tmp)
if [[ $lab_source == /tmp/* ]]; then
  mkdir -p -- "$run_root/tmp/${lab_source#/tmp/}"
  tmp_mount_args+=(--ro-bind "$lab_source" "$lab_source")
fi
bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / \
  --bind "$run_root" "$run_root" --bind "$replay_logs_dir" "$replay_logs_dir" "${tmp_mount_args[@]}" --proc /proc --dev /dev \
  --bind "$summary" "$summary" --setenv REPLAY_SUMMARY "$summary" \
  "${cargo_env[@]}" \
  --setenv PATH "$cargo_bin:$node_bin:$lab/node_modules/.bin:$recorder_bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin" \
  --setenv HOME "$run_root/home" --setenv TMPDIR "$run_root/tmp" \
  --setenv TARGET_REAPER_RUN_ROOT "$run_root" \
  --setenv FACTORY_FEED_CHECKS "$feed_checks_bin" \
  --setenv REPO "$repo" --setenv PARITY_DIR "$repo/rust/parity" \
  --setenv LAB "$lab" --setenv RECORDER "$recorder" --setenv CANDIDATE "$candidate" --setenv BOARD_CANDIDATE "$board_candidate" \
  --setenv REPLAY_ONLY "$replay_only" --setenv REPLAY_LOGS "$replay_logs_dir" \
  --setenv FAKE_PROVIDER_SERVER "${FAKE_PROVIDER_SERVER:-}" \
  --setenv DIOXUS_PUBLIC_DIR "$public_dir" --setenv RUN_ROOT "$run_root" \
  --setenv ROUTE_GENERATOR "$route_generator" --setenv UNITS_TEST "$units_test" \
<<<<<<< HEAD
  --setenv PGHOST 127.0.0.1 --setenv PG_PORT "$PG_PORT" --setenv PGPORT ${PG_PORT} --setenv PGUSER factory --setenv PGPASSWORD factory \
  --setenv DATABASE_URL postgres://factory:factory@127.0.0.1:${PG_PORT}/scarlett_rust_parity \
=======
  --setenv PGHOST 127.0.0.1 --setenv PGPORT "$SCARLETT_PARITY_PG_PORT" --setenv SCARLETT_PARITY_HTTP_PORT "$SCARLETT_PARITY_HTTP_PORT" --setenv SCARLETT_PARITY_PG_PORT "$SCARLETT_PARITY_PG_PORT" --setenv SCARLETT_PARITY_WARMUP_PORT "$SCARLETT_PARITY_WARMUP_PORT" --setenv PGUSER factory --setenv PGPASSWORD factory \
  --setenv SCARLETT_PARITY_DB "$SCARLETT_PARITY_DB" --setenv DATABASE_URL "postgres://factory:factory@127.0.0.1:$SCARLETT_PARITY_PG_PORT/$SCARLETT_PARITY_DB" \
>>>>>>> origin/port/pg-lab-test
  --setenv SCARLETT_PARITY_DISPOSABLE_DB yes --setenv SCARLETT_PARITY_NATIVE_ONLY yes \
  --setenv FACTORY_CREDENTIAL_ENCRYPTION_KEY AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
  --setenv FACTORY_STATE_SECRET scarlett-isolated-replay \
  --setenv MASTRA_TELEMETRY_DISABLED 1 --setenv MASTRA_OFFLINE true \
  --setenv MASTRA_AUTO_REFRESH_PROVIDERS false \
  /bin/bash -s <<'INNER'
set -uo pipefail

pgdata="$RUN_ROOT/pgdata"
# The per-run database and Postgres live in the sandbox's network and PID namespaces, so only this shell can drop and stop them.
trap 'dropdb -h 127.0.0.1 -p $SCARLETT_PARITY_PG_PORT -U factory --if-exists --force "$SCARLETT_PARITY_DB" >/dev/null 2>&1; pg_ctl -D "$pgdata" -w stop -m fast >/dev/null 2>&1' EXIT
template_db=scarlett_rust_parity_template
<<<<<<< HEAD
template_url="postgres://factory:factory@127.0.0.1:${PG_PORT}/$template_db"
=======
template_url="postgres://factory:factory@127.0.0.1:$SCARLETT_PARITY_PG_PORT/$template_db"
>>>>>>> origin/port/pg-lab-test
server_pid=
passed=0
failed=0
invocations=0
REPLAY_ONLY=${REPLAY_ONLY:-}
summary="$REPLAY_SUMMARY"
: > "$summary"

stop_server() {
  if [[ -n $server_pid ]]; then
    kill -TERM -- "-$server_pid" 2>/dev/null || true
    wait "$server_pid" 2>/dev/null || true
    server_pid=
  fi
}
start_server() {
  local port=$1 log=$2
  shift 2
  stop_server
  setsid env PORT="$port" "$@" </dev/null >"$log" 2>&1 &
  server_pid=$!
  for ((attempt=0; attempt<150; attempt++)); do
    if curl -fsS --max-time 1 "http://127.0.0.1:$port/health" >/dev/null 2>&1; then
      return 0
    fi
    if ! kill -0 "$server_pid" 2>/dev/null; then
      tail -n 60 "$log" >&2 || true
      return 1
    fi
    sleep .2
  done
  tail -n 60 "$log" >&2 || true
  return 1
}

start_template_server() {
<<<<<<< HEAD
  pg_ctl -D "$pgdata" -w -t 30 -o "-h 127.0.0.1 -p ${PG_PORT} -k $RUN_ROOT/pgsock" -l "$RUN_ROOT/postgres.log" start >/dev/null
  pg_ctl -D "$pgdata" status >/dev/null
=======
  pg_ctl -D "$pgdata" -w -t 30 -o "-h 127.0.0.1 -p $SCARLETT_PARITY_PG_PORT -k $RUN_ROOT/pgsock" -l "$RUN_ROOT/postgres.log" start >/dev/null || return
  pg_ctl -D "$pgdata" status >/dev/null || return
>>>>>>> origin/port/pg-lab-test
}

prepare_template() {
  initdb -D "$pgdata" --auth=trust --username=factory --no-locale --encoding=UTF8 >/dev/null || return
  start_template_server || return
<<<<<<< HEAD
  createdb -h 127.0.0.1 -p ${PG_PORT} -U factory "$template_db" || return
=======
  createdb -h 127.0.0.1 -p $SCARLETT_PARITY_PG_PORT -U factory "$template_db" || return
>>>>>>> origin/port/pg-lab-test
  # Let the shipped Node app create the exact schema expected by its replay scripts.
  start_server "$SCARLETT_PARITY_WARMUP_PORT" "$RUN_ROOT/schema-warmup.log" env -u SCARLETT_PARITY_NATIVE_ONLY -u SCARLETT_PARITY_DISPOSABLE_DB \
    DATABASE_URL="$template_url" MASTRA_OFFLINE=true MASTRA_AUTO_REFRESH_PROVIDERS=false \
    npm --prefix "$LAB" run dev || return
  stop_server
  psql "$template_url" -Xq -v ON_ERROR_STOP=1 -f "$PARITY_DIR/project-storage-fixtures.sql"
}

reset_database() {
<<<<<<< HEAD
  dropdb -h 127.0.0.1 -p ${PG_PORT} -U factory --if-exists --force scarlett_rust_parity >/dev/null || return
  createdb -h 127.0.0.1 -p ${PG_PORT} -U factory -T "$template_db" scarlett_rust_parity
=======
  dropdb -h 127.0.0.1 -p $SCARLETT_PARITY_PG_PORT -U factory --if-exists --force ${SCARLETT_PARITY_DB:-scarlett_rust_parity} >/dev/null || return
  createdb -h 127.0.0.1 -p $SCARLETT_PARITY_PG_PORT -U factory -T "$template_db" ${SCARLETT_PARITY_DB:-scarlett_rust_parity}
>>>>>>> origin/port/pg-lab-test
}


replay_gitlab_recording() {
  local recorder_script=$1 replay_script=$2 root_prefix=$3 fixture=$4 log=$5
  bash "$PARITY_DIR/$recorder_script" "$LAB" "$RECORDER" "$fixture" >"$log" 2>&1 || {
    tail -n 80 "$log" >&2
    return 1
  }
  local recording
  recording=$(tail -n 1 "$log" | awk '{print $NF}')
  if [[ $recording != "$LAB/$root_prefix".* || ! -d $recording ]]; then
    printf 'Could not identify the isolated %s recording from %s\n' "$root_prefix" "$log" >&2
    return 1
  fi
bash "$replay_script" "$recording" "$fixture" "$CANDIDATE"
}

run_case() {
  local script=$1 key=$2
  shift 2
  local name=${script##*/}
  case $name in
    replay-attention-read-all.sh)
      local out="$RUN_ROOT/output/$key"
      mkdir -p "$out"
      if start_server "$SCARLETT_PARITY_HTTP_PORT" "$RUN_ROOT/logs/$key.server.log" env SCARLETT_PARITY_NATIVE_ONLY=yes "$CANDIDATE"; then
        bash "$script" "$out"
        local result=$?
        stop_server
        return "$result"
      fi
      return 1
      ;;
    replay-board-paths.sh)
      bash "$script" "$LAB" "$RECORDER" "$BOARD_CANDIDATE" "$@"
      ;;
    replay-factory-intake-route-again-canonical-jira.sh|replay-factory-work-item-delete.sh)
      bash "$script" "$LAB" "$CANDIDATE" "$@"
      ;;
    replay-factory-work-item-legacy-delete.sh|replay-board-delete-legacy.sh)
      # Legacy (dry-run) mode refuses a database that already holds split cards, so this replay
      # builds its own schema in an empty database instead of using the split-mode template.
<<<<<<< HEAD
      dropdb -h 127.0.0.1 -p ${PG_PORT} -U factory --if-exists --force scarlett_rust_parity >/dev/null &&
        createdb -h 127.0.0.1 -p ${PG_PORT} -U factory scarlett_rust_parity &&
        bash "$script" "$LAB" "$CANDIDATE" "$@"
      ;;
    replay-factory-intake-order-legacy.sh)
      # Legacy (dry-run) mode needs an empty database too; this replay takes the recorder argument.
      dropdb -h 127.0.0.1 -p 54339 -U factory --if-exists --force scarlett_rust_parity >/dev/null &&
        createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity &&
=======
      dropdb -h 127.0.0.1 -p $SCARLETT_PARITY_PG_PORT -U factory --if-exists --force ${SCARLETT_PARITY_DB:-scarlett_rust_parity} >/dev/null &&
        createdb -h 127.0.0.1 -p $SCARLETT_PARITY_PG_PORT -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity} &&
        bash "$script" "$LAB" "$CANDIDATE" "$@"
      ;;
    replay-factory-work-item-starters-legacy.sh)
      dropdb -h 127.0.0.1 -p $SCARLETT_PARITY_PG_PORT -U factory --if-exists --force ${SCARLETT_PARITY_DB:-scarlett_rust_parity} >/dev/null &&
        createdb -h 127.0.0.1 -p $SCARLETT_PARITY_PG_PORT -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity} &&
>>>>>>> origin/port/pg-lab-test
        bash "$script" "$LAB" "$RECORDER" "$CANDIDATE" "$@"
      ;;
    replay-factory-work-item-transition-legacy.sh)
      # Legacy (dry-run) mode needs an empty database, as replay-factory-work-item-legacy-delete.sh does.
      dropdb -h 127.0.0.1 -p $PGPORT -U factory --if-exists --force scarlett_rust_parity >/dev/null &&
        createdb -h 127.0.0.1 -p $PGPORT -U factory scarlett_rust_parity &&
        bash "$script" "$LAB" "$CANDIDATE" "$@"
      ;;
    replay-factory-work-item-working-pr-legacy.sh)
      # Legacy (dry-run) mode needs an empty database, as replay-factory-work-item-legacy-delete.sh does.
      dropdb -h 127.0.0.1 -p $PGPORT -U factory --if-exists --force scarlett_rust_parity >/dev/null &&
        createdb -h 127.0.0.1 -p $PGPORT -U factory scarlett_rust_parity &&
        bash "$script" "$LAB" "$CANDIDATE" "$@"
      ;;
    replay-factory-work-item-starters-legacy.sh)
      dropdb -h 127.0.0.1 -p $PGPORT -U factory --if-exists --force scarlett_rust_parity >/dev/null &&
        createdb -h 127.0.0.1 -p $PGPORT -U factory scarlett_rust_parity &&
        bash "$script" "$LAB" "$RECORDER" "$CANDIDATE" "$@"
      ;;
    replay-board-phases-legacy.sh)
<<<<<<< HEAD
      dropdb -h 127.0.0.1 -p $PGPORT -U factory --if-exists --force scarlett_rust_parity >/dev/null &&
        createdb -h 127.0.0.1 -p $PGPORT -U factory scarlett_rust_parity &&
=======
      dropdb -h 127.0.0.1 -p $SCARLETT_PARITY_PG_PORT -U factory --if-exists --force ${SCARLETT_PARITY_DB:-scarlett_rust_parity} >/dev/null &&
        createdb -h 127.0.0.1 -p $SCARLETT_PARITY_PG_PORT -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity} &&
>>>>>>> origin/port/pg-lab-test
        bash "$script" "$LAB" "$RECORDER" "$CANDIDATE" "$@"
      ;;
    replay-custom-provider-mutations.sh)
      mkdir -p "$RUN_ROOT/output/$key"
      bash "$script" "$LAB" "$RUN_ROOT/output/$key" "$RECORDER" "$CANDIDATE" "$@"
      ;;
    replay-custom-provider-settings.sh)
      mkdir -p "$RUN_ROOT/output/$key"
      bash "$script" "$LAB" "$RUN_ROOT/output/$key" "$RECORDER" "$CANDIDATE" "$@"
      ;;
    replay-factory-source-control.sh)
      mkdir -p "$RUN_ROOT/output/$key"
      bash "$script" "$LAB" "$RUN_ROOT/output/$key" "$RECORDER" "$CANDIDATE" "$@"
      ;;
    replay-factory-provider-checks.sh)
      mkdir -p "$RUN_ROOT/output/$key"
      bash "$script" "$LAB" "$RUN_ROOT/output/$key" "$RECORDER" \
        "$RUN_ROOT/output/provider-check-fixture" "$CANDIDATE" "$@"
      ;;
    replay-gitlab-project-identities.sh)
      bash "$script" "$LAB" "$CANDIDATE" "$RUN_ROOT/output/gitlab-projects-fixture" "$@"
      ;;
    replay-gitlab-projects.sh)
      replay_gitlab_recording record-gitlab-projects.sh "$script" gitlab-projects-oracle \
        "$RUN_ROOT/output/gitlab-projects-fixture" "$RUN_ROOT/logs/$key.record.log"
      ;;
    replay-gitlab-status.sh)
      replay_gitlab_recording record-gitlab-status.sh "$script" gitlab-status-oracle \
        "$RUN_ROOT/output/gitlab-status-fixture" "$RUN_ROOT/logs/$key.record.log"
      ;;
    replay-integration-readiness-origin.sh)
      bash "$script" "$LAB" "$CANDIDATE" "$PARITY_DIR/integration-readiness-origin-recordings.json"
      ;;
    replay-integration-readiness.sh)
      local recording
      bash "$PARITY_DIR/record-integration-readiness.sh" "$LAB" "$RECORDER" >"$RUN_ROOT/logs/$key.record.log" 2>&1 || {
        tail -n 80 "$RUN_ROOT/logs/$key.record.log" >&2
        return 1
      }
      recording=$(tail -n 1 "$RUN_ROOT/logs/$key.record.log" | awk '{print $NF}')
      if [[ $recording != "$LAB/integration-readiness-oracle".* || ! -d $recording ]]; then
        printf 'Could not identify the isolated integration-readiness recording from %s\n' "$RUN_ROOT/logs/$key.record.log" >&2
        return 1
      fi
      bash "$script" "$recording" "$CANDIDATE"
      ;;
    replay-github-pat.sh)
      bash "$PARITY_DIR/record-github-pat.sh" "$LAB" "$RECORDER" >"$RUN_ROOT/logs/$key.record.log" 2>&1 || {
        tail -n 80 "$RUN_ROOT/logs/$key.record.log" >&2
        return 1
      }
      local recording
      recording=$(tail -n 1 "$RUN_ROOT/logs/$key.record.log" | awk '{print $NF}')
      bash "$script" "$recording" "$CANDIDATE"
      ;;
    replay-jira-platform-status.sh)
      bash "$PARITY_DIR/record-jira-platform-status.sh" "$LAB" "$RECORDER" "$RUN_ROOT/output/jira-platform-connect-fixture" >"$RUN_ROOT/logs/$key.record.log" 2>&1 || {
        tail -n 80 "$RUN_ROOT/logs/$key.record.log" >&2
        return 1
      }
      local recording
      recording=$(tail -n 1 "$RUN_ROOT/logs/$key.record.log" | awk '{print $NF}')
      if [[ $recording != "$LAB/jira-platform-status-oracle".* || ! -d $recording ]]; then
        printf 'Could not identify the isolated Jira platform status recording from %s\n' "$RUN_ROOT/logs/$key.record.log" >&2
        return 1
      fi
      RECORDER="$RECORDER" bash "$script" "$recording" "$RUN_ROOT/output/jira-platform-connect-fixture" "$CANDIDATE"
      ;;
    replay-gitlab-issue-read.sh)
      bash "$PARITY_DIR/record-gitlab-issue-read.sh" "$LAB" "$RECORDER" >"$RUN_ROOT/logs/$key.record.log" 2>&1 || {
        tail -n 80 "$RUN_ROOT/logs/$key.record.log" >&2
        return 1
      }
      local recording
      recording=$(tail -n 1 "$RUN_ROOT/logs/$key.record.log" | awk '{print $NF}')
      RECORDER="$RECORDER" bash "$script" "$recording" "$RUN_ROOT/output/gitlab-issue-read-fixture" "$CANDIDATE"
      ;;
    replay-gitlab-merge-request-read.sh)
      bash "$PARITY_DIR/record-gitlab-merge-request-read.sh" "$LAB" "$RECORDER" "$PARITY_DIR/gitlab-merge-request-read-fixture.rs" >"$RUN_ROOT/logs/$key.record.log" 2>&1 || {
        tail -n 80 "$RUN_ROOT/logs/$key.record.log" >&2
        return 1
      }
      local recording
      recording=$(tail -n 1 "$RUN_ROOT/logs/$key.record.log" | awk '{print $NF}')
      RECORDER="$RECORDER" bash "$script" "$recording" "$RUN_ROOT/output/gitlab-merge-request-read-fixture" "$CANDIDATE"
      ;;
    replay-gitlab-subscriptions.sh)
      bash "$PARITY_DIR/record-gitlab-subscriptions.sh" "$LAB" "$RECORDER" >"$RUN_ROOT/logs/$key.record.log" 2>&1 || {
        tail -n 80 "$RUN_ROOT/logs/$key.record.log" >&2
        return 1
      }
      local proof
      proof=$(tail -n 1 "$RUN_ROOT/logs/$key.record.log" | awk '{print $NF}')
      RECORDER="$RECORDER" bash "$script" "$proof" "$CANDIDATE"
      ;;
    replay-factory-work-item-patch.sh)
      bash "$script" "$LAB" "$RECORDER" "$CANDIDATE" "$FACTORY_FEED_CHECKS" "$@"
      ;;
    replay-provider-capability-source.sh)
      bash "$script"
      ;;
    replay-factory-tool-run.sh)
      bash "$script" "$LAB" "$CANDIDATE"
      ;;
    replay-whole-schema.sh)
      bash "$script" "$LAB"
      ;;
    replay-factory-sandbox-envs.sh)
      mkdir -p "$RUN_ROOT/output/$key"
      bash "$script" "$LAB" "$RUN_ROOT/output/$key" "$RECORDER" "$CANDIDATE" "$@"
      ;;
    replay-native-http.sh)
      bash "$script" "$LAB" "$RECORDER" "$CANDIDATE" "$DIOXUS_PUBLIC_DIR" "$@"
      ;;
    replay-session-rows.sh)
      SCARLETT_PARITY_SOURCE_CONTROL=github,gitlab \
        bash "$script" "$LAB" "$RECORDER" "$CANDIDATE" "$@"
      ;;
    replay-factory-legacy-reroute.sh)
      mkdir -p "$RUN_ROOT/output/$key"
      bash "$script" "$LAB" "$RUN_ROOT/output/$key"
      ;;
    run-factory-models-http-oracle.sh)
      case ${1:-} in
        --authenticated | --custom-provider-readiness) bash "$script" "$LAB" "$1" "$UNITS_TEST" ;;
        *) bash "$script" "$LAB" "$1" "$CANDIDATE" ;;
      esac
      ;;
    run-factory-request-gate-http-oracle.sh)
      bash "$script" "$LAB" "$CANDIDATE" "$ROUTE_GENERATOR" "$@"
      ;;
    run-factory-unknown-route-http-oracle.sh)
      bash "$script" "$LAB" "$CANDIDATE" "$DIOXUS_PUBLIC_DIR" "$@"
      ;;
    run-*-http-oracle.sh)
      bash "$script" "$LAB" "$CANDIDATE" "$@"
      ;;
    *)
      bash "$script" "$LAB" "$RECORDER" "$CANDIDATE" "$@"
      ;;
  esac
}

run_invocation() {
  local script=$1 label=$2
  shift 2
  local setup_log="$RUN_ROOT/logs/$label.setup.log"
  local run_log="$RUN_ROOT/logs/$label.log"
  local setup_rc=0 run_rc=0
  invocations=$((invocations + 1))
  stop_server
  if [[ ${script##*/} == replay-*.sh ]]; then
    reset_database >"$setup_log" 2>&1 || setup_rc=$?
    if ((setup_rc == 0)) && ! grep -Fq 'project-storage-fixtures.sql' "$script"; then
      psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f "$PARITY_DIR/project-storage-fixtures.sql" >>"$setup_log" 2>&1 || setup_rc=$?
    fi
  fi
  # HTTP oracles start their own Postgres on the shared port, so the template server must not hold it.
  if [[ ${script##*/} == run-*-http-oracle.sh ]]; then
    pg_ctl -D "$pgdata" -w stop -m fast >/dev/null 2>&1 || true
    run_case "$script" "$label" "$@" >"$run_log" 2>&1 || run_rc=$?
    stop_server
    start_template_server || { printf 'FATAL: could not restart the template Postgres after %s.\n' "$label" >&2; exit 1; }
  else
    run_case "$script" "$label" "$@" >"$run_log" 2>&1 || run_rc=$?
    stop_server
  fi
  # Keep each invocation's full stdout+stderr beyond the run workspace's cleanup.
  cp -- "$setup_log" "$REPLAY_LOGS/$label.setup.log" 2>/dev/null || true
  cp -- "$run_log" "$REPLAY_LOGS/$label.run.log" 2>/dev/null || true
  if ((setup_rc == 0 && run_rc == 0)); then
    printf 'PASS %s\n' "$label"
    printf '%s\tPASS\t0\n' "$label" >>"$summary"
    passed=$((passed + 1))
  else
    printf 'FAIL %s (setup=%s run=%s)\n' "$label" "$setup_rc" "$run_rc"
    printf '%s\tFAIL\tsetup=%s run=%s\n' "$label" "$setup_rc" "$run_rc" >>"$summary"
    ((setup_rc == 0)) || { printf '%s setup output:\n' "$label"; tail -n 40 "$setup_log"; }
    ((run_rc == 0)) || { printf '%s replay output:\n' "$label"; tail -n 200 "$run_log"; }
    failed=$((failed + 1))
  fi
}

prepare_template || {
  printf 'FATAL: could not prepare the shipped application schema/fixture template.\n' >&2
  tail -n 80 "$RUN_ROOT/schema-warmup.log" "$RUN_ROOT/postgres.log" 2>/dev/null >&2 || true
  exit 1
}

mapfile -d '' -t scripts < <(git -C "$REPO" ls-files -z -- 'rust/parity/replay-*.sh' 'rust/parity/run-*-http-oracle.sh')
if ((${#scripts[@]} == 0)); then
  printf 'No checked-in replay or HTTP oracle scripts found.\n' >&2
  exit 2
fi
selected_count=0
for rel in "${scripts[@]}"; do
  base=${rel##*/}
  if [[ -z $REPLAY_ONLY || ",$REPLAY_ONLY," == *,"$base",* ]]; then
    selected_count=$((selected_count + 1))
  fi
done
if ((selected_count == 0)); then
  printf 'No checked-in replay or oracle scripts match SCARLETT_REPLAY_ONLY=%s\n' "$REPLAY_ONLY" >&2
  exit 2
fi
for rel in "${scripts[@]}"; do
  base=${rel##*/}
  if [[ -n $REPLAY_ONLY && ",$REPLAY_ONLY," != *,"$base",* ]]; then
    continue
  fi
  script="$REPO/$rel"
  case $base in
    run-factory-models-http-oracle.sh)
      run_invocation "$script" "${base%.sh}-models" --models-http
      run_invocation "$script" "${base%.sh}-custom-provider" --custom-provider-http
      run_invocation "$script" "${base%.sh}-authenticated" --authenticated
      run_invocation "$script" "${base%.sh}-custom-provider-readiness" --custom-provider-readiness
      ;;
    *)
      run_invocation "$script" "${base%.sh}"
      case $base in
        replay-factory-intake-dry-run.sh)
          run_invocation "$script" "${base%.sh}-test" test
          ;;
        replay-factory-intake-order.sh)
          run_invocation "$script" "${base%.sh}-catalog" --catalog
          ;;
      esac
      ;;
  esac
done

printf '\nSummary: %d checked-in replay and oracle scripts, %d invocations, %d passed, %d failed.\n' \
  "${#scripts[@]}" "$invocations" "$passed" "$failed"
printf 'Detailed summary: %s\n' "$summary"
((failed == 0))
INNER
