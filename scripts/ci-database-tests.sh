#!/usr/bin/env bash
# Runs the full workspace test suite, ignored tests included, against the
# disposable PostgreSQL services configured below. A failing test fails the
# script. Services the ignored tests need: disposable PostgreSQL
# (SCARLETT_PG_TEST_URL and DATABASE_URL, with pgvector), disposable workflow
# PostgreSQL (SCARLETT_PG_WORKFLOW_TEST_URL), plus, for some ignored tests,
# chromedriver with sandboxed Chrome and a built web app
# (SCARLETT_DIOXUS_UI_DIST), a local ONNX Runtime library
# (SCARLETT_EMBED_ORT_DYLIB), bubblewrap, openssl and curl.
set -euo pipefail

: "${SCARLETT_TEST_DISPOSABLE_DB:?CI must explicitly opt into disposable PostgreSQL tests}"
[[ "$SCARLETT_TEST_DISPOSABLE_DB" == yes ]] || {
  echo 'SCARLETT_TEST_DISPOSABLE_DB must be yes' >&2
  exit 2
}
: "${SCARLETT_PG_TEST_URL:?CI must configure its disposable PostgreSQL service URL}"
: "${DATABASE_URL:?CI must configure DATABASE_URL for the scarlett-server database tests}"
: "${SCARLETT_PG_WORKFLOW_TEST_URL:?CI must configure its disposable workflow PostgreSQL service URL}"
: "${SCARLETT_PG_WORKFLOW_DISPOSABLE_DB:?CI must explicitly opt into disposable workflow PostgreSQL tests}"
[[ "$SCARLETT_PG_WORKFLOW_DISPOSABLE_DB" == yes ]] || {
  echo 'SCARLETT_PG_WORKFLOW_DISPOSABLE_DB must be yes' >&2
  exit 2
}

cargo test --locked --workspace --no-fail-fast -- --include-ignored
