#!/usr/bin/env bash
# Mutation check for the start coordinator port.
#
# Each line of tests/mutants/list is `name @@@ file @@@ perl-regex @@@ replacement`. For every
# mutant, the crate is copied to a scratch dir, the regex is replaced exactly once in that copy,
# and the replay test runs. A mutant is CAUGHT when a test fails or hangs, SURVIVED when every
# test passes, and BROKEN when the mutant cannot be applied or the mutated crate does not compile
# (not a catch).
#
# Usage: tests/mutants/run.sh [name-filter]
set -u
here="$(cd "$(dirname "$0")" && pwd)"
crate="$(cd "$here/../.." && pwd)"
root="${FBW_MUTANTS_DIR:-$HOME/.cache/fbw-mutants}"
work="$root/factory-board-workflow"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cache/scarlett-fbw-mutants-target}"
export CARGO_NET_OFFLINE=true
filter="${1:-}"
tests=(--locked --test start_coordinator_replay)

mkdir -p "$work"
rsync -a --delete --exclude target "$crate/../mastra-contracts/" "$root/mastra-contracts/"
caught=0 survived=0 broken=0 total=0
while IFS= read -r line; do
  [[ -z "$line" || "$line" == \#* ]] && continue
  name=$(awk -F' @@@ ' '{print $1}' <<<"$line")
  file=$(awk -F' @@@ ' '{print $2}' <<<"$line")
  from=$(awk -F' @@@ ' '{print $3}' <<<"$line")
  to=$(awk -F' @@@ ' '{print $4}' <<<"$line")
  [[ -n "$filter" && "$name" != *"$filter"* ]] && continue
  total=$((total + 1))

  rsync -a --delete --exclude target "$crate/" "$work/"
  if ! perl -0777 -e '
      my ($f, $from, $to) = @ARGV;
      open my $h, "<", $f or die "open $f: $!\n";
      my $s = do { local $/; <$h> };
      close $h;
      my $n = () = $s =~ /$from/g;
      die "pattern matched $n times, need exactly 1\n" unless $n == 1;
      $s =~ s/$from/$to/;
      open my $o, ">", $f or die "write $f: $!\n";
      print $o $s;
      close $o;
    ' "$work/$file" "$from" "$to" 2>"$root/.apply.err"; then
    echo "BROKEN   $name: $(cat "$root/.apply.err")"
    broken=$((broken + 1))
    continue
  fi

  log="$root/.test.log"
  (cd "$work" && timeout 300 cargo test -q "${tests[@]}" >"$log" 2>&1)
  code=$?
  if grep -q "^error\[\|could not compile" "$log"; then
    echo "BROKEN   $name: mutated crate does not compile"
    broken=$((broken + 1))
  elif [[ $code -eq 0 ]]; then
    echo "SURVIVED $name"
    survived=$((survived + 1))
  elif [[ $code -eq 124 ]]; then
    echo "CAUGHT   $name (timed out)"
    caught=$((caught + 1))
  else
    echo "CAUGHT   $name"
    caught=$((caught + 1))
  fi
done <"$here/list"

echo "mutants: $total  caught: $caught  survived: $survived  broken: $broken"
[[ $survived -eq 0 && $broken -eq 0 && $total -gt 0 ]]
