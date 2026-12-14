#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
source "$root/original-home.sh"
dump_rows() {
  psql -XqAt -v ON_ERROR_STOP=1 "$1" <<'SQL'
SELECT json_build_object(
  'voice_settings', (SELECT COALESCE(json_agg(json_build_object('orgId',org_id,'userId',user_id,'provider',provider,'model',model) ORDER BY org_id, user_id), '[]'::json) FROM voice_settings),
  'credentials', (SELECT COALESCE(json_agg(json_build_object('orgId',org_id,'userId',user_id,'provider',provider,'type',type) ORDER BY id), '[]'::json) FROM model_provider_credentials)
);
SQL
}
if [[ ${1:-} == --inner ]]; then
  db=postgres://factory@127.0.0.1:54339/scarlett_rust_parity
  server= fake=
  cleanup() {
    for pid in "$server" "$fake"; do
      [[ -z $pid ]] || kill -TERM -- "-$pid" 2>/dev/null || true
    done
    pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
  pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p 54339 -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null
  createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
  wait_ready() {
    local port=$1 pid=$2 log=$3 deadline=$((SECONDS + ${4:-55}))
    while (( SECONDS < deadline )); do
      curl -fsS --max-time 1 "http://127.0.0.1:$port/health" >/dev/null 2>&1 && return
      kill -0 "$pid" 2>/dev/null || break
      sleep .2
    done
    cat "$log" >&2
    return 1
  }
  start_fake() {
    local kind=$1
    : >"$LAB/$kind.provider.jsonl"
    setsid env -i PATH="$PATH" HOME="$HOME" FAKE_SPEECH_PORT=4133 FAKE_SPEECH_LOG="$LAB/$kind.provider.jsonl" \
      "$FAKE_PROVIDER" speech >"$LAB/$kind.provider.log" 2>&1 &
    fake=$!
    wait_ready 4133 "$fake" "$LAB/$kind.provider.log"
  }
  stop_fake() { kill -TERM -- "-$fake" 2>/dev/null || true; wait "$fake" 2>/dev/null || true; fake=; }
  start() {
    local kind=$1 log deadline
    log="$LAB/$kind.log"
    if [[ $kind == original ]]; then
      setsid env -i PATH="$PATH" HOME="$LAB/home" DATABASE_URL="$db" SCARLETT_PARITY_DISPOSABLE_DB=yes \
        MASTRA_TELEMETRY_DISABLED=1 FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
        FACTORY_STATE_SECRET=oracle-local-only PORT=4127 HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false \
        OPENAI_BASE_URL=http://127.0.0.1:4133/v1 \
        npm --prefix "$APP" run dev >"$log" 2>&1 &
    else
      setsid env -i PATH=/nonexistent HOME="$LAB/home" SCARLETT_PARITY_DISPOSABLE_DB=yes \
        DATABASE_URL=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity SCARLETT_PARITY_NATIVE_ONLY=yes \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= PORT=4127 \
        OPENAI_BASE_URL=http://127.0.0.1:4133/v1 \
        "$BINARY" >"$log" 2>&1 &
    fi
    server=$!
    local timeout=55
    if [[ $kind == original ]]; then timeout=$original_ready_seconds; fi
    wait_ready 4127 "$server" "$log" "$timeout"
  }
  stop() {
    kill -TERM -- "-$server" 2>/dev/null || true
    wait "$server" 2>/dev/null || true
    server=
  }
  run() {
    local kind=$1
    if [[ ${NATIVE_ONLY:-no} == yes ]]; then
      start native
    else
      start original
    fi
    stop
    "$root/sql/web-voice-fixtures.sh" "$db"
    dump_rows "$db" >"$LAB/$kind-before.json"
    start_fake "$kind"
    start "$kind"
    if [[ $kind == original ]]; then
      cp "$root/capture-web-voice-provider.mjs" "$LAB/app/capture-web-voice-provider.mjs"
      (cd "$APP" && env -i PATH="$PATH" HOME="$LAB/home" node capture-web-voice-provider.mjs) >"$LAB/provider-probe.json" || {
        cat "$LAB/provider-probe.json" >&2
        exit 1
      }
    fi
    if ! CAPTURE_HTTP_TIMEOUT=15 bash "$root/capture-controller-http.sh" "$root/web-voice-requests.jsonl" >"$LAB/$kind-http.json"; then
      cat "$LAB/$kind.log" >&2
      cat "$LAB/$kind.provider.log" >&2
      exit 1
    fi
    stop
    stop_fake
    dump_rows "$db" >"$LAB/$kind-after.json"
    jq -n --slurpfile http "$LAB/$kind-http.json" --slurpfile before "$LAB/$kind-before.json" \
      --slurpfile after "$LAB/$kind-after.json" --slurpfile provider "$LAB/$kind.provider.jsonl" \
      '{requests:$http[0], provider:$provider, before:$before[0], after:$after[0]}' >"$LAB/$kind.json"
  }
  normalise() {
    jq -r '
      .requests |= map(if .headers["retry-after"] != null then .headers["retry-after"] = "<1-60>" else . end)
      | .provider |= (map(.type |= (split(";")[0])) | sort_by(.method, .path, .parts))
      | (.requests[] | "request " + tostring),
        (.provider[] | "provider " + tostring),
        ("before " + (.before | tostring)),
        ("after " + (.after | tostring))
    ' "$1"
  }
  if [[ ${NATIVE_ONLY:-no} == yes ]]; then
    [[ -n $BINARY ]] || { printf 'Native-only replay requires a binary.\n' >&2; exit 2; }
    run native
    diff -u <(normalise "$root/web-voice-original.json") <(normalise "$LAB/native.json")
    touch "$LAB/matched"
    printf 'Matched %s native web voice cases against the recorded original fixture.\n' \
      "$(jq 'length' "$LAB/native-http.json")"
  else
    run original
  fi
  if [[ ${NATIVE_ONLY:-no} != yes && -n $BINARY ]]; then
    dropdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
    createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
    run native
    diff -u <(normalise "$LAB/original.json") <(normalise "$LAB/native.json")
    touch "$LAB/matched"
    printf "Matched %s web voice cases against the original.\n" \
      "$(jq 'length' "$LAB/native-http.json")"
  fi
  exit
fi
app=$(realpath -e -- "${1:?usage: capture-web-voice.sh <Scarlett app checkout> [native binary]}")
binary=${2:-}
native_only=${3:-no}
if [[ $native_only == --native-only ]]; then
  native_only=yes
fi
if [[ -n $binary ]]; then
  binary=$(realpath -e -- "$binary")
  [[ -x $binary ]]
fi
fake_provider=${SCARLETT_FAKE_PROVIDER_SERVER:-$("$root/build-fake-provider.sh")}
fake_provider=$(realpath -e -- "$fake_provider")
[[ -x $fake_provider ]]
export SCARLETT_FAKE_PROVIDER_SERVER=$fake_provider
for file in "$app"/.env*; do
  [[ ! -e $file || ${file##*/} == .env.example ]] || { printf 'Refusing runtime env file: %s\n' "$file" >&2; exit 2; }
done
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  replay_args=("$app")
  [[ -z $binary ]] || replay_args+=("$binary")
  [[ $native_only != yes ]] || replay_args+=(--native-only)
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- \
    /bin/bash "$root/capture-web-voice.sh" "${replay_args[@]}"
fi
lab=$(mktemp -d "${TMPDIR:-$HOME/.cache/tmp}/pg.XXXXXX")
chmod 700 "$lab"
if [[ -n ${KEEP_LAB:-} ]]; then
  trap 'echo "$lab" >&2' EXIT
else
  trap 'rm -rf -- "$lab"' EXIT
fi
mkdir -p "$lab/home" "$lab/pgsock" "$lab/app"
if [[ $native_only != yes ]]; then
  tar -C "$app" -cf - \
    --exclude=node_modules --exclude=.beads --exclude=.cargo --exclude=target \
    --exclude=.git --exclude=.jj --exclude=.direnv --exclude=.worktrees \
    --exclude='*.log' --exclude='.env' --exclude='.env.*' \
    --exclude=__pycache__ --exclude=.pytest_cache --exclude=.DS_Store \
    . | tar -xf - -C "$lab/app"
  ln -s "$app/node_modules" "$lab/app/node_modules"
fi
initdb -D "$lab/pgdata" --auth=trust --username=factory >/dev/null
bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / --tmpfs /run --bind "$lab" "$lab" \
  --proc /proc --dev /dev --setenv PATH "$PATH" --setenv HOME "$lab/home" --setenv APP "$lab/app" \
  --setenv LAB "$lab" --setenv BINARY "$binary" --setenv FAKE_PROVIDER "$fake_provider" \
  --setenv NATIVE_ONLY "$native_only" \
  /bin/bash "$root/capture-web-voice.sh" --inner
if [[ ${native_only:-no} != yes && ( -z $binary || -e $lab/matched ) ]]; then
  cp "$lab/original.json" "$root/web-voice-original.json"
  cp "$lab/provider-probe.json" "$root/web-voice-provider-original.json"
fi
