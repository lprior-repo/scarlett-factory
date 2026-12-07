#!/usr/bin/env bash
# Replay Rust Anything app cases against the original Node Factory in a disposable scratch copy.
#
# The original server cannot run from the repository itself: it needs installed node_modules,
# a disposable PostgreSQL database, and the credential secrets it refuses to start without.
# This script copies the repository (without build output or dependencies) to a scratch
# directory, links node_modules from an installed lab, and runs the replay there.
#
# usage: replay-original-lab.sh SCRATCH_DIR RUST_ANYTHING_BIN [rust-anything app args...]
# example: replay-original-lab.sh /tmp/scarlett-replay "$RA" replay . --case factory-health
set -euo pipefail

if (($# < 2)); then
  echo "usage: $0 SCRATCH_DIR RUST_ANYTHING_BIN [rust-anything app args...]" >&2
  exit 2
fi

repo_root=$(cd "$(dirname "$0")/../.." && pwd)
scratch=$1
rust_anything=$2
shift 2
lab_node_modules=${SCARLETT_LAB_NODE_MODULES:-/home/lewis/.cache/scarlett-VelvetIntegrate-lab/node_modules}

expected_db=postgres://factory:factory@127.0.0.1:54347/scarlett_rust_parity
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
  echo "Refusing: set SCARLETT_PARITY_DISPOSABLE_DB=yes and DATABASE_URL=$expected_db" >&2
  exit 2
fi
for name in FACTORY_CREDENTIAL_ENCRYPTION_KEY FACTORY_STATE_SECRET PGHOST PGPORT PGUSER PGPASSWORD; do
  if [[ -z ${!name:-} ]]; then
    echo "Refusing: $name must be set for the original Factory server" >&2
    exit 2
  fi
done
if [[ ! -d $lab_node_modules ]]; then
  echo "Missing installed dependencies at $lab_node_modules (run npm ci in the lab first)" >&2
  exit 2
fi

mkdir -p "$scratch"
rsync -a --delete \
  --exclude target --exclude node_modules --exclude .git --exclude '.env*' \
  "$repo_root/" "$scratch/"
ln -sfn "$lab_node_modules" "$scratch/node_modules"

cd "$scratch"
exec "$rust_anything" app "$@"
