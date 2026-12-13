#!/usr/bin/env bash
set -euo pipefail

repo=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd -P)
source "$repo/rust/parity/slice-turn-lab.sh"
slice_lab_init slice-02 4527 55439
slice_lab_start_db
slice_lab_start_loopback slice-02-fixtures
slice_lab_run_replay slice02 false 30000 \
  --row-contains output-denied \
  --row-contains 'Loopback replay stream.'
if [[ ${KEEP:-0} == 1 ]]; then
  slice_lab_keep
fi
exit "$status"
