#!/usr/bin/env bash
set -euo pipefail
suite=$1
shift
case "$suite" in
  abort|active-run|model-select|goal-view|resource-view|om-read|om-overview|thread-owner|thread-switch)
    name=controller-$suite-glm
    output=rust-$name-original.json ;;
  web-config-providers|web-provider-key|web-custom-providers)
    name=$suite
    output=$name-original.json ;;
  *) exit 2 ;;
esac
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
if [[ ${1:-} == --inner ]]; then
  [[ $CAPTURE_PG_PORT =~ ^[0-9]+$ && $CAPTURE_HTTP_PORT =~ ^[0-9]+$ ]] || exit 2
  db=postgres://factory@127.0.0.1:${CAPTURE_PG_PORT}/scarlett_rust_parity
  server=
  cleanup() {
    if [[ -n $server ]]; then
      kill -TERM -- "-$server" 2>/dev/null || true
      wait "$server" 2>/dev/null || true
    fi
    pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
  pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p ${CAPTURE_PG_PORT} -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null
  start() {
    local kind=$1 timeout=55 log="$LAB/$1.log"
    if [[ $kind == original ]]; then
      timeout=120
      setsid env -i PATH="$PATH" HOME="$LAB/home" DATABASE_URL="$db" SCARLETT_PARITY_DISPOSABLE_DB=yes \
        MASTRA_TELEMETRY_DISABLED=1 FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
        FACTORY_STATE_SECRET=oracle-local-only PORT="$CAPTURE_HTTP_PORT" HOST=127.0.0.1 MASTRA_AUTO_REFRESH_PROVIDERS=false \
        npm --prefix "$APP" run dev >"$log" 2>&1 &
    else
      setsid env -i PATH=/nonexistent HOME="$LAB/home" SCARLETT_PARITY_DISPOSABLE_DB=yes \
        DATABASE_URL=postgres://factory:factory@127.0.0.1:${CAPTURE_PG_PORT}/scarlett_rust_parity SCARLETT_PARITY_NATIVE_ONLY=yes \
        FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= PORT="$CAPTURE_HTTP_PORT" \
        "$BINARY" >"$log" 2>&1 &
    fi
    server=$!
    local deadline=$((SECONDS + timeout))
    while (( SECONDS < deadline )); do
      curl -fsS --max-time 1 "http://127.0.0.1:$CAPTURE_HTTP_PORT/health" >/dev/null 2>&1 && return
      kill -0 "$server" 2>/dev/null || break
      sleep .2
    done
    printf "%s failed readiness within %ss\n" "$kind" "$timeout" >&2
    cat "$log" >&2
    return 1
  }
  stop() {
    kill -TERM -- "-$server" 2>/dev/null || true
    wait "$server" 2>/dev/null || true
    server=
  }
  capture() {
    local kind=$1 driver="$root/capture-$name"
    createdb -h 127.0.0.1 -p "$CAPTURE_PG_PORT" -U factory scarlett_rust_parity
    if [[ $suite == web-custom-providers ]]; then
      start "$kind"
      bash "$driver.sh" --capture "$kind"
      stop
      bash "$driver.sh" --snapshot "$kind" "$db"
      return
    fi
    start "$kind"
    stop
    if [[ $suite == model-select ]]; then
      bash "$driver.sh" --seed "$db"
    elif [[ $suite != web-config-providers ]]; then
      "$root/sql/factory-$name-fixtures.sh" "$db"
    fi
    printf '{}\n' >"$LAB/initial.json"
    if [[ $suite == om-overview || $suite == model-select || $suite == web-* ]]; then
      bash "$driver.sh" --rows "$db" | jq '{before:.}' >"$LAB/initial.json"
    fi
    start "$kind"
    if [[ -f "$driver-setup.jsonl" ]]; then
      bash "$root/capture-controller-http.sh" "$driver-setup.jsonl" >"$LAB/setup.json"
      bash "$driver.sh" --rows "$db" >"$LAB/before.json"
      jq -n --slurpfile setup "$LAB/setup.json" --slurpfile before "$LAB/before.json" \
        '{setup:$setup[0], before:$before[0]}' >"$LAB/initial.json"
    fi
    if [[ $suite == web-config-providers ]]; then export CAPTURE_HTTP_TIMEOUT=8; fi
    bash "$root/capture-controller-http.sh" "$driver.jsonl" >"$LAB/http.json"
    stop
    bash "$driver.sh" --rows "$db" >"$LAB/rows.json"
    if [[ $suite == active-run ]]; then
      jq -e --slurpfile rows "$LAB/rows.json" '
        {requests:map(select(.name != "run_setup_message" and .name != "run_setup_state")),
         run_setup:{message:.[] | select(.name == "run_setup_message"),
                    state:.[] | select(.name == "run_setup_state")},
         after:$rows[0]}' "$LAB/http.json" >"$LAB/$kind.json"
      return
    fi
    jq --arg suite "$suite" --slurpfile http "$LAB/http.json" --slurpfile rows "$LAB/rows.json" \
      'if $suite == "model-select" then {requests:$http[0], threads_before:.before, threads_after:$rows[0]} else
       {requests:$http[0]} as $requests |
       (if has("setup") then . + $requests else $requests + . end) + {after:$rows[0]} end' \
      "$LAB/initial.json" >"$LAB/$kind.json"
  }
  capture original
  if [[ -n $BINARY ]]; then
    dropdb -h 127.0.0.1 -p "$CAPTURE_PG_PORT" -U factory scarlett_rust_parity
    capture native
    if [[ $suite == web-custom-providers ]]; then exit 0; fi
    compare=.
    if [[ $suite == active-run ]]; then compare='del(.run_setup)'; fi
    diff -u <(jq -cS "$compare" "$LAB/original.json") <(jq -cS "$compare" "$LAB/native.json")
    printf 'Matched %s %s cases against the original.\n' "$(jq '.requests | length' "$LAB/native.json")" "$suite"
  fi
  exit
fi
app=$(realpath -e -- "${1:?usage: capture-$name.sh SHIPPED_FACTORY_APP [NATIVE_BINARY]}")
binary=${2:-}
if [[ -n $binary ]]; then
  binary=$(realpath -e -- "$binary")
  [[ -x $binary ]]
fi
for file in "$app"/.env*; do
  [[ ! -e $file || ${file##*/} == .env.example ]] || { printf 'Refusing runtime env file: %s\n' "$file" >&2; exit 2; }
done
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "$root/capture-controller-lab.sh" "$suite" "$app" ${binary:+"$binary"}
fi
lab=$(mktemp -d "${TMPDIR:?}/pg.XXXXXX")
chmod 700 "$lab"
if [[ $suite != web-custom-providers || -z ${CAPTURE_KEEP_LAB:-} ]]; then trap 'rm -rf -- "$lab"' EXIT; fi
if [[ $suite == web-custom-providers ]]; then
  rustc --edition=2024 "$root/provider-check-fixture.rs" -o "$lab/provider-check-fixture"
fi
mkdir -p "$lab/home" "$lab/pgsock" "$lab/app"
tar --exclude=./node_modules --exclude=./.mastra --exclude=./.git --exclude=./.beads --exclude=./tmp \
  -cf - -C "$app" . | tar -xf - -C "$lab/app"
ln -s "$app/node_modules" "$lab/app/node_modules"
initdb -D "$lab/pgdata" --auth=trust --username=factory >/dev/null
bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / --tmpfs /run --bind "$lab" "$lab" \
  --proc /proc --dev /dev --chdir "$lab/home" --setenv PATH "$PATH" --setenv HOME "$lab/home" --setenv APP "$lab/app" \
  --setenv LAB "$lab" --setenv BINARY "$binary" \
  --setenv CAPTURE_HTTP_PORT "${CAPTURE_HTTP_PORT:-4127}" --setenv CAPTURE_PG_PORT "${CAPTURE_PG_PORT:-54339}" \
  /bin/bash "$root/capture-controller-lab.sh" "$suite" --inner
if [[ $suite == web-custom-providers ]]; then
  if [[ -z $binary ]]; then
    cp "$lab/original-http.json" "$root/$output"
    cp "$lab/original-rows.json" "$root/web-custom-providers-original-rows.json"
    cp "$lab/original-wire.json" "$root/web-custom-providers-original-wire.json"
  fi
elif [[ $suite == web-config-providers ]]; then
  LAB="$lab" bash "$root/capture-$name.sh" --receipt "$lab/original.json" >"$lab/receipt.json"
  if [[ -z $binary ]]; then
    cp "$lab/receipt.json" "$root/$output"
  else
    diff -u <(jq -S . "$root/$output") <(jq -S . "$lab/receipt.json")
  fi
elif [[ $suite != web-* || -z $binary ]]; then
  cp "$lab/original.json" "$root/$output"
fi
