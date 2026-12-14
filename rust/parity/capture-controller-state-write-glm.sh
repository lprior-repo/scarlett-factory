#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
node_path="$HOME/.local/share/mise/installs/node/20.20.2/bin:$PATH"
if [[ ${1:-} == --inner ]]; then
  db=postgres://factory@127.0.0.1:54339/scarlett_rust_parity
  server=
  cleanup() {
    if [[ -n $server ]]; then kill -TERM -- "-$server" 2>/dev/null || true; wait "$server" 2>/dev/null || true; fi
    pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
  pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p 54339 -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null
  start() {
    local kind=$1 log="$LAB/$1.log" deadline=$((SECONDS + 55))
    if [[ $kind == original ]]; then
      setsid env -i PATH="$node_path" HOME="$LAB/home" DATABASE_URL="$db" SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= FACTORY_STATE_SECRET=oracle-local-only PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false npm --prefix "$APP" run dev >"$log" 2>&1 &
    else
      setsid env -i PATH=/nonexistent HOME="$LAB/home" DATABASE_URL=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_NATIVE_ONLY=yes FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= PORT=4127 "$BINARY" >"$log" 2>&1 &
    fi
    server=$!
    while (( SECONDS < deadline )); do
      curl -fsS --max-time 1 http://127.0.0.1:4127/health >/dev/null 2>&1 && return
      kill -0 "$server" 2>/dev/null || break
      sleep .2
    done
    cat "$log" >&2
    return 1
  }
  stop() { kill -TERM -- "-$server" 2>/dev/null || true; wait "$server" 2>/dev/null || true; server=; }
  if [[ ${STATE_WRITE_NATIVE_ONLY:-no} == yes ]]; then
    [[ -n $BINARY ]] || { printf 'Native-only replay requires a candidate binary.\n' >&2; exit 2; }
    cp "$root/factory-controller-state-write-glm-original.json" "$LAB/original.json"
    kinds=(native)
  else
    kinds=(original)
    [[ -z $BINARY ]] || kinds+=(native)
  fi
  for kind in "${kinds[@]}"; do
    dropdb -h 127.0.0.1 -p 54339 -U factory --if-exists scarlett_rust_parity
    createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
    start "$kind"
    DATABASE_URL="$db" SCARLETT_PARITY_DISPOSABLE_DB=yes "$HELPER" >"$LAB/$kind.json"
    stop
  done
  if [[ -n $BINARY ]]; then
    jq -cS 'def normalized: .stateRows |= with_entries(.value |= map(del(.createdAt,.updatedAt,.createdAtZ,.updatedAtZ))); normalized' "$LAB/original.json" >"$LAB/original-normalized.json"
    jq -cS 'def normalized: .stateRows |= with_entries(.value |= map(del(.createdAt,.updatedAt,.createdAtZ,.updatedAtZ))); normalized' "$LAB/native.json" >"$LAB/native-normalized.json"
    diff -u "$LAB/original-normalized.json" "$LAB/native-normalized.json"
    printf 'Matched %s controller state write cases against the original.\n' "$(jq '.requests|length' "$LAB/original.json")"
  fi
  exit
fi
app=$(realpath -e -- "${1:?usage: capture-controller-state-write-glm.sh SHIPPED_FACTORY_APP [NATIVE_BINARY]}")
binary=${2:-}
if [[ -n $binary ]]; then binary=$(realpath -e -- "$binary"); [[ -x $binary ]]; fi
for file in "$app"/.env*; do [[ ! -e $file || ${file##*/} == .env.example ]] || { printf 'Refusing runtime env file: %s\n' "$file" >&2; exit 2; }; done
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "$root/capture-controller-state-write-glm.sh" "$app" "$binary"; fi
target_dir=${CARGO_TARGET_DIR:-}
if [[ -z $target_dir ]]; then
  if [[ ${TARGET_REAPER_RUN_ROOT:-} == /* ]]; then
    target_dir="$TARGET_REAPER_RUN_ROOT/cargo-target"
  else
    target_dir="$HOME/.cache/tmp/scarlett-controller-state-write-target"
  fi
fi
mkdir -p -- "$target_dir"
export CARGO_TARGET_DIR=$target_dir
cargo build --locked --manifest-path "$root/../app/Cargo.toml" --bin capture-controller-state-write
helper=$(realpath -e -- "$CARGO_TARGET_DIR/debug/capture-controller-state-write")
lab=$(mktemp -d "${TMPDIR:-$HOME/.cache/tmp}/pg.XXXXXX")
chmod 700 "$lab"
trap 'rm -rf -- "$lab"' EXIT
if [[ ${STATE_WRITE_NATIVE_ONLY:-no} == yes ]]; then
  inner_path=/usr/bin:/bin
  mkdir -p "$lab/home" "$lab/pgsock"
else
  inner_path=$node_path
  mkdir -p "$lab/home" "$lab/pgsock" "$lab/app"
  tar --exclude=./node_modules --exclude=./.mastra --exclude=./.git --exclude=./.beads --exclude=./tmp -cf - -C "$app" . | tar -xf - -C "$lab/app"
  ln -s "$app/node_modules" "$lab/app/node_modules"
fi
initdb -D "$lab/pgdata" --auth=trust --username=factory >/dev/null
bwrap_env=(--setenv PATH "$inner_path" --setenv HOME "$lab/home" --setenv BINARY "$binary" --setenv HELPER "$helper" --setenv LAB "$lab" --setenv STATE_WRITE_NATIVE_ONLY "${STATE_WRITE_NATIVE_ONLY:-no}")
if [[ ${STATE_WRITE_NATIVE_ONLY:-no} != yes ]]; then bwrap_env+=(--setenv APP "$lab/app"); fi
bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / --tmpfs /run --bind "$lab" "$lab" --proc /proc --dev /dev "${bwrap_env[@]}" /bin/bash "$root/capture-controller-state-write-glm.sh" --inner
if [[ ${STATE_WRITE_NATIVE_ONLY:-no} != yes ]]; then cp "$lab/original.json" "$root/factory-controller-state-write-glm-original.json"; fi
