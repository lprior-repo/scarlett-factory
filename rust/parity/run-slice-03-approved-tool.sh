#!/usr/bin/env bash
set -euo pipefail

repo=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd -P)
source "$repo/rust/parity/slice-turn-lab.sh"
final_text="Approved tool replay stream."

slice_lab_init slice-03 4533 55443
slice_lab_setup_sandbox
slice_lab_start_db
slice_lab_start_loopback slice-03-fixtures
slice_lab_run_replay slice03 true 60000 \
  --row-wait-ms 15000 \
  --row-contains "test result: ok" \
  --row-contains "$final_text"
denied=$(psql -XqAt "$db" -c "SELECT count(*) FROM mastra_messages WHERE thread_id='slice03' AND content::text LIKE '%output-denied%'")
if [[ $denied != 0 ]]; then
  printf 'refusal leaked into durable rows: %s\n' "$denied" >&2
  status=1
fi
if [[ ${KEEP:-0} == 1 ]]; then
  slice_lab_keep
fi
exit "$status"
