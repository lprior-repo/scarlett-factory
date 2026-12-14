#!/usr/bin/env bash
set -uo pipefail

repo=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd -P)
tmp_root=${TMPDIR:-$HOME/.cache/tmp}
mkdir -p -- "$tmp_root"
tmp_root=$(cd -- "$tmp_root" && pwd -P)
case "$tmp_root" in
  /tmp|/tmp/*)
    printf 'TMPDIR must be disk-backed, not /tmp: %s\n' "$tmp_root" >&2
    exit 2
    ;;
esac
log_root=$(mktemp -d "$tmp_root/scarlett-native-checks.XXXXXX")

for name in SCARLETT_CARGO SCARLETT_RUSTC MASTRA_EMBED_MODEL_DIR MASTRA_EMBED_ORT_DYLIB MASTRACODE_UI_DIST; do
  [[ -n ${!name:-} ]] || {
    printf 'Set %s before running native checks.\n' "$name" >&2
    exit 2
  }
done
[[ -d $MASTRA_EMBED_MODEL_DIR ]] || {
  printf 'MASTRA_EMBED_MODEL_DIR is not a directory: %s\n' "$MASTRA_EMBED_MODEL_DIR" >&2
  exit 2
}
for executable in "$SCARLETT_CARGO" "$SCARLETT_RUSTC"; do
  [[ -x $executable ]] || {
    printf 'Not executable: %s\n' "$executable" >&2
    exit 2
  }
done
[[ -f $MASTRA_EMBED_ORT_DYLIB ]] || {
  printf 'MASTRA_EMBED_ORT_DYLIB is not a file: %s\n' "$MASTRA_EMBED_ORT_DYLIB" >&2
  exit 2
}
[[ $MASTRACODE_UI_DIST = /* && -d $MASTRACODE_UI_DIST ]] || {
  printf 'MASTRACODE_UI_DIST must be an existing absolute release bundle directory: %s\n' "$MASTRACODE_UI_DIST" >&2
  exit 2
}
MASTRACODE_UI_DIST=$(cd -- "$MASTRACODE_UI_DIST" && pwd -P)
export MASTRA_EMBED_MODEL_DIR MASTRA_EMBED_ORT_DYLIB MASTRACODE_UI_DIST
export SCARLETT_CARGO SCARLETT_RUSTC RUSTC_WRAPPER='' RUSTC_WORKSPACE_WRAPPER=''
SCARLETT_RUSTDOC=${SCARLETT_RUSTDOC:-$(dirname -- "$SCARLETT_RUSTC")/rustdoc}
[[ -x $SCARLETT_RUSTDOC ]] || {
  printf 'Pinned rustdoc is not executable: %s\n' "$SCARLETT_RUSTDOC" >&2
  exit 2
}
export SCARLETT_RUSTDOC RUSTDOC="$SCARLETT_RUSTDOC"
cargo_home=${CARGO_HOME:-$HOME/.cargo}
[[ -d $cargo_home ]] || {
  printf 'CARGO_HOME is not a directory: %s\n' "$cargo_home" >&2
  exit 2
}
CARGO_HOME=$(cd -- "$cargo_home" && pwd -P)
export CARGO_HOME
export SCARLETT_NATIVE_CHECKS_LOG_ROOT="$log_root"

if ! "$SCARLETT_CARGO" --version >"$log_root/toolchain.log" 2>&1 ||
  ! "$SCARLETT_RUSTC" --version >>"$log_root/toolchain.log" 2>&1 ||
  ! "$SCARLETT_RUSTDOC" --version >>"$log_root/toolchain.log" 2>&1; then
  cat "$log_root/toolchain.log" >&2
  printf 'Could not inspect the configured Rust toolchain.\nEvidence directory: %s\n' "$log_root" >&2
  exit 2
fi
if ! rg -q '^cargo 1\.97\.1([[:space:]]|$)' "$log_root/toolchain.log" ||
  ! rg -q '^rustc 1\.97\.1([[:space:]]|$)' "$log_root/toolchain.log" ||
  ! rg -q '^rustdoc 1\.97\.1([[:space:]]|$)' "$log_root/toolchain.log"; then
  cat "$log_root/toolchain.log" >&2
  printf 'SCARLETT_CARGO and SCARLETT_RUSTC must both be Rust 1.97.1.\nEvidence directory: %s\n' "$log_root" >&2
  exit 2
fi

fetch_failed=${SCARLETT_NATIVE_CHECKS_FETCH_FAILED:-0}
if [[ ${SCARLETT_NATIVE_CHECKS_NETNS:-} != yes ]]; then
  mapfile -d '' manifests < <(
    find "$repo/rust" -type d -name vendor -prune -o -type f -name Cargo.toml -print0 | sort -z
  )
  (( ${#manifests[@]} > 0 )) || {
    printf 'No Rust Cargo manifests were found.\nEvidence directory: %s\n' "$log_root" >&2
    exit 2
  }
  printf 'manifest\tstatus\texit\tlog\n' >"$log_root/fetch.tsv"
  for manifest in "${manifests[@]}"; do
    relative=${manifest#"$repo/"}
    name=${relative//\//_}
    log="$log_root/$name.fetch.log"
    if RUSTC="$SCARLETT_RUSTC" RUSTC_WRAPPER='' RUSTC_WORKSPACE_WRAPPER='' \
      "$SCARLETT_CARGO" fetch --locked --manifest-path "$manifest" >"$log" 2>&1; then
      status=PASS
      exit_status=0
    else
      exit_status=$?
      status=FAIL
      fetch_failed=$((fetch_failed + 1))
      tail -n 60 "$log" >&2 || true
    fi
    printf '%s\t%s\t%s\t%s\n' "$relative" "$status" "$exit_status" "$log" >>"$log_root/fetch.tsv"
    printf 'FETCH %s %s exit=%s\n' "$status" "$relative" "$exit_status"
  done
fi

if [[ ${SCARLETT_NATIVE_CHECKS_NETNS:-} != yes ]]; then
  command -v bwrap >/dev/null 2>&1 || {
    printf 'bwrap is required to isolate the disposable PostgreSQL network namespace.\n' >&2
    exit 2
  }
  command -v socat >/dev/null 2>&1 || {
    printf 'socat is required to bridge the isolated Rig smoke test to the loopback provider.\n' >&2
    exit 2
  }
  provider_socket="$log_root/rig-provider.sock"
  socat "UNIX-LISTEN:$provider_socket,fork,reuseaddr" TCP:127.0.0.1:11001 \
    >"$log_root/rig-provider-host-bridge.log" 2>&1 &
  provider_bridge_pid=$!
  cleanup_provider_bridge() {
    kill "$provider_bridge_pid" >/dev/null 2>&1 || true
    wait "$provider_bridge_pid" >/dev/null 2>&1 || true
    rm -f -- "$provider_socket"
  }
  trap cleanup_provider_bridge EXIT
  trap 'exit 130' INT
  trap 'exit 143' TERM
  for _ in {1..100}; do
    [[ -S $provider_socket ]] && break
    kill -0 "$provider_bridge_pid" 2>/dev/null || {
      tail -n 40 "$log_root/rig-provider-host-bridge.log" >&2 || true
      exit 2
    }
    sleep 0.05
  done
  [[ -S $provider_socket ]] || {
    printf 'Loopback provider bridge did not create its socket.\n' >&2
    exit 2
  }
  cargo_home=${CARGO_HOME:-$HOME/.cargo}
  [[ -d $cargo_home ]] || {
    printf 'CARGO_HOME is not a directory: %s\n' "$cargo_home" >&2
    exit 2
  }
  cargo_home=$(cd -- "$cargo_home" && pwd -P)
  export CARGO_HOME="$cargo_home"
  target_dir=${CARGO_TARGET_DIR:-"$tmp_root/scarlett-native-checks-target"}
  mkdir -p -- "$target_dir"
  target_dir=$(cd -- "$target_dir" && pwd -P)
  export CARGO_TARGET_DIR="$target_dir"
  mkdir -p -- "$tmp_root/scarlett-native-checks-home"
  bwrap_args=(
    --unshare-net --unshare-pid --die-with-parent
    --ro-bind / / --bind "$tmp_root" "$tmp_root" --bind "$tmp_root" /tmp
    --proc /proc --dev /dev
    --setenv HOME "$tmp_root/scarlett-native-checks-home"
    --setenv TMPDIR "$tmp_root"
    --setenv SCARLETT_NATIVE_CHECKS_NETNS yes
    --setenv SCARLETT_NATIVE_CHECKS_LOG_ROOT "$log_root"
    --setenv SCARLETT_NATIVE_CHECKS_PROVIDER_SOCKET "$provider_socket"
    --setenv CARGO_NET_OFFLINE true
  )
  if [[ $cargo_home != "$tmp_root" && $cargo_home != "$tmp_root"/* ]]; then
    bwrap_args+=(--bind "$cargo_home" "$cargo_home")
  fi
  if [[ $target_dir != "$tmp_root" && $target_dir != "$tmp_root"/* ]]; then
    [[ $tmp_root != "$target_dir"/* ]] || {
      printf 'CARGO_TARGET_DIR may not contain TMPDIR: %s\n' "$target_dir" >&2
      exit 2
    }
    bwrap_args+=(--bind "$target_dir" "$target_dir")
  fi
  export SCARLETT_NATIVE_CHECKS_FETCH_FAILED="$fetch_failed"
  bwrap "${bwrap_args[@]}" -- /bin/bash "$repo/rust/parity/run-native-checks.sh" "$@"
  status=$?
  cleanup_provider_bridge
  trap - EXIT INT TERM
  exit "$status"
fi

log_root=${SCARLETT_NATIVE_CHECKS_LOG_ROOT:?missing evidence directory}

fail() {
  printf '%s\n' "$*" >&2
  printf 'Evidence directory: %s\n' "$log_root" >&2
  exit 2
}

fetch_failed=${SCARLETT_NATIVE_CHECKS_FETCH_FAILED:-0}

for tool in initdb pg_ctl createdb dropdb pg_isready; do
  command -v "$tool" >/dev/null 2>&1 || fail "Required PostgreSQL tool is unavailable: $tool"
done
if pg_isready -h 127.0.0.1 -p 54339 >/dev/null 2>&1; then
  fail 'Port 54339 is already accepting PostgreSQL connections; refusing to reuse it.'
fi

lab=$(mktemp -d "$tmp_root/scarlett-native-checks-pg.XXXXXX")
pgdata="$lab/pgdata"
pgsock="$lab/pgsock"
extension_path=
if [[ -n ${SCARLETT_PGVECTOR_EXTENSION_DIR:-} || -n ${SCARLETT_PGVECTOR_LIBRARY:-} ]]; then
  [[ -n ${SCARLETT_PGVECTOR_EXTENSION_DIR:-} && -n ${SCARLETT_PGVECTOR_LIBRARY:-} ]] ||
    fail 'Set both SCARLETT_PGVECTOR_EXTENSION_DIR and SCARLETT_PGVECTOR_LIBRARY.'
  [[ -f $SCARLETT_PGVECTOR_EXTENSION_DIR/vector.control && -f $SCARLETT_PGVECTOR_LIBRARY ]] ||
    fail 'The supplied pgvector control files or shared library are unavailable.'
  extension_path="$lab/extensions"
  mkdir -p -- "$extension_path/extension"
  cp -- "$SCARLETT_PGVECTOR_EXTENSION_DIR"/vector.control \
    "$SCARLETT_PGVECTOR_EXTENSION_DIR"/vector--*.sql "$extension_path/extension/"
  sed '/^module_pathname[[:space:]]*=/d' "$extension_path/extension/vector.control" \
    >"$extension_path/extension/vector.control.tmp"
  printf "module_pathname = '%s'\n" "$SCARLETT_PGVECTOR_LIBRARY" \
    >>"$extension_path/extension/vector.control.tmp"
  mv -- "$extension_path/extension/vector.control.tmp" "$extension_path/extension/vector.control"
fi
mkdir -p -- "$pgsock"
pg_started=0
provider_bridge_pid=
cleanup() {
  if [[ -n $provider_bridge_pid ]]; then
    kill "$provider_bridge_pid" >/dev/null 2>&1 || true
    wait "$provider_bridge_pid" >/dev/null 2>&1 || true
  fi
  if (( pg_started )); then
    pg_ctl -D "$pgdata" -w stop -m fast >"$log_root/postgres-stop.log" 2>&1 || true
  fi
  rm -rf -- "$lab"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

initdb -D "$pgdata" --auth=trust --username=factory --no-locale --encoding=UTF8 >"$log_root/initdb.log" 2>&1 || {
  cat "$log_root/initdb.log" >&2
  fail 'Could not initialize disposable PostgreSQL.'
}
pg_ctl -D "$pgdata" -w -t 30 \
  -o "-h 127.0.0.1 -p 54339 -k $pgsock -c listen_addresses=127.0.0.1${extension_path:+ -c extension_control_path=$extension_path:\\\$system}" \
  -l "$log_root/postgres.log" start >"$log_root/pg-start.log" 2>&1 || {
  cat "$log_root/pg-start.log" >&2
  cat "$log_root/postgres.log" >&2
  fail 'Could not start disposable PostgreSQL on port 54339.'
}
pg_started=1
if [[ -n $extension_path ]]; then
  psql --host=127.0.0.1 --port=54339 --username=factory --set ON_ERROR_STOP=1 --dbname=postgres \
    --command='CREATE EXTENSION vector' \
    --command='CREATE EXTENSION pgcrypto' \
    >"$log_root/extension-smoke.log" 2>&1 || {
    cat "$log_root/extension-smoke.log" >&2
    fail 'Could not create pgvector and system pgcrypto in the disposable cluster.'
  }
fi

export PGHOST=127.0.0.1 PGPORT=54339 PGUSER=factory PGPASSWORD=factory
export SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_PG_PORT=54339
export SCARLETT_PARITY_RECONCILE_DB=yes
export SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes
export SCARLETT_PG_TEST_DISPOSABLE=yes SCARLETT_PG_TEST_PORT=54339
export SCARLETT_PG_TEST_SOCKET_DIR="$pgsock"
export SCARLETT_PG_TEST_USER=factory SCARLETT_PG_TEST_PASSWORD=factory
export TZ=UTC PGOPTIONS='-c timezone=UTC'
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-"$tmp_root/scarlett-native-checks-target"}
export MASTRA_EMBED_ORT_DYLIB
export SCARLETT_RIG_BASE_URL=http://127.0.0.1:11001/v1
export SCARLETT_RIG_API_KEY=scarlett-native-checks
provider_socket=${SCARLETT_NATIVE_CHECKS_PROVIDER_SOCKET:?missing loopback provider socket}
[[ -S $provider_socket ]] || fail "Loopback provider socket is unavailable: $provider_socket"
socat -d -d TCP-LISTEN:11001,bind=127.0.0.1,reuseaddr,fork "UNIX-CONNECT:$provider_socket" \
  >"$log_root/rig-provider-sandbox-bridge.log" 2>&1 &
provider_bridge_pid=$!
for _ in {1..100}; do
  kill -0 "$provider_bridge_pid" 2>/dev/null || {
    tail -n 40 "$log_root/rig-provider-sandbox-bridge.log" >&2 || true
    fail 'Could not start the isolated loopback provider bridge.'
  }
  rg -q 'listening on AF=2 127\.0\.0\.1:11001' "$log_root/rig-provider-sandbox-bridge.log" && break
  sleep 0.05
done
rg -q 'listening on AF=2 127\.0\.0\.1:11001' "$log_root/rig-provider-sandbox-bridge.log" || fail 'Isolated provider bridge did not bind loopback port 11001.'
no_node_bin="$tmp_root/scarlett-native-checks-no-node"
mkdir -p -- "$no_node_bin"
false_bin=$(command -v false) || fail 'false executable is unavailable.'
for tool in node nodejs npm npx; do
  ln -sf -- "$false_bin" "$no_node_bin/$tool"
done
export PATH="$no_node_bin:$PATH"

databases=(
  scarlett_rust_parity
  scarlett_pg_test
  scarlett_pg_workflow_test
  factory_open_runs_disposable
  scarlett_custom_provider_readiness
  scarlett_credential_reads
  scarlett_session_policy
  scarlett_reconcile
)
db_url() { printf 'postgres://factory:factory@127.0.0.1:54339/%s' "$1"; }
db_url_without_password() { printf 'postgres://factory@127.0.0.1:54339/%s' "$1"; }
reset_databases() {
  local database
  for database in "${databases[@]}"; do
    dropdb --maintenance-db=postgres --if-exists --force "$database" >>"$log_root/postgres-databases.log" 2>&1 || return
    createdb --maintenance-db=postgres "$database" >>"$log_root/postgres-databases.log" 2>&1 || return
  done
}
reset_databases || {
  cat "$log_root/postgres-databases.log" >&2
  fail 'Could not prepare isolated test databases.'
}
ln -s .s.PGSQL.54339 "$pgsock/.s.PGSQL.5432"

export DATABASE_URL=$(db_url_without_password scarlett_rust_parity)
export RECONCILE_DATABASE_URL=$(db_url_without_password scarlett_reconcile)
export SCARLETT_PARITY_DB=scarlett_rust_parity
export SCARLETT_PG_TEST_URL=$(db_url scarlett_pg_test)
export SCARLETT_PG_WORKFLOW_TEST_URL=$(db_url scarlett_pg_workflow_test)
export SCARLETT_CUSTOM_PROVIDER_READINESS_DB=$(db_url scarlett_custom_provider_readiness)
export SCARLETT_CREDENTIAL_READ_DB=$(db_url scarlett_credential_reads)
export SCARLETT_SESSION_POLICY_DISPOSABLE_DB=yes
export SCARLETT_SESSION_POLICY_TEST_URL=$(db_url scarlett_session_policy)
export PG_URL="$SCARLETT_PG_WORKFLOW_TEST_URL"
export SCARLETT_GATEWAY_CATALOG_ORACLE="$repo/rust/parity/factory-gateway-catalog-receipts.json"
export SCARLETT_REASONING_RECEIPTS="$repo/rust/parity/factory-model-reasoning-oracle.json"

mapfile -d '' manifests < <(
  find "$repo/rust" -type d -name vendor -prune -o -type f -name Cargo.toml -print0 | sort -z
)
total=${#manifests[@]}
(( total > 0 )) || fail 'No Rust Cargo manifests were found.'

passed=0
failed=0
total_passed=0
total_failed=0
total_ignored=0
total_measured=0
total_filtered=0
total_suites=0
printf 'Toolchain: %s\n' "$(tr '\n' ' ' <"$log_root/toolchain.log")"
printf 'Manifest count: %s\n' "$total"
printf 'PostgreSQL: %s\n' "$DATABASE_URL"
printf 'ORT shared library: %s\n' "$MASTRA_EMBED_ORT_DYLIB"
if [[ -n $extension_path ]]; then
  printf 'pgvector extension files: %s\n' "$SCARLETT_PGVECTOR_EXTENSION_DIR"
  printf 'pgvector shared library: %s\n' "$SCARLETT_PGVECTOR_LIBRARY"
fi
printf 'Cargo target directory: %s\n' "$CARGO_TARGET_DIR"
printf 'Per-manifest logs: %s\n' "$log_root"
printf 'Results: %s/results.tsv\n' "$log_root"
printf 'manifest\tstatus\texit\tsuites\tpassed\tfailed\tignored\tmeasured\tfiltered\tlog\n' >"$log_root/results.tsv"

for manifest in "${manifests[@]}"; do
  relative=${manifest#"$repo/"}
  name=${relative#rust/}
  name=${name%/Cargo.toml}
  log="$log_root/${name//\//_}.log"
  if ! reset_databases; then
    cat "$log_root/postgres-databases.log" >&2
    fail "Could not reset databases before $relative."
  fi

  printf 'RUN %s\n' "$relative"
  if [[ $relative == rust/static-ui-smoke/Cargo.toml ]]; then
    if RUSTC="$SCARLETT_RUSTC" \
      RUSTDOC="$SCARLETT_RUSTDOC" \
      RUSTC_WRAPPER='' \
      RUSTC_WORKSPACE_WRAPPER='' \
      CARGO_NET_OFFLINE=true \
      "$SCARLETT_CARGO" run --locked --manifest-path "$manifest" -- "$MASTRACODE_UI_DIST" >"$log" 2>&1; then
      exit_status=0
    else
      exit_status=$?
    fi
    case_suites=1
    case_passed=0
    case_failed=1
    case_ignored=0
    case_measured=0
    case_filtered=0
    if (( exit_status == 0 )) && rg -Fxq 'Verified zero body bytes on the wire for all six HEAD requests.' "$log"; then
      case_passed=1
      case_failed=0
    fi
  elif RUSTC="$SCARLETT_RUSTC" \
    RUSTDOC="$SCARLETT_RUSTDOC" \
    RUSTC_WRAPPER='' \
    RUSTC_WORKSPACE_WRAPPER='' \
    DATABASE_URL="$DATABASE_URL" \
    SCARLETT_PG_TEST_URL="$SCARLETT_PG_TEST_URL" \
    SCARLETT_PG_WORKFLOW_TEST_URL="$SCARLETT_PG_WORKFLOW_TEST_URL" \
    MASTRA_EMBED_ORT_DYLIB="$MASTRA_EMBED_ORT_DYLIB" \
    MASTRA_EMBED_MODEL_DIR="$MASTRA_EMBED_MODEL_DIR" \
    "$SCARLETT_CARGO" test --locked --no-fail-fast --manifest-path "$manifest" -- --include-ignored --test-threads=1 >"$log" 2>&1; then
    exit_status=0
  else
    exit_status=$?
  fi

  if [[ $relative != rust/static-ui-smoke/Cargo.toml ]]; then
  read -r case_suites case_passed case_failed case_ignored case_measured case_filtered < <(
    awk '
      /^test result:/ {
        suites++
        for (i = 1; i <= NF; i++) {
          if ($i == "passed;") passed += $(i - 1)
          if ($i == "failed;") failed += $(i - 1)
          if ($i == "ignored;") ignored += $(i - 1)
          if ($i == "measured;") measured += $(i - 1)
          if ($i == "filtered" && $(i + 1) == "out;") filtered += $(i - 1)
        }
      }
      END { printf "%d %d %d %d %d %d\n", suites, passed, failed, ignored, measured, filtered }
    ' "$log"
  )
  fi
  total_suites=$((total_suites + case_suites))
  total_passed=$((total_passed + case_passed))
  total_failed=$((total_failed + case_failed))
  total_ignored=$((total_ignored + case_ignored))
  total_measured=$((total_measured + case_measured))
  total_filtered=$((total_filtered + case_filtered))

  if (( exit_status == 0 && case_suites > 0 && case_failed == 0 && case_ignored == 0 && case_filtered == 0 )); then
    passed=$((passed + 1))
    status=PASS
  else
    failed=$((failed + 1))
    status=FAIL
    tail -n 80 "$log" >&2 || true
  fi
  printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' \
    "$relative" "$status" "$exit_status" "$case_suites" "$case_passed" "$case_failed" \
    "$case_ignored" "$case_measured" "$case_filtered" "$log" >>"$log_root/results.tsv"
  printf '%s %s: exit=%s suites=%s passed=%s failed=%s ignored=%s measured=%s filtered=%s\n' \
    "$status" "$relative" "$exit_status" "$case_suites" "$case_passed" "$case_failed" \
    "$case_ignored" "$case_measured" "$case_filtered"
done

printf 'RESULT manifests=%s passed=%s failed=%s suites=%s tests_passed=%s tests_failed=%s ignored=%s measured=%s filtered=%s logs=%s\n' \
  "$total" "$passed" "$failed" "$total_suites" "$total_passed" "$total_failed" \
  "$total_ignored" "$total_measured" "$total_filtered" "$log_root"
(( failed == 0 && total_ignored == 0 && total_filtered == 0 ))
