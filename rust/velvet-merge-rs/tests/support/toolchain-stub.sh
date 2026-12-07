#!/usr/bin/env bash
# Stand-in for git, gh, jj and moon (installed under each of those names). Records every call
# as `<tool> [<cwd relative to HOME>] <args>` in $HOME/calls.log and answers from $HOME/scn/*,
# so a merge pass never touches a real repository, GitHub or gate.
tool=$(basename "$0")
home=$(cd "$HOME" && pwd -P)
here=$(pwd -P)
rel=${here#"$home"}
echo "$tool [${rel:-/}] $*" >> "$HOME/calls.log"
scn="$HOME/scn"
case "$tool $1 $2" in
  "git ls-remote "*) printf '%s\trefs/heads/main\n' "$(cat "$scn/live_main")" ;;
  "git rev-parse --show-toplevel") echo "$HOME/src/isoloated/vb-automerge" ;;
  "git rev-parse --verify") cat "$scn/pull_head" ;;
  "git rev-parse HEAD") cat "$scn/main_head" ;;
  "jj root "*) echo "$HOME/src/isoloated/vb-automerge" ;;
  "git worktree add") mkdir -p "$4" && : > "$4/.git" ;;
  "git merge --abort") ;;
  "git merge "*)
    if [ -f "$scn/merge_fail" ]; then
      echo "Auto-merging a.txt"
      echo "CONFLICT (content): Merge conflict in a.txt" >&2
      exit 1
    fi ;;
  "git push "*)
    if [ -f "$scn/push_fail" ]; then echo "! [rejected] HEAD -> main (fetch first)" >&2; exit 1; fi ;;
  "moon ci "*)
    n=$(cat "$HOME/moon_calls" 2>/dev/null || echo 0)
    n=$((n + 1))
    echo "$n" > "$HOME/moon_calls"
    code=$(sed -n "${n}p" "$scn/moon_exits")
    echo "gate stdout $n"
    echo "gate stderr $n" >&2
    exit "${code:-0}" ;;
  "gh pr view") cat "$scn/pr.json" ;;
esac
exit 0
