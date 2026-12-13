slice_lab_init() {
  local slice=$1 default_port=$2 default_pg_port=$3 binary
  target=${CARGO_TARGET_DIR:-"$repo/target"}
  app_bin=${SCARLETT_NATIVE_BINARY:-"$target/debug/dev"}
  loop_bin=${SCARLETT_LOOPBACK_BINARY:-"$target/debug/examples/serve"}
  runner=${SCARLETT_REPLAY_BIN:-"$target/debug/replay-runner-rs"}
  ui_dist=${MASTRACODE_UI_DIST:-}
  lab=${LAB:-$(mktemp -d "${TMPDIR:-/tmp}/${slice}.XXXXXX")}
  port=${SCARLETT_REPLAY_PORT:-$default_port}
  pg_port=${SCARLETT_REPLAY_PG_PORT:-$default_pg_port}
  db="postgres://factory:factory@127.0.0.1:$pg_port/scarlett_rust_parity"
  app_pid=
  loop_pid=
  loopback=
  status=0

  local binaries=("$app_bin")
  if [[ ${4:-replay} == replay ]]; then binaries+=("$loop_bin" "$runner"); fi
  for binary in "${binaries[@]}"; do
    [[ -x $binary ]] || { printf 'Missing executable: %s\n' "$binary" >&2; return 2; }
  done
  [[ -z $ui_dist || -f $ui_dist/index.html ]] || { printf 'Missing UI index.html: %s\n' "$ui_dist" >&2; return 2; }

  [[ ! -e $lab/pgdata ]] || { printf "Refusing to reuse PostgreSQL data in %s\n" "$lab" >&2; return 2; }
  mkdir -p "$lab/pgsock" "$lab/pghome" "$lab/cargo-home" "$lab/app"
  mkdir -p "$lab/bin"
  ln -s "$(type -P kill)" "$lab/bin/kill"
  trap slice_lab_cleanup EXIT
}

slice_lab_stop_app() {
  if [[ -n ${app_pid:-} ]]; then
    if kill -0 -- "-$app_pid" 2>/dev/null; then
      kill -TERM -- "-$app_pid" 2>/dev/null || true
    fi
    wait "$app_pid" 2>/dev/null || true
  fi
  app_pid=
}

slice_lab_cleanup() {
  slice_lab_stop_app
  if [[ -n ${loop_pid:-} ]]; then
    kill -TERM "$loop_pid" 2>/dev/null || true
    wait "$loop_pid" 2>/dev/null || true
  fi
  if [[ -d ${lab:-}/pgdata ]]; then
    pg_ctl -D "$lab/pgdata" -w stop -m fast >/dev/null 2>&1 || true
  fi
}

slice_lab_start_db() {
  initdb -D "$lab/pgdata" --auth=trust --username=factory >/dev/null
  pg_ctl -D "$lab/pgdata" -w -t 30 \
    -o "-h 127.0.0.1 -p $pg_port -k $lab/pgsock" -l "$lab/pg.log" start >/dev/null
  createdb -h 127.0.0.1 -p "$pg_port" -U factory scarlett_rust_parity
}

slice_lab_start_loopback() {
  local fixtures=$1
  [[ $fixtures == /* ]] || fixtures="$repo/rust/parity/$fixtures"
  : >"$lab/loopback.log"
  env -i PATH=/usr/bin:/bin HOME="$lab/pghome" TMPDIR="$lab" \
    MASTRA_SKIP_DOTENV=1 MASTRA_OFFLINE=true \
    "$loop_bin" "$fixtures" >"$lab/loopback.log" 2>&1 &
  loop_pid=$!
  for _ in $(seq 1 100); do
    loopback=$(sed -n 's/^loopback-model-rs listening on \(http[^ ]*\) with.*/\1/p' "$lab/loopback.log")
    [[ -n $loopback ]] && break
    sleep .05
  done
  [[ -n $loopback ]] || { cat "$lab/loopback.log" >&2; return 1; }
}

slice_lab_native_env() {
  local rustup_home
  rustup_home=$(rustup show home)
  native_env=(
    PATH="$lab/bin"
    HOME="$lab/pghome"
    CARGO_HOME="$lab/cargo-home"
    RUSTUP_HOME="$rustup_home"
    TMPDIR="$lab"
    MASTRA_SKIP_DOTENV=1
    MASTRA_OFFLINE=true
    DATABASE_URL="$db"
    SCARLETT_PARITY_DISPOSABLE_DB=yes
    SCARLETT_PARITY_NATIVE_ONLY=yes
    SCARLETT_PARITY_ORIGINAL_ROOT="$lab/app"
    FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
    PORT="$port"
    HOST=127.0.0.1
    SCARLETT_TURN_PROVIDER_URL="$loopback/v1"
    SCARLETT_TURN_PROVIDER_KEY=synthetic-fixture-key
    SCARLETT_TURN_MODEL=loopback-replay
    SCARLETT_TURN_INSTRUCTIONS=
    RUST_LOG=warn
  )
  if [[ -n $ui_dist ]]; then
    native_env+=("MASTRACODE_UI_DIST=$ui_dist")
  fi
  if [[ ${SLAB_ENABLE_SANDBOX:-0} == 1 ]]; then
    native_env+=(
      "SCARLETT_SANDBOX_WORKTREE=$SCARLETT_SANDBOX_WORKTREE"
      "SCARLETT_SANDBOX_TEMP=$SCARLETT_SANDBOX_TEMP"
      "SCARLETT_CARGO=$SCARLETT_CARGO"
      "SCARLETT_RUSTC=$SCARLETT_RUSTC"
    )
  fi
}

slice_lab_run_replay() {
  local session=$1 approved=$2 timeout_ms=$3
  shift 3
  slice_lab_native_env
  if env -i "${native_env[@]}" "$runner" \
    --base-url "http://127.0.0.1:$port" \
    --db-url "$db" \
    --server-command "$app_bin" \
    --workdir "$lab/app" \
    --sql "SELECT id, role, type, content FROM mastra_messages WHERE thread_id='$session' ORDER BY \"createdAt\", id" \
    --prepare-path /api/agent-controller/code/sessions \
    --prepare-body "{\"sessionId\":\"$session\",\"resourceId\":\"local\",\"threadId\":\"$session\"}" \
    --intake-path "/api/agent-controller/code/sessions/$session/messages" \
    --intake-body '{"message":"Run the locked test."}' \
    --stream-path "/api/agent-controller/code/sessions/$session/stream" \
    --approval-path "/api/agent-controller/code/sessions/$session/tool-approval" \
    --approval-body "{\"toolCallId\":\"\$event\",\"approved\":$approved}" \
    --read-path "/api/agent-controller/code/sessions/$session/threads/$session/messages" \
    --tool-call-event tool_start \
    --approval-event tool_end \
    --stream-end-type agent_end \
    --stream-timeout-ms "$timeout_ms" \
    "$@" >"$lab/report.json"; then
    status=0
  else
    status=$?
  fi
  jq -e --argjson approved "$approved" '
    .passed == true and any(.steps[] | select(.step == "assert_approval_decision_event") | .receipts[].data | fromjson;
      .type == "tool_end" and .isError == false and
      (if $approved then .result.status == "succeeded" and .result.exit_code == 0 else .denied == true end))
  ' "$lab/report.json" >/dev/null || status=1
  jq -c '{passed, steps: [.steps[] | {step, outcome, error}]}' "$lab/report.json" 2>/dev/null || cat "$lab/report.json"
  printf 'lab=%s report=%s\n' "$lab" "$lab/report.json"
}

slice_lab_start_app() {
  local keep_port=$port
  (cd "$lab/app" && exec setsid env -i "${native_env[@]}" "$app_bin") >>"$lab/app.log" 2>&1 &
  app_pid=$!
  for _ in $(seq 1 300); do
    curl -fsS --max-time 1 "http://127.0.0.1:$keep_port/health" >/dev/null 2>&1 && break
    kill -0 "$app_pid" 2>/dev/null || { cat "$lab/app.log" >&2; return 1; }
    sleep .1
  done
  curl -fsS --max-time 1 "http://127.0.0.1:$keep_port/health" >/dev/null || { cat "$lab/app.log" >&2; return 1; }
  printf 'ready http://127.0.0.1:%s lab=%s\n' "$keep_port" "$lab"
}

slice_lab_keep() {
  slice_lab_native_env
  slice_lab_start_app
  while :; do sleep 2; done
}

slice_lab_setup_sandbox() {
  local cargo_toolchain=${SCARLETT_CARGO_TOOLCHAIN:-1.97.1}
mkdir -p "$lab/temp" "$lab/worktree/approved-tool-fixture/src"
cat >"$lab/worktree/Cargo.toml" <<'EOF'
[workspace]
resolver = "2"
members = ["approved-tool-fixture"]
EOF
cat >"$lab/worktree/approved-tool-fixture/Cargo.toml" <<'EOF'
[package]
name = "approved_tool_fixture"
version = "0.1.0"
edition = "2021"
EOF
cat >"$lab/worktree/approved-tool-fixture/src/lib.rs" <<'EOF'
#[test]
fn harmless_fixture_passes() {
    assert_eq!(2 + 2, 4);
}
EOF
cat >"$lab/worktree/Cargo.lock" <<'EOF'
version = 4

[[package]]
name = "approved_tool_fixture"
version = "0.1.0"
EOF

export SCARLETT_SANDBOX_WORKTREE="$lab/worktree"
export SCARLETT_SANDBOX_TEMP="$lab/temp"
export SCARLETT_CARGO="$(rustup which --toolchain "$cargo_toolchain" cargo)"
export SCARLETT_RUSTC="$(rustup which --toolchain "$cargo_toolchain" rustc)"
export SLAB_ENABLE_SANDBOX=1

env -i PATH=/usr/bin:/bin HOME="$lab/pghome" CARGO_HOME="$lab/cargo-home" \
  RUSTUP_HOME="$(rustup show home)" RUSTC="$SCARLETT_RUSTC" \
  "$SCARLETT_CARGO" metadata --locked --offline --format-version 1 \
  --manifest-path "$lab/worktree/Cargo.toml" >/dev/null
}
