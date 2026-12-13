#!/usr/bin/env bash
set -euo pipefail

app=${1:?usage: run-factory-mastra-api-agent-stream-memory-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY}
binary=${2:?usage: run-factory-mastra-api-agent-stream-memory-http-oracle.sh SHIPPED_FACTORY_APP RUST_APP_BINARY}
ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
STREAM_MEMORY_ORACLE=yes exec bash "$ROOT/run-factory-mastra-api-agent-generate-http-oracle.sh" "$app" "$binary"
