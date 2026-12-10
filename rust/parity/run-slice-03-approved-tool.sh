#!/usr/bin/env bash
set -euo pipefail

repo=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd -P)
target=${CARGO_TARGET_DIR:-/home/lewis/src/scarlett-port-lab/slice03-target}
app_bin=${SCARLETT_NATIVE_BINARY:-"$target/debug/dev"}
loop_bin=${SCARLETT_LOOPBACK_BINARY:-"$target/debug/examples/serve"}
runner=${SCARLETT_REPLAY_BIN:-"$target/debug/replay-runner-rs"}
ui_dist=${MASTRACODE_UI_DIST:-/home/lewis/src/scarlett-port-lab/web-public}
lab=${LAB:-$(mktemp -d "${TMPDIR:-/tmp}/slice-03.XXXXXX")}
port=${SCARLETT_REPLAY_PORT:-4533}
pg_port=${SCARLETT_REPLAY_PG_PORT:-55443}
db="postgres://factory:factory@127.0.0.1:$pg_port/scarlett_rust_parity"
cargo_toolchain=${SCARLETT_CARGO_TOOLCHAIN:-1.97.1}
final_text="Approved tool replay stream."

for binary in "$app_bin" "$loop_bin" "$runner"; do
  [[ -x $binary ]] || { printf 'Missing executable: %s\n' "$binary" >&2; exit 2; }
done
[[ -f $ui_dist/index.html ]] || { printf 'Missing UI index.html: %s\n' "$ui_dist" >&2; exit 2; }

cleanup() {
  if [[ -n ${app_pid:-} ]]; then
    kill -TERM -- "-$app_pid" 2>/dev/null || true
    wait "$app_pid" 2>/dev/null || true
  fi
  if [[ -n ${loop_pid:-} ]]; then
    kill -TERM "$loop_pid" 2>/dev/null || true
    wait "$loop_pid" 2>/dev/null || true
  fi
  pg_ctl -D "$lab/pgdata" -w stop -m fast >/dev/null 2>&1 || true
}
trap cleanup EXIT

mkdir -p "$lab/pgsock" "$lab/pghome" "$lab/app" "$lab/temp"
mkdir -p "$lab/worktree/approved-tool-fixture/src"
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

"$SCARLETT_CARGO" metadata --locked --offline --format-version 1 \
  --manifest-path "$lab/worktree/Cargo.toml" >/dev/null

initdb -D "$lab/pgdata" --auth=trust --username=factory >/dev/null
pg_ctl -D "$lab/pgdata" -w -t 30 \
  -o "-h 127.0.0.1 -p $pg_port -k $lab/pgsock" -l "$lab/pg.log" start >/dev/null
createdb -h 127.0.0.1 -p "$pg_port" -U factory scarlett_rust_parity

"$loop_bin" "$repo/rust/parity/slice-03-fixtures" >"$lab/loopback.log" 2>&1 &
loop_pid=$!
for _ in $(seq 1 100); do
  loopback=$(sed -n 's/^loopback-model-rs listening on \(http[^ ]*\) with.*/\1/p' "$lab/loopback.log")
  [[ -n $loopback ]] && break
  sleep .05
done
[[ -n ${loopback:-} ]] || { cat "$lab/loopback.log" >&2; exit 1; }

export DATABASE_URL="$db"
export SCARLETT_PARITY_DISPOSABLE_DB=yes
export SCARLETT_PARITY_NATIVE_ONLY=yes
export FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
export PORT="$port"
export HOST=127.0.0.1
export MASTRACODE_UI_DIST="$ui_dist"
export SCARLETT_TURN_PROVIDER_URL="$loopback/v1"
export SCARLETT_TURN_PROVIDER_KEY=synthetic-fixture-key
export SCARLETT_TURN_MODEL=loopback-replay
export SCARLETT_TURN_INSTRUCTIONS=
export RUST_LOG=warn

set +e
"$runner" \
  --base-url "http://127.0.0.1:$port" \
  --db-url "$db" \
  --server-command "$app_bin" \
  --workdir "$lab/app" \
  --sql "SELECT id, role, type, content FROM mastra_messages WHERE thread_id='slice03' ORDER BY \"createdAt\", id" \
  --prepare-path /api/agent-controller/code/sessions \
  --prepare-body '{"sessionId":"slice03","resourceId":"local","threadId":"slice03"}' \
  --intake-path /api/agent-controller/code/sessions/slice03/messages \
  --intake-body '{"message":"Run the locked test."}' \
  --stream-path /api/agent-controller/code/sessions/slice03/stream \
  --approval-path /api/agent-controller/code/sessions/slice03/tool-approval \
  --approval-body '{"toolCallId":"$event","approved":true}' \
  --read-path /api/agent-controller/code/sessions/slice03/threads/slice03/messages \
  --tool-call-event tool_start \
  --approval-event tool_end \
  --stream-end-type agent_end \
  --stream-timeout-ms 60000 \
  --row-wait-ms 15000 \
  --row-contains "test result: ok" \
  --row-contains "$final_text" \
  >"$lab/report.json"
status=$?
set -e

jq -c '{passed, steps: [.steps[] | {step, outcome, error}]}' "$lab/report.json" 2>/dev/null || cat "$lab/report.json"
psql -XqAt -v ON_ERROR_STOP=1 "$db" \
  -c "SELECT role || ':' || type || ':' || left(content, 120) FROM mastra_messages WHERE thread_id='slice03' ORDER BY \"createdAt\", id"
denied=$(psql -XqAt "$db" -c "SELECT count(*) FROM mastra_messages WHERE thread_id='slice03' AND content::text LIKE '%output-denied%'")
if [[ $denied != 0 ]]; then
  printf 'refusal leaked into durable rows: %s\n' "$denied" >&2
  status=1
fi
printf 'lab=%s report=%s\n' "$lab" "$lab/report.json"
if [[ ${KEEP:-0} == 1 ]]; then
  setsid env DATABASE_URL="$db" SCARLETT_PARITY_DISPOSABLE_DB=yes \
    SCARLETT_PARITY_NATIVE_ONLY=yes \
    FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
    PORT="$port" HOST=127.0.0.1 MASTRACODE_UI_DIST="$ui_dist" \
    SCARLETT_TURN_PROVIDER_URL="$loopback/v1" SCARLETT_TURN_PROVIDER_KEY=synthetic-fixture-key \
    SCARLETT_TURN_MODEL=loopback-replay SCARLETT_TURN_INSTRUCTIONS= \
    SCARLETT_SANDBOX_WORKTREE="$SCARLETT_SANDBOX_WORKTREE" SCARLETT_SANDBOX_TEMP="$SCARLETT_SANDBOX_TEMP" \
    SCARLETT_CARGO="$SCARLETT_CARGO" SCARLETT_RUSTC="$SCARLETT_RUSTC" \
    "$app_bin" >"$lab/app.log" 2>&1 &
  app_pid=$!
  for _ in $(seq 1 300); do
    curl -fsS --max-time 1 "http://127.0.0.1:$port/health" >/dev/null 2>&1 && break
    sleep .1
  done
  printf 'ready http://127.0.0.1:%s lab=%s\n' "$port" "$lab"
  while :; do sleep 2; done
fi
exit "$status"