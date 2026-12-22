#!/usr/bin/env bash
# Fails with install instructions when a release-gate prerequisite is missing.
# Usage: require-tool.sh NAME...
#   user       not root: initdb and several tests refuse root
#   cargo      cargo, rustup and git
#   bwrap      a bubblewrap that can run the sandbox, prlimit and choom
#   initdb, pg_ctl
#   postgres   the PostgreSQL server and client programs
#   chromium   the browser that the server's browser test starts
#   embedding  the ONNX Runtime library and the local embedding model
#   wasm       the wasm32-unknown-unknown target
set -euo pipefail
(( $# >= 1 )) || {
  echo 'Usage: require-tool.sh user|cargo|bwrap|initdb|pg_ctl|postgres|chromium|embedding|wasm ...' >&2
  exit 2
}
fail() {
  echo "$1" >&2
  exit 1
}
have() { command -v "$1" >/dev/null 2>&1; }
postgres_program() {
  have "$1" || fail "$1 is missing: install PostgreSQL 16 with \"sudo apt-get install postgresql-16 postgresql-16-pgvector\" and put /usr/lib/postgresql/16/bin on PATH."
}
for tool in "$@"; do
  case "$tool" in
    user)
      [[ "$(id -u)" != 0 ]] || fail 'Run the release gate as a normal user: initdb and several tests refuse root.'
      ;;
    cargo)
      for program in cargo rustup git; do
        have "$program" || fail "$program is missing: install git, and Rust from https://rustup.rs."
      done
      ;;
    bwrap)
      # The sandbox uses these exact paths.
      [[ -x /usr/bin/bwrap ]] || fail '/usr/bin/bwrap is missing: install it with "sudo apt-get install bubblewrap".'
      /usr/bin/bwrap --unshare-user --ro-bind / / true >/dev/null 2>&1 ||
        fail 'bwrap cannot create user namespaces. On Ubuntu 24.04 run: sudo sysctl -w kernel.apparmor_restrict_unprivileged_userns=0'
      /usr/bin/bwrap --unshare-user --ro-bind / / --ro-bind-fd 0 /mnt true >/dev/null 2>&1 </usr ||
        fail 'This bubblewrap has no --ro-bind-fd, which the sandbox needs: install bubblewrap 0.10.0 or newer.'
      [[ -x /usr/bin/prlimit && -x /usr/bin/choom ]] ||
        fail '/usr/bin/prlimit or /usr/bin/choom is missing: install util-linux.'
      ;;
    initdb|pg_ctl)
      postgres_program "$tool"
      ;;
    postgres)
      for program in initdb pg_ctl psql pg_dump pg_restore; do
        postgres_program "$program"
      done
      ;;
    chromium)
      have chromium || fail 'chromium is missing: install Chromium so that the command "chromium" is on PATH.'
      ;;
    embedding)
      [[ -f "${SCARLETT_EMBED_ORT_DYLIB:-}" ]] ||
        fail 'Set SCARLETT_EMBED_ORT_DYLIB to the ONNX Runtime shared library (libonnxruntime.so).'
      model="${SCARLETT_EMBED_MODEL_DIR:-$HOME/.cache/scarlett/fastembed-models/fast-bge-small-en-v1.5}"
      [[ -f "$model/model_optimized.onnx" ]] ||
        fail "The embedding model is missing: put fast-bge-small-en-v1.5 in $model, or set SCARLETT_EMBED_MODEL_DIR."
      ;;
    wasm)
      rustup target list --installed 2>/dev/null | grep -qx wasm32-unknown-unknown ||
        fail 'The wasm32-unknown-unknown target is missing: run "rustup target add wasm32-unknown-unknown".'
      ;;
    *)
      echo "unknown tool to require: $tool" >&2
      exit 2
      ;;
  esac
done
