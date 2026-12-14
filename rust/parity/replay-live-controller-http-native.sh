#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
repo=$(cd -- "$root/../.." && pwd -P)
if [[ ${1:-} == --inner ]]; then
  db=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity
  server= fake=
  cleanup() {
    for pid in "$server" "$fake"; do
      [[ -z $pid ]] || kill -TERM -- "-$pid" 2>/dev/null || true
    done
    pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
  }
  trap cleanup EXIT
  if ! pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p 54339 -k /run/pgsock" -l "$LAB/pg.log" start >/dev/null; then
    cat "$LAB/pg.log" >&2
    exit 1
  fi
  createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity
  setsid env -i PATH="$PATH" HOME="$HOME" FAKE_PROVIDER_PORT=4131 FAKE_PROVIDER_LOG="$LAB/provider.jsonl" \
    "$FAKE_PROVIDER_SERVER" >"$LAB/provider.log" 2>&1 &
  fake=$!
  setsid env -i PATH=/nonexistent HOME="$HOME" DATABASE_URL="$db" SCARLETT_PARITY_DISPOSABLE_DB=yes \
    SCARLETT_PARITY_NATIVE_ONLY=yes FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= PORT=4127 \
    "$BINARY" >"$LAB/native.log" 2>&1 &
  server=$!
  wait_ready() {
    local port=$1 pid=$2 log=$3 deadline=$((SECONDS + 55))
    while (( SECONDS < deadline )); do
      curl -fsS --max-time 1 "http://127.0.0.1:$port/health" >/dev/null 2>&1 && return
      kill -0 "$pid" 2>/dev/null || break
      sleep .2
    done
    cat "$log" >&2
    return 1
  }
  wait_ready 4131 "$fake" "$LAB/provider.log"
  wait_ready 4127 "$server" "$LAB/native.log"
  if ! "$HELPER" >"$LAB/http.json"; then
    cat "$LAB/native.log" >&2
    psql -XqAt -v ON_ERROR_STOP=1 "$db" -c "SELECT json_build_object(
      'thread', (SELECT json_build_object('id',id,'resourceId',\"resourceId\",'metadata',metadata) FROM mastra_threads WHERE id='live-http-thread'),
      'userProviders', COALESCE((SELECT json_agg(json_build_object('providerId',provider_id,'userId',user_id,'url',url,'models',models)) FROM user_custom_providers WHERE provider_id='live-http-oracle'), '[]'::json),
      'orgProviders', COALESCE((SELECT json_agg(json_build_object('providerId',provider_id,'url',url,'models',models)) FROM custom_providers WHERE provider_id='live-http-oracle'), '[]'::json)
    )::text" >&2
    exit 1
  fi
  psql -XqAt -v ON_ERROR_STOP=1 "$db" -c '
    SELECT COALESCE(json_agg(json_build_object('\''id'\'', id, '\''role'\'', role, '\''type'\'', type,
                         '\''content'\'', content::json, '\''resourceId'\'', "resourceId", '\''threadId'\'', thread_id)
                       ORDER BY COALESCE("createdAtZ", "createdAt" AT TIME ZONE '\''UTC'\''), id), '\''[]'\''::json)
    FROM mastra_messages WHERE thread_id = '\''live-http-thread'\'';' >"$LAB/rows.json"
  jq -e 'map({role,type}) == [{role:"signal",type:"user"},{role:"assistant",type:"v2"}]' "$LAB/rows.json" >/dev/null
  jq -s 'map({method,path,model:.body.model,stream:(.body.stream // false)})' "$LAB/provider.jsonl" >"$LAB/provider-requests.json"
  jq -e 'any(.[]; .method == "POST" and .stream)' "$LAB/provider-requests.json" >/dev/null
  jq --slurpfile rows "$LAB/rows.json" --slurpfile provider "$LAB/provider-requests.json" \
    '. + {storedRows:$rows[0],providerRequests:$provider[0]}' "$LAB/http.json" >"$LAB/full.json"
  canonical() {
    jq -cS '
      def instant_ms:
        if type == "number" and . >= 1000000000000 and . == floor then .
        elif type == "string" and test("^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}[.][0-9]{3}Z$") then
          (.[0:19] + "Z" | fromdateiso8601) * 1000 + (.[20:23] | tonumber)
        else error("unexpected captured timestamp") end;
      .frames[1].message.id as $user
      | .frames[4].message.id as $assistant
      | .frames[3].recordId as $record
      | (.frames[1].message.content.parts[0].data.acceptedAt | instant_ms) as $accepted
      | (.frames[1].message.createdAt | instant_ms) as $user_time
      | (.frames[4].message.createdAt | instant_ms) as $assistant_stream_time
      | (.transcript.messages[0].createdAt | instant_ms) as $assistant_time
      | if ($user | test("^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$"))
          and ($assistant | test("^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$"))
          and ($record | test("^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$"))
          and ($user != $assistant) and ($user != $record) and ($assistant != $record)
          and (.frames[2].id == $user)
          and (.frames[5].id == $assistant) and (.frames[6].id == $assistant)
          and (.frames[1].message.content.parts[0].data.id == $user)
          and (.frames[1].message.content.metadata.signal.id == $user)
          and (.storedRows[0].id == $user)
          and (.storedRows[0].content.metadata.signal.id == $user)
          and (.storedRows[1].id == $assistant)
          and (.transcript.messages[0].id == $assistant)
          and (.transcript.messages[1].id == $user)
          and (.transcript.messages[1].content.metadata.signal.id == $user)
          and ((.frames[1].message.content.parts[0].data.createdAt | instant_ms) == $user_time)
          and ((.frames[1].message.content.metadata.signal.createdAt | instant_ms) == $user_time)
          and ((.transcript.messages[1].content.metadata.signal.createdAt | instant_ms) == $user_time)
          and ((.transcript.messages[1].createdAt | instant_ms) == $user_time)
          and ((.storedRows[0].content.metadata.signal.createdAt | instant_ms) == $user_time)
          and ((.frames[1].message.content.metadata.signal.acceptedAt | instant_ms) == $accepted)
          and ((.transcript.messages[1].content.metadata.signal.acceptedAt | instant_ms) == $accepted)
          and ((.storedRows[0].content.metadata.signal.acceptedAt | instant_ms) == $accepted)
          and ((.transcript.messages[1].content.parts[0].createdAt | instant_ms) == $user_time)
          and ((.storedRows[0].content.parts[0].createdAt | instant_ms) == $user_time)
          and ((.transcript.messages[0].content.parts[0].createdAt | instant_ms) == $assistant_time)
          and ((.storedRows[1].content.parts[0].createdAt | instant_ms) == $assistant_time)
          and ($accepted < $user_time and $user_time < $assistant_stream_time and $assistant_stream_time < $assistant_time)
        then . else error("message IDs/timestamps do not preserve captured cross-references") end
      | setpath(["frames",1,"message","content","parts",0,"data","acceptedAt"]; "accepted-time")
      | setpath(["frames",1,"message","content","parts",0,"data","createdAt"]; "user-message-time")
      | setpath(["frames",1,"message","content","metadata","signal","acceptedAt"]; "accepted-time")
      | setpath(["frames",1,"message","content","metadata","signal","createdAt"]; "user-message-time")
      | setpath(["frames",1,"message","createdAt"]; "user-message-time")
      | setpath(["frames",4,"message","createdAt"]; "assistant-stream-time")
      | setpath(["storedRows",0,"content","parts",0,"createdAt"]; "user-message-time")
      | setpath(["storedRows",0,"content","metadata","signal","acceptedAt"]; "accepted-time")
      | setpath(["storedRows",0,"content","metadata","signal","createdAt"]; "user-message-time")
      | setpath(["storedRows",1,"content","parts",0,"createdAt"]; "assistant-persisted-time")
      | setpath(["transcript","messages",0,"content","parts",0,"createdAt"]; "assistant-persisted-time")
      | setpath(["transcript","messages",0,"createdAt"]; "assistant-persisted-time")
      | setpath(["transcript","messages",1,"content","parts",0,"createdAt"]; "user-message-time")
      | setpath(["transcript","messages",1,"content","metadata","signal","acceptedAt"]; "accepted-time")
      | setpath(["transcript","messages",1,"content","metadata","signal","createdAt"]; "user-message-time")
      | setpath(["transcript","messages",1,"createdAt"]; "user-message-time")
      | walk(if type == "string" and . == $user then "user-message-id"
             elif type == "string" and . == $assistant then "assistant-message-id"
             elif type == "string" and . == $record then "om-record-id" else . end)' "$1"
  }
  canonical "$ROOT/factory-live-controller-http-original.json" >"$LAB/original.canonical.json"
  canonical "$LAB/full.json" >"$LAB/native.canonical.json"
  diff -u "$LAB/original.canonical.json" "$LAB/native.canonical.json"
  printf 'Matched full live-controller HTTP, SSE, provider and DB fixture.\n'
  exit
fi

binary=$(realpath -e -- "${1:?usage: replay-live-controller-http-native.sh NATIVE_BINARY}")
[[ -x $binary ]]
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- \
    /bin/bash "$root/replay-live-controller-http-native.sh" "$binary"
fi
if [[ -z ${CARGO_TARGET_DIR:-} ]]; then CARGO_TARGET_DIR="$TARGET_REAPER_RUN_ROOT/cargo-target"; fi
mkdir -p -- "$CARGO_TARGET_DIR"
export CARGO_TARGET_DIR
cargo build --locked --manifest-path "$repo/rust/app/Cargo.toml" --bin capture-live-controller-http
HELPER=$(realpath -e -- "$CARGO_TARGET_DIR/debug/capture-live-controller-http")
FAKE_PROVIDER_SERVER=$("$root/build-fake-provider.sh")
LAB=$(mktemp -d "${TMPDIR:-$HOME/.cache/tmp}/live-controller-http.XXXXXX")
trap 'printf "LAB retained: %s\n" "$LAB" >&2' EXIT
mkdir -p "$LAB/home" "$LAB/pgsock"
initdb -D "$LAB/pgdata" --auth=trust --username=factory >/dev/null
bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / --tmpfs /run --bind "$LAB" "$LAB" \
  --dir /run/pgsock --bind "$LAB/pgsock" /run/pgsock --proc /proc --dev /dev --setenv PATH /usr/bin:/bin --setenv HOME "$LAB/home" --setenv LAB "$LAB" \
  --setenv ROOT "$root" --setenv BINARY "$binary" --setenv HELPER "$HELPER" \
  --setenv FAKE_PROVIDER_SERVER "$FAKE_PROVIDER_SERVER" /bin/bash -x "$root/replay-live-controller-http-native.sh" --inner
