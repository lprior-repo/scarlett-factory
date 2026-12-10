#!/usr/bin/env bash
# Replay deferred Route again under a changed rule, a fresh process, and a kept Jira alias against the native binary.
set -euo pipefail
if (($# != 2)); then
    printf 'usage: %s LAB NATIVE_CANDIDATE\n' "${0##*/}" >&2
    exit 2
fi
if [[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} != yes ||
      ${DATABASE_URL:-} != postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity ]]; then
    printf 'Run against the disposable Scarlett database.\n' >&2
    exit 2
fi
source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
candidate=$(realpath -e -- "$2")
[[ -x $candidate ]] || { printf 'Candidate is not executable: %s\n' "$candidate" >&2; exit 2; }
exec bash "$source_dir/record-factory-intake-route-again-live-rules.sh" "$lab" "$candidate"
