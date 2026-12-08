#!/usr/bin/env bash
set -euo pipefail
app=${1:?usage: regen-factory-mastra-api-scores.sh SHIPPED_FACTORY_APP [--check|--write]}
mode=${2:---check}
[[ $mode == --check || $mode == --write ]] || { printf 'usage: %s SHIPPED_FACTORY_APP [--check|--write]\n' "${0##*/}" >&2; exit 2; }
APP=$(realpath -e -- "$app")
[[ -f $APP/src/mastra/index.ts && -f $APP/node_modules/@mastra/deployer/node_modules/@mastra/server/dist/server/handlers/scores.js ]] || { printf 'Shipped Mastra Factory sources not found under %s\n' "$APP" >&2; exit 2; }
command -v node >/dev/null || { printf 'node is required to load the shipped Mastra instance.\n' >&2; exit 2; }
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
tmp=$(mktemp "${TMPDIR:-$root}/factory-mastra-api-scores-registry.XXXXXX")
trap 'rm -f "$tmp"' EXIT
(
  cd "$APP"
  DATABASE_URL=${DATABASE_URL:-postgres://factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity}} \
  FACTORY_CREDENTIAL_ENCRYPTION_KEY=${FACTORY_CREDENTIAL_ENCRYPTION_KEY:-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=} \
  FACTORY_STATE_SECRET=${FACTORY_STATE_SECRET:-oracle-local-only} \
  MASTRA_TELEMETRY_DISABLED=1 \
  node --experimental-strip-types --input-type=module - "$APP" <<'NODE' | jq -cS . >"$tmp"
import { pathToFileURL } from 'node:url';
const app = process.argv[2];
const [{ mastra }, { LIST_SCORERS_ROUTE }] = await Promise.all([
  import(pathToFileURL(`${app}/src/mastra/index.ts`)),
  import(pathToFileURL(`${app}/node_modules/@mastra/deployer/node_modules/@mastra/server/dist/server/handlers/scores.js`)),
]);
const result = await LIST_SCORERS_ROUTE.handler({ mastra, requestContext: undefined });
process.stdout.write(`${JSON.stringify(result)}\n`, () => process.exit(0));
NODE
)
dest=$root/factory-mastra-api-scores-registry.json
if [[ $mode == --write ]]; then
  cp "$tmp" "$dest"
elif ! cmp -s "$tmp" "$dest"; then
  printf 'Generated Mastra scorer registry is stale. Run %s %q --write.\n' "${0##*/}" "$APP" >&2
  exit 1
fi
