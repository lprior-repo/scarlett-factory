#!/usr/bin/env bash
set -euo pipefail

here=$(cd -- "$(dirname -- "$0")" && pwd)
crate=$(cd "$here/../.." && pwd)
name=${crate##*/}
filter=${1-}
tests=()
case "$name" in
  factory-boards)
    scratch=${BOARDS_MUTANTS_DIR:-$HOME/.cache/boards-mutants}
    read -r -a tests <<<"${BOARDS_MUTANTS_TEST_ARGS:-}"
    ;;
  factory-board-workflow)
    scratch=${FBW_MUTANTS_DIR:-$HOME/.cache/fbw-mutants}
    tests=(--test start_coordinator_replay)
    ;;
  factory-turn)
    scratch=${AH_MUTANTS_DIR:-$HOME/.cache/ah-mutants}
    tests=(--test approval_park --test replay_approval_classes)
    ;;
  factory-slack) scratch=${SLACK_MUTANTS_DIR:-$HOME/.cache/factory-slack-mutants} ;;
  *) echo "Run the crate's tests/mutants/run.sh" >&2; exit 2 ;;
esac
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cache/scarlett-mutants-target}"
mkdir -p "$scratch"
root=$(mktemp -d "$scratch/run.XXXXXXXX")
trap 'rm -rf -- "$root"' EXIT
work="$root/$name"
for manifest in "$crate"/../*/Cargo.toml; do
  dep=${manifest%/*}
  [[ ${dep##*/} == "$name" ]] || ln -s "$dep" "$root/"
done
rsync -a --exclude target "$crate/" "$work/"
run_tests() {
  timeout 900 cargo test --locked --offline -q --manifest-path "$work/Cargo.toml" "${tests[@]}" >"$root/test.log" 2>&1
}
if ! run_tests; then
  echo "Baseline failed for $name" >&2
  tail -n 30 "$root/test.log" >&2
  exit 2
fi
caught=0 survived=0 broken=0
while IFS= read -r line; do
  [[ -n "$line" && "$line" != \#* ]] || continue
  id=${line%% @@@ *}
  [[ $id == *"$filter"* ]] || continue
  fields=${line#* @@@ }
  file=${fields%% @@@ *}
  [[ ( $file == src/* || $file == tests/* ) && $file != *..* && -f "$work/$file" && ! -L "$work/$file" ]] || exit 2
  : >"$root/test.log"
  if ! MUTATION="$line" perl -0777 -i -pe '
    my (undef, undef, $from, $to) = split / @@@ ?/, $ENV{MUTATION}, 4;
    $to =~ s/\\n/\n/g;
    my $n = () = /$from/g;
    die "expected one match, got $n\n" unless $n == 1;
    s/$from/$to/;
  ' "$work/$file"; then
    echo "BROKEN   $id"
    broken=$((broken+1))
  elif run_tests; then
    echo "SURVIVED $id"
    survived=$((survived+1))
  elif [[ $? == 101 ]] && grep -q '^test result: FAILED' "$root/test.log"; then
    echo "CAUGHT   $id"
    caught=$((caught+1))
  else
    echo "BROKEN   $id"
    broken=$((broken+1))
    tail -n 8 "$root/test.log" >&2
  fi
  if [[ $name == factory-boards && -n ${BOARDS_MUTANTS_LOG_DIR:-} ]]; then
    cp "$root/test.log" "$BOARDS_MUTANTS_LOG_DIR/$id.log"
  fi
  cp -- "$crate/$file" "$work/$file"
done <"$here/list.txt"
echo "mutants: $((caught+survived+broken))  caught: $caught  survived: $survived  broken: $broken"
((caught > 0 && survived == 0 && broken == 0))
