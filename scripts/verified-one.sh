#!/usr/bin/env bash
# Compatibility entry point for one disposable local case.
set -euo pipefail
(( $# <= 1 )) || { echo 'Usage: verified-one.sh [case]' >&2; exit 2; }
case "${SCARLETT_WITNESS_EXECUTION:-live}" in
  live) execution=live ;;
  scripted) execution=hybrid ;;
  *) exit 2 ;;
esac
case "${1-publish}" in
  publish|reject-receipt|reject-stale|reject-unsigned|reject-expired|reject-policy|reject-authority|reject-inference) ;;
  *) exit 2 ;;
esac
exec "${CARGO_TARGET_DIR:?set an absolute target dir}/debug/examples/acceptance" "$execution" "${1-publish}"
