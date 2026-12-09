#!/usr/bin/env bash
set -euo pipefail

# Run the built Dioxus UI against the real Rust binary with its original-route
# proxy disabled. Both PostgreSQL and the app run in a disposable network namespace.
if [[ ${1:-} == --inner ]]; then
  run_inner() {
    local server=''
    pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null || exit 1
    pg_ctl -D "$LAB/pgdata" status >/dev/null || exit 1
    cleanup() {
      [[ -z ${server:-} ]] || kill -TERM -- -"$server" 2>/dev/null || true
      pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
    }
    trap cleanup EXIT
    createdb -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity}
    setsid env -i PATH="$PATH" HOME="$LAB/home" PGHOST=127.0.0.1 PGPORT=$SCARLETT_PARITY_PG_PORT PGUSER=factory \
      DATABASE_URL=postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity} \
      SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 \
      FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
      FACTORY_STATE_SECRET=ui-native-only-local PORT=4127 HOST=127.0.0.1 \
      MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$APP" run dev >"$LAB/schema.log" 2>&1 &
    server=$!
    for _ in $(seq 1 300); do
      curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1 && break
      kill -0 "$server" || { cat "$LAB/schema.log" >&2; return 1; }
      sleep .2
    done
    curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null || { cat "$LAB/schema.log" >&2; return 1; }
    kill -TERM -- -"$server" 2>/dev/null || true
    wait "$server" 2>/dev/null || true
    server=''
    setsid env -i PATH=/nonexistent HOME="$LAB/home" \
      DATABASE_URL=postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity} \
      SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_NATIVE_ONLY=yes \
      MASTRA_FACTORY_UI_DIST="$DIST" MASTRACODE_UI_DIST="$DIST" \
      FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
      PORT=4127 "$BINARY" >"$LAB/native.log" 2>&1 &
    server=$!
    for _ in $(seq 1 300); do
      curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1 && break
      kill -0 "$server" || { cat "$LAB/native.log" >&2; return 1; }
      sleep .2
    done
    curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null || { cat "$LAB/native.log" >&2; return 1; }
    SCARLETT_PARITY_DISPOSABLE_DB=yes "$BP_BIN_DIR/ui-native-only-driver" 4127 "$LAB/requests.jsonl"
    SCARLETT_PARITY_DISPOSABLE_DB=yes "$BP_BIN_DIR/ui-native-only-report" "$LAB/requests.jsonl" "$LAB/ui-native-only-gaps.md" "$APP"
    cat "$LAB/ui-native-only-gaps.md"
  }
  run_inner
  exit
fi

binary=${1:?usage: run-ui-native-only-smoke.sh APP_BINARY UI_DIST}
dist=${2:?usage: run-ui-native-only-smoke.sh APP_BINARY UI_DIST}
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
APP=$(realpath -e -- "${SCARLETT_SHIPPED_APP:-/tmp/scarlett-rust-anything.DigTexDv}")
BINARY=$(realpath -e -- "$binary")
DIST=$(realpath -e -- "$dist")
ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
SOURCE_REV=$(git -C "$ROOT/../.." rev-parse --short HEAD)
if ! git -C "$ROOT/../.." diff --quiet -- . ':(exclude)rust/parity/ui-native-only-gaps.md'; then SOURCE_REV="${SOURCE_REV}-dirty"; fi
[[ -x $BINARY ]] || { echo "Rust binary is not executable: $BINARY" >&2; exit 2; }
BP_MANIFEST="$ROOT/../browser-parity/Cargo.toml"
cargo build --locked --release --manifest-path "$BP_MANIFEST" --bin ui-native-only-driver --bin ui-native-only-report >&2
BP_BIN_DIR="$(cargo metadata --no-deps --format-version 1 --manifest-path "$BP_MANIFEST" | jq -er .target_directory)/release"
[[ -x $BP_BIN_DIR/ui-native-only-driver && -x $BP_BIN_DIR/ui-native-only-report ]] || { echo "browser-parity bins missing in $BP_BIN_DIR" >&2; exit 2; }
[[ -s $DIST/index.html ]] || { echo "UI distribution has no index.html: $DIST" >&2; exit 2; }
for file in "$APP"/.env*; do
  [[ ! -e $file || ${file##*/} == .env.example ]] || { echo "Refusing runtime env file: $file" >&2; exit 2; }
done
for tool in bwrap initdb pg_ctl createdb curl node git; do
  command -v "$tool" >/dev/null || { echo "Missing required tool: $tool" >&2; exit 2; }
done
[[ -x /usr/bin/chromium && -x /usr/bin/chromedriver ]] || { echo 'Missing /usr/bin/chromium or /usr/bin/chromedriver' >&2; exit 2; }
LAB=$(mktemp -d "$TMPDIR/ui-native-only.XXXXXX")
chmod 700 "$LAB"
mkdir -p "$LAB/home" "$LAB/pgsock" "$LAB/mastra" "$LAB/tmp"
initdb -D "$LAB/pgdata" --auth=trust --username=factory >/dev/null
bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / --bind "$LAB" "$LAB" \
  --bind "$LAB/mastra" "$APP/.mastra" --proc /proc --dev /dev \
  --setenv PATH "$PATH" --setenv HOME "$LAB/home" --setenv TMPDIR "$LAB/tmp" \
  --setenv APP "$APP" --setenv BINARY "$BINARY" --setenv DIST "$DIST" --setenv LAB "$LAB" --setenv ROOT "$ROOT" --setenv SCARLETT_SOURCE_REV "$SOURCE_REV" \
  --setenv BP_BIN_DIR "$BP_BIN_DIR" \
  /bin/bash "$ROOT/run-ui-native-only-smoke.sh" --inner
out=${UI_GAPS_OUT:-"${TARGET_REAPER_ARTIFACT_DIR:?missing scratch evidence directory}/ui-native-only-gaps.md"}
cp "$LAB/ui-native-only-gaps.md" "$out"
printf 'UI native-only gap report: %s\n' "$out" >&2
