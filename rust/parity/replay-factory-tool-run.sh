#!/usr/bin/env bash
set -euo pipefail

app=${1:?usage: replay-factory-tool-run.sh SHIPPED_APP RUST_APP_BINARY}
binary=${2:?usage: replay-factory-tool-run.sh SHIPPED_APP RUST_APP_BINARY}
parity=$(cd "$(dirname "$0")" && pwd -P)
ORACLE_INPUTS=$parity/factory-tool-run-inputs.jsonl \
  bash "$parity/run-factory-mastra-api-agent-generate-http-oracle.sh" "$app" "$binary"
ORACLE_INPUTS=$parity/factory-tool-follow-up.jsonl \
  ORACLE_ARTIFACT_DIR=${ORACLE_ARTIFACT_DIR:+$ORACLE_ARTIFACT_DIR/follow-up} \
  FAKE_PROVIDER_SCRIPT=$parity/factory-tool-follow-up-provider.json \
  exec bash "$parity/run-factory-mastra-api-agent-generate-http-oracle.sh" "$app" "$binary"
