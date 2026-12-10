#!/usr/bin/env bash
# Replay GitHub webhook ingress (including the intake-routed issues.opened case) against the native binary.
set -euo pipefail
if (($# != 2)); then
    printf 'usage: %s LAB NATIVE_CANDIDATE\n' "${0##*/}" >&2
    exit 2
fi
source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab=$(realpath -e -- "$1")
candidate=$(realpath -e -- "$2")
[[ -x $candidate ]] || { printf 'Candidate is not executable: %s\n' "$candidate" >&2; exit 2; }
exec bash "$source_dir/run-factory-webhook-ingress-comparison.sh" "$lab" "$candidate"
