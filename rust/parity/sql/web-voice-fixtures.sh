#!/usr/bin/env bash
set -euo pipefail
db=$1
psql -Xq -v ON_ERROR_STOP=1 "$db" -f "$(dirname -- "${BASH_SOURCE[0]}")/web-voice-fixtures.sql"
