#!/usr/bin/env bash
# Runs each PostgreSQL test named in ci-database-tests.txt. The script fails if
# a listed test does not exist, does not run, or does not pass.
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

list="$(dirname -- "${BASH_SOURCE[0]}")/ci-database-tests.txt"
[[ -r "$list" ]] || {
  echo "missing test list: $list" >&2
  exit 2
}

entries=()
while IFS= read -r line; do
  [[ -z "$line" || "$line" == \#* ]] && continue
  entries+=("$line")
done <"$list"
(( ${#entries[@]} > 0 )) || {
  echo "test list has no entries: $list" >&2
  exit 2
}

failed=0
passed=0
for entry in "${entries[@]}"; do
  read -r package target name extra <<<"$entry"
  if [[ -z "${name:-}" || -n "${extra:-}" ]]; then
    echo "malformed entry (want: <package> <target> <test name>): $entry" >&2
    exit 2
  fi
  [[ "$package" =~ ^[a-z0-9_-]+$ && "$target" =~ ^(lib|bin:[a-z0-9_-]+|[a-z0-9_-]+)$ && "$name" =~ ^[a-z0-9_]+$ ]] || {
    echo "unsafe characters in entry: $entry" >&2
    exit 2
  }
  case "$target" in
    lib) target_args=(--lib) ;;
    bin:*) target_args=(--bin "${target#bin:}") ;;
    *) target_args=(--test "$target") ;;
  esac

  output=$(mktemp)
  if ! cargo test --locked -p "$package" "${target_args[@]}" -- --include-ignored "$name" >"$output" 2>&1; then
    cat "$output"
    rm -f "$output"
    echo "listed test failed: $package $target $name" >&2
    failed=1
    continue
  fi
  cat "$output"
  if grep -Eq "^test ([^ ]*::)?${name} \.\.\. ok$" "$output"; then
    passed=$((passed + 1))
  else
    echo "listed test did not run and pass: $package $target $name" >&2
    failed=1
  fi
  rm -f "$output"
done

if (( failed != 0 )); then
  echo "database tests: $passed of ${#entries[@]} listed tests passed; failures above" >&2
  exit 1
fi
echo "database tests: all ${#entries[@]} listed tests passed"
