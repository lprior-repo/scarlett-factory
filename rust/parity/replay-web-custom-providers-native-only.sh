#!/usr/bin/env bash
set -euo pipefail

root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
if (($# != 1)); then
  printf 'usage: %s NATIVE_BINARY\n' "${0##*/}" >&2
  exit 2
fi
[[ -n ${TMPDIR:-} && -d $TMPDIR ]]
binary=$(realpath -e -- "$1")
[[ -x $binary ]]
lab=$(mktemp -d "$TMPDIR/web-custom-providers-native.XXXXXX")
chmod 700 "$lab"
printf 'Native provider fixture lab: %s\n' "$lab"
mkdir -p "$lab/home" "$lab/pgsock" "$lab/logs"
rustc --edition=2024 "$root/provider-check-fixture.rs" -o "$lab/provider-check-fixture"
initdb -D "$lab/pgdata" --auth=trust --username=factory >/dev/null

bwrap --unshare-net --unshare-pid --die-with-parent --clearenv \
  --ro-bind / / --bind "$lab" "$lab" --proc /proc --dev /dev \
  --chdir "$lab/home" --setenv PATH "$PATH" --setenv HOME "$lab/home" \
  --setenv TMPDIR "$TMPDIR" --setenv LAB "$lab" --setenv ROOT "$root" \
  --setenv BINARY "$binary" --setenv CAPTURE_PG_PORT "${SCARLETT_NATIVE_PROVIDER_PG_PORT:-54359}" \
  --setenv CAPTURE_HTTP_PORT "${SCARLETT_NATIVE_PROVIDER_HTTP_PORT:-4127}" \
  /bin/bash -c '
set -euo pipefail
db="postgres://factory:factory@127.0.0.1:${CAPTURE_PG_PORT}/scarlett_native_provider_fixture"
pgpid=
fakepid=
apppid=
cleanup() {
  [[ -z $apppid ]] || kill -TERM "$apppid" 2>/dev/null || true
  [[ -z $fakepid ]] || kill -TERM "$fakepid" 2>/dev/null || true
  [[ -z $pgpid ]] || pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true
}
trap cleanup EXIT
pg_ctl -D "$LAB/pgdata" -w -t 20 -o "-h 127.0.0.1 -p $CAPTURE_PG_PORT -k $LAB/pgsock" \
  -l "$LAB/logs/postgres.log" start >/dev/null
pgpid=running
createdb -h 127.0.0.1 -p "$CAPTURE_PG_PORT" -U factory scarlett_native_provider_fixture
"$LAB/provider-check-fixture" "$LAB/native-requests.jsonl" >"$LAB/logs/provider.log" 2>&1 &
fakepid=$!
for _ in {1..150}; do
  curl -q --noproxy "*" -fsS --max-time 1 http://127.0.0.1:43932/health >/dev/null 2>&1 && break
  kill -0 "$fakepid"
  sleep .05
done
DATABASE_URL="$db" SCARLETT_PARITY_DISPOSABLE_DB=yes SCARLETT_PARITY_NATIVE_ONLY=yes \
FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
FACTORY_STATE_SECRET=native-fixture-replay HOST=127.0.0.1 PORT="$CAPTURE_HTTP_PORT" PATH=/nonexistent \
  "$BINARY" >"$LAB/logs/native.log" 2>&1 &
apppid=$!
for _ in {1..300}; do
  curl -q --noproxy "*" -fsS --max-time 1 "http://127.0.0.1:$CAPTURE_HTTP_PORT/health" >/dev/null 2>&1 && break
  kill -0 "$apppid" || { cat "$LAB/logs/native.log" >&2; exit 1; }
  sleep .1
done
LAB="$LAB" BINARY="$BINARY" CAPTURE_HTTP_PORT="$CAPTURE_HTTP_PORT" \
  bash "$ROOT/capture-web-custom-providers.sh" --capture native
kill -TERM "$apppid"
wait "$apppid" || true
apppid=
LAB="$LAB" BINARY="$BINARY" bash "$ROOT/capture-web-custom-providers.sh" \
  --snapshot native "$db"
[[ $(jq -s length "$ROOT/capture-web-custom-providers.jsonl") == 30 ]]
[[ $(jq length "$ROOT/web-custom-providers-original.json") == 30 ]]
printf "Native-only replay matched all saved HTTP, final database, and provider-wire fixtures.\n"
'
