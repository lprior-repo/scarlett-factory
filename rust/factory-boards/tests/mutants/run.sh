#!/usr/bin/env bash
# Mutation check for the ProjectBoardCache port: the test suite (the captured-journal replay above all) must catch every one.
# Lines of the list starting with `#` are comments; the equivalent mutants are written there with their proof.
#
# Each line of tests/mutants/list is `name @@@ file @@@ perl-regex @@@ replacement`. For every
# mutant, the crate is copied to a scratch dir, the regex is replaced exactly once in that copy,
# and the whole test suite runs. A mutant is CAUGHT when a test fails or hangs, SURVIVED
# when every test passes, and BROKEN when the mutated crate does not compile (not a catch).
#
# Usage: tests/mutants/run.sh [name-filter]
set -u
here="$(cd "$(dirname "$0")" && pwd)"
crate="$(cd "$here/../.." && pwd)"
work="${BOARDS_MUTANTS_DIR:-$HOME/.cache/boards-mutants}/crate"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cache/scarlett-boards-mutant-target}"
export CARGO_NET_OFFLINE=true
filter="${1:-}"
# Extra arguments for `cargo test` (e.g. one test binary), and a place to keep each mutant's log.
test_args="${BOARDS_MUTANTS_TEST_ARGS:-}"
log_dir="${BOARDS_MUTANTS_LOG_DIR:-}"

mkdir -p "$work"
# The crate's path dependencies (and theirs) sit beside it in the repository; the scratch copy needs them
# beside it too, unmutated.
rust_dir="$(cd "$crate/.." && pwd)"
for dep in factory-board-engine mastra-contracts; do
  rsync -rlc --delete --exclude target "$rust_dir/$dep/" "$(dirname "$work")/$dep/"
done
# A scratch copy that fails before any mutation would "catch" every mutant: refuse to start then.
rsync -rlc --delete --exclude target "$crate/" "$work/"
if ! (cd "$work" && cargo test --locked -q $test_args >"$work/.baseline.log" 2>&1); then
  echo "baseline (unmutated copy) fails; see $work/.baseline.log" >&2
  exit 2
fi
caught=0 survived=0 broken=0 total=0
while IFS= read -r line; do
  [[ -z "$line" || "$line" == "#"* ]] && continue
  name=$(awk -F' @@@ ' '{print $1}' <<<"$line")
  file=$(awk -F' @@@ ' '{print $2}' <<<"$line")
  from=$(awk -F' @@@ ' '{print $3}' <<<"$line")
  to=$(awk -F' @@@ ' '{print $4}' <<<"$line")
  to=${to//\\n/$'\n'}
  [[ -n "$filter" && "$name" != *"$filter"* ]] && continue
  total=$((total + 1))

  # Not -a: a restored file must get a fresh mtime, or cargo reuses the previous mutant's build.
  rsync -rlc --delete --exclude target "$crate/" "$work/"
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
    ' "$work/$file" "$from" "$to" 2>"$work/.apply.err"; then
    echo "BROKEN   $name: $(cat "$work/.apply.err")"
    broken=$((broken + 1))
    continue
  fi

  log="$work/.test.log"
  (cd "$work" && timeout 300 cargo test --locked -q $test_args >"$log" 2>&1)
  code=$?
  [[ -n "$log_dir" ]] && cp "$log" "$log_dir/$name.log"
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
