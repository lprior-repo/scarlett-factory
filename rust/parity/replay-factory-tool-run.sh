#!/usr/bin/env bash
set -euo pipefail

app=${1:?usage: replay-factory-tool-run.sh SHIPPED_APP RUST_APP_BINARY}
binary=${2:?usage: replay-factory-tool-run.sh SHIPPED_APP RUST_APP_BINARY}
parity=$(cd "$(dirname "$0")" && pwd -P)
ORACLE_INPUTS=$parity/factory-tool-run-inputs.jsonl \
  exec bash "$parity/run-factory-mastra-api-agent-generate-http-oracle.sh" "$app" "$binary"
