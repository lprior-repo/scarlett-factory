#!/usr/bin/env bash
# Records the shipped AgentController.createSession outcome for an existing session
# re-created without a resourceId (harness-recorder/record-session-create.mjs).
# The pinned dist is read-only inside a network-less sandbox.
set -euo pipefail

dist=$(realpath -e -- "${1:?usage: $0 PINNED_DIST_DIR OUT_JSON}")
out=$(realpath -m -- "${2:?usage: $0 PINNED_DIST_DIR OUT_JSON}")
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
node_bin=$(realpath -e -- "$(command -v node)")
lab=$(mktemp -d "${TMPDIR:-$HOME/.cache/tmp}/scarlett-session-create.XXXXXXXX")
trap 'rm -rf -- "$lab"' EXIT
mkdir "$lab/home"
bwrap --unshare-net --unshare-pid --die-with-parent --clearenv \
    --ro-bind / / --bind "$lab" "$lab" --proc /proc --dev /dev \
    --setenv PATH "$(dirname -- "$node_bin")" --setenv HOME "$lab/home" --setenv TMPDIR "$lab" \
    --setenv TZ UTC --setenv MASTRA_TELEMETRY_DISABLED 1 --setenv HARNESS_DIST "$dist" \
    "$node_bin" "$root/harness-recorder/record-session-create.mjs" "$lab/out.json"
cp -- "$lab/out.json" "$out"
