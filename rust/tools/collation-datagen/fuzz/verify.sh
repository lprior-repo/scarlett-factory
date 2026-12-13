#!/usr/bin/env bash
set -euo pipefail
bin="${COLLATION_DATAGEN:-collation-datagen}"
"$bin" compare "${1:?blob}" "${2:?corpus}"
