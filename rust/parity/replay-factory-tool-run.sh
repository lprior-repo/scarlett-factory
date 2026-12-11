#!/usr/bin/env bash
# Replays the tool-run cases (factory-tool-run-inputs.jsonl) against the shipped original
# and the native app through the agent generate HTTP oracle, comparing responses and the
# provider requests the fake provider records (tool lists, scripted tool calls).
set -euo pipefail

app=${1:?usage: replay-factory-tool-run.sh SHIPPED_APP RUST_APP_BINARY}
binary=${2:?usage: replay-factory-tool-run.sh SHIPPED_APP RUST_APP_BINARY}
parity=$(cd "$(dirname "$0")" && pwd -P)
ORACLE_INPUTS=$parity/factory-tool-run-inputs.jsonl \
  exec bash "$parity/run-factory-mastra-api-agent-generate-http-oracle.sh" "$app" "$binary"
