#!/usr/bin/env bash
# Private oracle for the Factory run-start prepare (WorkItemsStorage.prepareRunStart).
# PostgreSQL and the captured original run in one loopback-only namespace; the original writes only the vectors file.
set -euo pipefail
if (($# != 2)); then printf 'usage: %s LAB OUT_JSON\n' "${0##*/}" >&2; exit 2; fi
parity_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1"); out=$(realpath -m -- "$2")
for tool in bwrap initdb pg_ctl createdb node; do
  command -v "$tool" >/dev/null || { printf 'Missing %s\n' "$tool" >&2; exit 2; }
done
registry="$lab/node_modules/@mastra/core/dist/provider-registry.json"
[[ $(sha256sum -- "$registry" | cut -d' ' -f1) == 73213e7f1d42296c29d043ff367b615ea351ec28e6a72fba273b113d3f73aa55 ]] || { printf 'Unexpected provider-registry.json; stop and report\n' >&2; exit 2; }
node_bin=$(dirname -- "$(command -v node)")
scratch=${TMPDIR:-$HOME/.cache/tmp}
mkdir -p -- "$scratch"
run_root=$(mktemp -d "$scratch/run-start-prepare.XXXXXX")
trap 'rm -rf -- "$run_root"' EXIT
mkdir -p "$run_root/home" "$run_root/tmp" "$run_root/gen"
cp -- "$parity_dir/run-start-prepare-oracle.mjs" "$run_root/gen/"
ln -s -- "$lab/node_modules" "$run_root/gen/node_modules"

tmp_mount_args=(--bind "$run_root/tmp" /tmp)
if [[ $lab == /tmp/* ]]; then
  mkdir -p -- "$run_root/tmp/${lab#/tmp/}"
  tmp_mount_args+=(--ro-bind "$lab" "$lab")
fi
bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / \
  --bind "$run_root" "$run_root" "${tmp_mount_args[@]}" --proc /proc --dev /dev \
  --setenv PATH "$node_bin:/usr/local/bin:/usr/bin:/bin" \
  --setenv HOME "$run_root/home" --setenv TMPDIR "$run_root/tmp" \
  --setenv PGHOST 127.0.0.1 --setenv PGPORT "$SCARLETT_PARITY_PG_PORT" --setenv PGUSER factory --setenv PGPASSWORD factory \
  --setenv DATABASE_URL postgres://factory:factory@127.0.0.1:${SCARLETT_PARITY_PG_PORT:?}/${SCARLETT_PARITY_DB:-scarlett_rust_parity} \
  --setenv RUN_ROOT "$run_root" --setenv LAB "$lab" \
  --setenv MASTRA_TELEMETRY_DISABLED 1 --setenv MASTRA_OFFLINE true \
  /bin/bash -s <<'INNER'
set -euo pipefail
pgdata="$RUN_ROOT/pgdata"
initdb -D "$pgdata" --auth=trust --username=factory --no-locale --encoding=UTF8 >/dev/null
pg_ctl -D "$pgdata" -w -t 30 -o "-h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -k $RUN_ROOT" -l "$RUN_ROOT/postgres.log" start >/dev/null
trap 'pg_ctl -D "$pgdata" -w -m fast stop >/dev/null 2>&1 || true' EXIT
createdb -h 127.0.0.1 -p "$SCARLETT_PARITY_PG_PORT" -U factory ${SCARLETT_PARITY_DB:-scarlett_rust_parity}
cd "$LAB"
node "$RUN_ROOT/gen/run-start-prepare-oracle.mjs" "$RUN_ROOT/vectors.json"
INNER

cp -- "$run_root/vectors.json" "$out"
printf 'Wrote run-start-prepare vectors: %s\n' "$out"
