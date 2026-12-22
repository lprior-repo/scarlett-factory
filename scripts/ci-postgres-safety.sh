#!/usr/bin/env bash
set -euo pipefail

: "${SCARLETT_PARITY_DISPOSABLE_DB:?CI must explicitly opt into disposable PostgreSQL tests}"
[[ "$SCARLETT_PARITY_DISPOSABLE_DB" == yes ]] || {
  echo 'SCARLETT_PARITY_DISPOSABLE_DB must be yes' >&2
  exit 2
}
: "${SCARLETT_PG_TEST_URL:?CI must configure its disposable PostgreSQL service URL}"

run_test() {
  local expected_min="$1"
  shift
  local output
  output=$(mktemp)
  if ! "$@" >"$output" 2>&1; then
    cat "$output"
    rm -f "$output"
    return 1
  fi
  cat "$output"
  local count
  count=$(sed -nE 's/^test result: ok\. ([0-9]+) passed;.*/\1/p' "$output" | tail -n 1)
  rm -f "$output"
  if [[ -z "$count" ]] || (( count < expected_min )); then
    echo "expected at least $expected_min executed tests, saw ${count:-0}: $*" >&2
    return 1
  fi
}

run_test 21 cargo test --locked -p scarlett-runtime --test dispatcher -- --include-ignored
run_test 4 cargo test --locked -p scarlett-runtime --test pg factory_schema::tests -- --include-ignored
run_test 3 cargo test --locked -p scarlett-runtime --example action_flight_trial
run_test 3 cargo test --locked -p scarlett-runtime --example dispatch_recovery_trial

run_trial() {
  local expected="$1"
  shift
  local output
  output=$(mktemp)
  if ! "$@" >"$output" 2>&1; then
    cat "$output"
    rm -f "$output"
    return 1
  fi
  cat "$output"
  if ! grep -Fq "$expected" "$output"; then
    echo "trial did not emit expected success marker: $expected" >&2
    rm -f "$output"
    return 1
  fi
  rm -f "$output"
}

run_trial 'Action-flight trial passed:' env \
  SCARLETT_ACTION_FLIGHT_TRIAL_DISPOSABLE_DB=yes \
  SCARLETT_ACTION_FLIGHT_TRIAL_DATABASE_URL="$SCARLETT_PG_TEST_URL" \
  cargo run --locked -p scarlett-runtime --example action_flight_trial
run_trial '"trial":"dispatch_recovery_trial"' env \
  SCARLETT_DISPATCH_RECOVERY_TRIAL_DISPOSABLE_DB=yes \
  SCARLETT_DISPATCH_RECOVERY_TRIAL_DATABASE_URL="$SCARLETT_PG_TEST_URL" \
  cargo run --locked -p scarlett-runtime --example dispatch_recovery_trial
