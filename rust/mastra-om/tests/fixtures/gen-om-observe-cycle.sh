#!/usr/bin/env bash
# Regenerates om-observe-cycle-dist-vectors.json: the real @mastra/memory observe cycle over a
# private PostgreSQL started inside a network-less bwrap sandbox (no outbound traffic is possible).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
out="$here/om-observe-cycle-dist-vectors.json"
run=$(mktemp -d "$HOME/.cache/tmp/omgen.XXXXXX")
cat >"$run/inner.sh" <<'INNER'
set -euo pipefail
initdb -D "$RUN/pg" --auth=trust --username=factory --no-locale --encoding=UTF8 >/dev/null
mkdir -p "$RUN/sock"
pg_ctl -D "$RUN/pg" -w -t 30 -o "-h 127.0.0.1 -p 54339 -k $RUN/sock" -l "$RUN/pg.log" start >/dev/null
trap 'pg_ctl -D "$RUN/pg" -w stop -m fast >/dev/null 2>&1 || true' EXIT
node "$HERE/dump-om-observe-cycle.mjs" >"$OUT"
INNER
bwrap --unshare-net --die-with-parent --ro-bind / / --bind "$run" "$run" \
  --bind "$here" "$here" --proc /proc --dev /dev \
  --setenv RUN "$run" --setenv HERE "$here" --setenv OUT "$out" --setenv HOME "$HOME" \
  --setenv PATH "$HOME/.local/share/mise/installs/node/24.14.0/bin:/usr/bin:/bin" \
  --setenv TMPDIR "$run" --setenv OM_PG_ADMIN "postgres://factory@127.0.0.1:54339/postgres" \
  bash "$run/inner.sh"
rc=$?
rm -rf "$run"
exit $rc
