#!/usr/bin/env bash
# Source-language gate for the standalone Rust / Dioxus / Bash migration.
#
# Usage: check-source-languages.sh [REPO_ROOT]
#
# Lists paths with `git ls-files -z --cached --others --exclude-standard` under
# REPO_ROOT (default: the repository holding this script). Ignored untracked
# outputs are not listed. Tracked files are always scanned, even in directories
# normally used for build output or unpacked dependencies.
#
# Output (stdout): one line per offending path, `<reason>\t<shell-quoted path>`,
# sorted in the C locale, each path reported once. Counts go to stderr.
# Exit: 0 clean, 1 offenders found, 2 usage or environment error.
#
# Reasons (first matching rule wins):
#   disallowed-language:<lang>  a file-name extension component (x.ts, x.ts.bak,
#                               .py) or a Ruby build name (Rakefile)
#   non-bash-shebang:<interp>   #! interpreter other than bash/cargo/rust-script
#   unparseable-shebang         #! line with no interpreter
#   embedded-script             html/htm/svg text containing <script, javascript:
#                               or an inline on<event>= attribute
#   unknown-text:<ext|none>     text file outside the allow list (fails closed)
#   unscanned-directory         directory entry or symlink to a directory
#   dangling-symlink, external-symlink, not-regular-file, unreadable
#
# Allowed text: Rust (.rs), Bash (.sh/.bash or a bash shebang), declarative
# configuration and data (toml, lock, json, yaml, csv, ini, xml, unit files,
# env, dotfile ignore lists), Markdown and CSS. Non-text files (images, fonts,
# wasm, archives) are skipped unless their name is a disallowed language.
# Empty and whitespace-only files are skipped.

set -euo pipefail
export LC_ALL=C

die() {
  printf 'check-source-languages: %s\n' "$*" >&2
  exit 2
}

usage() {
  printf 'usage: %s [REPO_ROOT]\n' "${0##*/}"
}

case ${1-} in
  -h | --help)
    usage
    exit 0
    ;;
esac
if (($# > 1)); then
  usage >&2
  exit 2
fi

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P) ||
  die "cannot resolve script directory"
root=${1-}
if [[ -z $root ]]; then
  root=$(git -C "$script_dir" rev-parse --show-toplevel 2>/dev/null) ||
    die "not inside a git repository; pass REPO_ROOT"
fi
cd -P -- "$root" || die "cannot enter $root"
root=$PWD

tmp=$(mktemp -d) || die "mktemp failed"
trap 'rm -rf -- "$tmp"' EXIT
list=$tmp/list
out=$tmp/out
: >"$out"

git ls-files -z --cached --others --exclude-standard >"$list" ||
  die "git ls-files failed in $root"

scanned=0
skipped_nontext=0


# $1: lowercase base name. Prints the disallowed language and returns 0, else returns 1.
name_language() {
  local name=$1 rest part stem
  # Dot-led names (.py, .env.ts): every component is an extension candidate, the
  # leading dot is not a separator. Other names: only components after the stem.
  rest=${name#.}
  stem=${rest%%.*}
  case $stem in
    rakefile | gemfile | guardfile | vagrantfile | podfile | brewfile)
      echo ruby
      return 0
      ;;
  esac
  if [[ $name != .* ]]; then
    [[ $rest == *.* ]] || return 1
    rest=${rest#*.}
  fi
  while [[ -n $rest ]]; do
    part=${rest%%.*}
    if [[ $rest == *.* ]]; then
      rest=${rest#*.}
    else
      rest=
    fi
    case $part in
      js | jsx | mjs | cjs | mts | cts | ts | tsx | mdx)
        echo javascript-typescript
        return 0
        ;;
      py | pyi | pyw | pyc | pyo | ipynb)
        echo python
        return 0
        ;;
      rb | rake | gemspec | erb)
        echo ruby
        return 0
        ;;
      sql)
        echo sql
        return 0
        ;;
      zsh | fish | ksh | csh | tcsh | nu | ps1 | bat | cmd)
        echo non-bash-shell
        return 0
        ;;
      pl | pm | php | lua | coffee | vue | svelte)
        echo other-scripting
        return 0
        ;;
    esac
  done
  return 1
}

flag() {
  printf '%s\t%q\n' "$1" "$2" >>"$out"
}

scan_one() {
  local rel=$1 base lbase ext first line interp t lang target rc=0 shebang_ok=0 isdir=0
  local -a toks

  if [[ $rel == */ ]]; then
    rel=${rel%/}
    isdir=1
  fi


  # Tracked in the index but absent from the worktree: nothing on disk to scan.
  if [[ ! -e $rel && ! -L $rel ]]; then
    return 0
  fi
  scanned=$((scanned + 1))
  if [[ -L $rel && ! -e $rel ]]; then
    flag dangling-symlink "$rel"
    return 0
  fi
  if ((isdir)) || [[ -d $rel ]]; then
    flag unscanned-directory "$rel"
    return 0
  fi
  if [[ -L $rel ]]; then
    target=$(realpath -e -- "$rel") || die "cannot resolve symlink $(printf '%q' "$rel")"
    if [[ $target != "$root/"* ]]; then
      flag external-symlink "$rel"
      return 0
    fi
  fi
  if [[ ! -f $rel ]]; then
    flag not-regular-file "$rel"
    return 0
  fi
  if [[ ! -r $rel ]]; then
    flag unreadable "$rel"
    return 0
  fi

  base=${rel##*/}
  lbase=${base,,}
  if lang=$(name_language "$lbase"); then
    flag "disallowed-language:$lang" "$rel"
    return 0
  fi

  # Shebang first, so an entrypoint is judged even when it holds NUL bytes.
  IFS= read -r -n 512 first <"$rel" 2>/dev/null || true
  first=${first#$'\xef\xbb\xbf'}
  first=${first%$'\r'}
  if [[ $first == '#!'* && $first != '#!['* ]]; then
    line=${first:2}
    read -r -a toks <<<"$line" 2>/dev/null || true
    if ((${#toks[@]} == 0)); then
      flag unparseable-shebang "$rel"
      return 0
    fi
    interp=${toks[0]##*/}
    if [[ $interp == env ]]; then
      interp=
      for t in "${toks[@]:1}"; do
        case $t in
          -* | *=*) continue ;;
        esac
        interp=${t##*/}
        break
      done
    fi
    case $interp in
      '')
        flag unparseable-shebang "$rel"
        return 0
        ;;
      bash | cargo | rust-script)
        shebang_ok=1
        ;;
      *)
        flag "non-bash-shebang:$interp" "$rel"
        return 0
        ;;
    esac
  fi
  if ((shebang_ok)); then
    return 0
  fi

  grep -Iq . -- "$rel" 2>/dev/null || rc=$?
  if ((rc == 1)); then
    skipped_nontext=$((skipped_nontext + 1))
    return 0
  elif ((rc > 1)); then
    flag unreadable "$rel"
    return 0
  fi

  case $lbase in
    license | licence | readme | notice | copying | changelog | authors | codeowners)
      return 0
      ;;
  esac
  if [[ $lbase == *.* ]]; then
    ext=${lbase##*.}
  else
    ext=none
  fi
  # rust-anything records HTTP response bodies as <case>.body beside the case toml; the tool fixes the name.
  if [[ $ext == body && $rel == rust/app-cases/http/* ]]; then
    return 0
  fi
  case $ext in
    rs | sh | bash | toml | lock | md | markdown | css | json | jsonl | yaml | yml | csv | tsv | txt | ini | xml | service | timer | socket | env | example | gitignore | gitattributes | dockerignore | editorconfig | gitkeep | sha256)
      ;;
    html | htm | svg)
      if grep -qiE '<script|javascript:|[[:space:]]on[a-z]+[[:space:]]*=' -- "$rel"; then
        flag embedded-script "$rel"
      fi
      ;;
    *)
      flag "unknown-text:$ext" "$rel"
      ;;
  esac
  return 0
}

# fd 3 keeps the NUL-separated list separate from any stdin the checks use.
while IFS= read -r -d '' -u 3 rel; do
  scan_one "$rel"
done 3<"$list"

offenders=0
if [[ -s $out ]]; then
  LC_ALL=C sort -u -o "$out" "$out"
  cat -- "$out"
  offenders=$(wc -l <"$out")
  offenders=${offenders//[[:space:]]/}
fi
printf 'check-source-languages: scanned=%d offenders=%s skipped_nontext=%d\n' \
  "$scanned" "$offenders" "$skipped_nontext" >&2

if [[ -s $out ]]; then
  exit 1
fi
exit 0
