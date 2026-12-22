#!/usr/bin/env bash
# Fails with install instructions when a release-gate prerequisite is missing.
# Usage: require-tool.sh TOOL...   where TOOL is bwrap, initdb, pg_ctl or wasm.
set -euo pipefail
(( $# >= 1 )) || {
  echo 'Usage: require-tool.sh bwrap|initdb|pg_ctl|wasm ...' >&2
  exit 2
}
for tool in "$@"; do
  case "$tool" in
    bwrap)
      command -v bwrap >/dev/null 2>&1 || {
        echo 'bwrap is missing: install it with "sudo apt-get install bubblewrap".' >&2
        exit 1
      }
      bwrap --unshare-user --ro-bind / / true >/dev/null 2>&1 || {
        echo 'bwrap cannot create user namespaces. On Ubuntu 24.04 run: sudo sysctl -w kernel.apparmor_restrict_unprivileged_userns=0' >&2
        exit 1
      }
      ;;
    initdb|pg_ctl)
      command -v "$tool" >/dev/null 2>&1 || {
        echo "$tool is missing: install PostgreSQL 16 server binaries with \"sudo apt-get install postgresql-16\" and put /usr/lib/postgresql/16/bin on PATH." >&2
        exit 1
      }
      ;;
    wasm)
      rustup target list --installed 2>/dev/null | grep -qx wasm32-unknown-unknown || {
        echo 'The wasm32-unknown-unknown target is missing: run "rustup target add wasm32-unknown-unknown".' >&2
        exit 1
      }
      ;;
    *)
      echo "unknown tool to require: $tool" >&2
      exit 2
      ;;
  esac
done
