#!/usr/bin/env bash
set -euo pipefail

cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
root=$PWD
export CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-6}
export RUST_TEST_THREADS=${RUST_TEST_THREADS:-6}
export CARGO_PROFILE_TEST_DEBUG=${CARGO_PROFILE_TEST_DEBUG:-0}
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$root/target}

runtime() {
  local output
  output=$(mktemp)
  trap 'rm -f -- "$output"' RETURN
  if ! cargo test --locked -p scarlett-runtime "$@" | tee "$output"; then
    return 1
  fi
  if ! grep -Eq '^test result: ok\. [1-9][0-9]* passed;' "$output"; then
    echo 'No matching workflow tests passed' >&2
    return 1
  fi
}

case "${1:-core}" in
  host)
    shift
    runtime --lib -- "${@:-flow::}"
    exit
    ;;
  postgres)
    shift
    [[ ${SCARLETT_TEST_DISPOSABLE_DB:-} == yes && -n ${SCARLETT_PG_WORKFLOW_TEST_URL:-} ]] || {
      echo 'Require SCARLETT_TEST_DISPOSABLE_DB=yes and SCARLETT_PG_WORKFLOW_TEST_URL' >&2
      exit 2
    }
    runtime --test durable_flow -- --include-ignored "${@:-owner_}"
    exit
    ;;
  core) if (( $# )); then shift; fi ;;
  *) echo 'Usage: bash scripts/test-flow-fast.sh [core [test modules...] | host [filters...] | postgres [filters...]]' >&2; exit 2 ;;
esac

source_dir=$root/crates/scarlett-flow
key=$(printf '%s' "$root" | sha256sum)
work=$CARGO_TARGET_DIR/flow-tests/${key%% *}
crate=$work/crates/scarlett-flow
mkdir -p "$crate/tests"
exec 9>"$work/lock"
flock 9

link() {
  if [[ ! $1 -ef $2 ]]; then
    ln -sT -- "$1" "$2"
  fi
}
link "$root/Cargo.toml" "$work/Cargo.toml"
link "$root/Cargo.lock" "$work/Cargo.lock"
for path in "$root"/crates/*; do
  [[ $path == "$source_dir" || ! -f $path/Cargo.toml ]] || link "$path" "$work/crates/${path##*/}"
done
for part in Cargo.toml src; do link "$source_dir/$part" "$crate/$part"; done
link "$source_dir/tests" "$crate/cases"

modules=("$@")
if (( ${#modules[@]} == 0 )); then
  for path in "$source_dir"/tests/*.rs; do
    name=${path##*/}
    modules+=("${name%.rs}")
  done
fi

args=(--lib)
index=0
for name in "${modules[@]}"; do
  if [[ ! $name =~ ^[a-zA-Z_][a-zA-Z_0-9]*$ || ! -f $source_dir/tests/$name.rs ]]; then
    echo "Unknown scarlett-flow test module: $name" >&2
    exit 2
  fi
  if (( index % 32 == 0 )); then
    file=flow_batch_$((index / 32))
    args+=(--test "$file")
    : >"$crate/tests/$file.new"
  fi
  printf '#[path = "../cases/%s.rs"] mod %s;\n' "$name" "$name" >>"$crate/tests/$file.new"
  (( ++index ))
  if (( index % 32 == 0 || index == ${#modules[@]} )); then
    if cmp -s "$crate/tests/$file.new" "$crate/tests/$file.rs"; then
      rm "$crate/tests/$file.new"
    else
      mv "$crate/tests/$file.new" "$crate/tests/$file.rs"
    fi
  fi
done
cargo test --locked --manifest-path "$work/Cargo.toml" -p scarlett-durable --no-fail-fast
cargo test --locked --manifest-path "$work/Cargo.toml" -p scarlett-flow --no-fail-fast "${args[@]}"
