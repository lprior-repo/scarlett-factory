#!/usr/bin/env bash
# Replay Rust Anything app cases against the original Node Factory in a disposable scratch copy.
#
# The original server cannot run from the repository itself: it needs installed node_modules,
# a disposable PostgreSQL database, and the credential secrets it refuses to start without.
# This script copies the repository (without build output or dependencies) into a scratch
# directory, links node_modules from an installed lab, and runs the replay there.
#
# SCRATCH_DIR must be a direct child of $XDG_CACHE_HOME/scarlett-replay-labs (default
# ~/.cache/scarlett-replay-labs). Only a directory this script created (marked by
# $MARKER_NAME) or an empty directory is ever synced with --delete.
#
# usage: original-lab.sh SCRATCH_DIR RUST_ANYTHING_BIN [rust-anything app args...]
# example: original-lab.sh "$HOME/.cache/scarlett-replay-labs/vi-w-c" "$RA" replay . --case factory-health
set -euo pipefail

MARKER_NAME=.scarlett-replay-lab-marker

refuse() {
  echo "Refusing: $*" >&2
  exit 2
}

if (($# < 2)); then
  echo "usage: $0 SCRATCH_DIR RUST_ANYTHING_BIN [rust-anything app args...]" >&2
  exit 2
fi

repo_root=$(cd "$(dirname "$0")/../.." && pwd -P)
scratch=$1
rust_anything=$2
shift 2
lab_node_modules=${SCARLETT_LAB_NODE_MODULES:-/home/lewis/.cache/scarlett-VelvetIntegrate-lab/node_modules}
lab_parent="${XDG_CACHE_HOME:-$HOME/.cache}/scarlett-replay-labs"

# --- scratch directory guard: runs before anything is written or deleted ---
[[ -n $scratch ]] || refuse "empty SCRATCH_DIR"
[[ ! -L $scratch ]] || refuse "SCRATCH_DIR $scratch is a symlink"
mkdir -p "$lab_parent"
parent_real=$(realpath -e "$lab_parent")
scratch_real=$(realpath -m "$scratch")
home_real=$(realpath -e "$HOME")
[[ $scratch_real != / ]] || refuse "SCRATCH_DIR is /"
[[ $scratch_real != "$home_real" ]] || refuse "SCRATCH_DIR is \$HOME"
[[ $scratch_real != "$parent_real" ]] || refuse "SCRATCH_DIR is the lab parent $parent_real"
rel=${scratch_real#"$parent_real"/}
[[ $scratch_real == "$parent_real"/* && $rel != */* ]] ||
  refuse "SCRATCH_DIR must be a direct child of $parent_real (got $scratch_real)"
[[ $scratch_real != "$repo_root" ]] || refuse "SCRATCH_DIR is the repository root"
case "$repo_root/" in "$scratch_real"/*) refuse "SCRATCH_DIR $scratch_real contains the repository" ;; esac
case "$scratch_real/" in "$repo_root"/*) refuse "SCRATCH_DIR $scratch_real is inside the repository" ;; esac

marker="$scratch_real/$MARKER_NAME"
if [[ -e $scratch_real ]]; then
  [[ -d $scratch_real ]] || refuse "SCRATCH_DIR $scratch_real exists and is not a directory"
  if [[ -n $(find "$scratch_real" -mindepth 1 -maxdepth 1 -print -quit) ]]; then
    [[ -f $marker && ! -L $marker ]] ||
      refuse "SCRATCH_DIR $scratch_real is non-empty and has no $MARKER_NAME marker"
  fi
else
  mkdir "$scratch_real"
fi
if [[ ! -e $marker ]]; then
  echo "created by original-lab.sh; only this directory's contents are synced with --delete" >"$marker"
fi

# --- environment and dependency guards ---
expected_db=postgres://factory:factory@127.0.0.1:54347/${SCARLETT_PARITY_DB:-scarlett_rust_parity}
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes || ${DATABASE_URL:-} != "$expected_db" ]]; then
  refuse "set SCARLETT_PARITY_DISPOSABLE_DB=yes and DATABASE_URL=$expected_db"
fi
for name in FACTORY_CREDENTIAL_ENCRYPTION_KEY FACTORY_STATE_SECRET PGHOST PGPORT PGUSER PGPASSWORD; do
  [[ -n ${!name:-} ]] || refuse "$name must be set for the original Factory server"
done
[[ -d $lab_node_modules ]] ||
  refuse "missing installed dependencies at $lab_node_modules (run npm ci in the lab first)"

# --- sync and run ---
rsync -a --delete \
  --exclude target --exclude node_modules --exclude .git --exclude '.env*' \
  --exclude "$MARKER_NAME" \
  "$repo_root/" "$scratch_real/"
ln -sfn "$lab_node_modules" "$scratch_real/node_modules"

cd "$scratch_real"
exec "$rust_anything" app "$@"
