#!/usr/bin/env bash
set -euo pipefail
scenario=session-activity-null-ref
db_name=${SCARLETT_PARITY_DB:-scarlett_rust_parity}
field=branch
source "$(dirname -- "${BASH_SOURCE[0]}")/session-activity-null-ref.sh"
