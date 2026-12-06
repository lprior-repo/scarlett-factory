#!/usr/bin/env bash
set -euo pipefail

app=${1:?usage: regen-factory-mastra-registry.sh SHIPPED_FACTORY_APP [OUTPUT]}
output=${2:-$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)/factory-mastra-registry.json}
APP=$(realpath -e -- "$app")
OUTPUT=$(realpath -m -- "$output")
ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
for tool in bwrap initdb pg_ctl createdb node; do
  command -v "$tool" >/dev/null || { printf 'Missing required tool: %s\n' "$tool" >&2; exit 2; }
done
for file in "$APP"/.env*; do
  [[ ! -e $file || ${file##*/} == .env.example ]] || { printf 'Refusing runtime env file: %s\n' "$file" >&2; exit 2; }
done
LAB=$(mktemp -d "${TMPDIR:-/tmp}/factory-mastra-registry.XXXXXX")
chmod 700 "$LAB"
mkdir -p "$LAB/home" "$LAB/pgsock" "$LAB/mastra" "$(dirname -- "$OUTPUT")"
initdb -D "$LAB/pgdata" --auth=trust --username=factory >/dev/null
bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / \
  --bind "$LAB" "$LAB" --bind "$ROOT" "$ROOT" --bind "$(dirname -- "$OUTPUT")" "$(dirname -- "$OUTPUT")" \
  --bind "$LAB/mastra" "$APP/.mastra" --proc /proc --dev /dev \
  --setenv PATH "$PATH" --setenv HOME "$LAB/home" --setenv APP "$APP" \
  --setenv ROOT "$ROOT" --setenv OUTPUT "$OUTPUT" --setenv LAB "$LAB" \
  /bin/bash -s <<'INNER'
set -euo pipefail
pg_ctl -D "$LAB/pgdata" -w -t 10 -o "-h 127.0.0.1 -p 54339 -k $LAB/pgsock" -l "$LAB/pg.log" start >/dev/null
cleanup() { pg_ctl -D "$LAB/pgdata" -w stop -m fast >/dev/null 2>&1 || true; }
trap cleanup EXIT
createdb -h 127.0.0.1 -p 54339 -U factory scarlett_registry
cd "$APP"
env -i PATH="$PATH" HOME="$LAB/home" DATABASE_URL=postgres://factory@127.0.0.1:54339/scarlett_registry \
  SCARLETT_PARITY_DISPOSABLE_DB=yes MASTRA_TELEMETRY_DISABLED=1 MASTRA_OFFLINE=true \
  MASTRA_AUTO_REFRESH_PROVIDERS=false FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= \
  FACTORY_STATE_SECRET=registry-local-only node --experimental-strip-types \
  "$ROOT/factory-mastra-registry.extract.mjs" "$APP" "$OUTPUT"
INNER
