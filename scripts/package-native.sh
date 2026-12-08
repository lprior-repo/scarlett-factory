#!/usr/bin/env bash
# Installs a native-only `dev` binary and the pinned Factory SPA into a prefix, all or nothing:
#   <prefix>/bin/dev
#   <prefix>/share/scarlett/studio                 (Factory SPA, served when MASTRACODE_UI_DIST is unset)
#   <prefix>/share/scarlett/licenses/mastra-<v>/LICENSE.md
#
# Usage:
#   cargo +stable build --offline --locked --release --features native-only --manifest-path rust/app/Cargo.toml
#   scripts/package-native.sh --prefix DIR --bin rust/app/target/release/dev
#
# Everything is staged inside DIR first. Nothing in DIR changes until the binary check and the SPA
# build have both succeeded; then the previous bin/dev and share/scarlett are moved aside and swapped
# in, and restored if any move fails.
#
# The binary must be the `native-only` build: it must carry the `scarlett-build-mode:native-only`
# marker and not the node-comparison marker. The default build spawns the Node comparison original.
# The SPA comes from scripts/build-studio-assets.sh, which needs network (or MASTRA_CLI_TGZ=<tarball>)
# and never runs inside Cargo. No service unit is installed, enabled or restarted.
#
# Launch root: the binary loads dotenv files from the checkout it was compiled in unless the process
# sets MASTRA_SKIP_DOTENV=true. Set it for any run outside that checkout, including release smoke.
set -euo pipefail

root=$(CDPATH='' cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
die() { printf 'package-native: %s\n' "$*" >&2; exit 1; }

prefix=""
bin=""
while [ $# -gt 0 ]; do
  case "$1" in
    --prefix) [ $# -ge 2 ] || die "--prefix needs a directory"; prefix="$2"; shift 2 ;;
    --bin) [ $# -ge 2 ] || die "--bin needs a path"; bin="$2"; shift 2 ;;
    -h|--help) sed -n '2,22p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) die "unknown argument: $1" ;;
  esac
done
[ -n "$prefix" ] || die "--prefix is required"
[ -n "$bin" ] || die "--bin is required"
[ -f "$bin" ] && [ -x "$bin" ] || die "$bin is not an executable file"
grep -q -a -F 'scarlett-build-mode:native-only' "$bin" \
  || die "$bin is not a native-only build (missing scarlett-build-mode:native-only marker)"
! grep -q -a -F 'scarlett-build-mode:node-comparison' "$bin" \
  || die "$bin is a node-comparison build; rebuild with --features native-only"

install -d -m 0755 -- "$prefix"
stage=$(mktemp -d "$prefix/.package-native.XXXXXX")
backup="$stage/previous"
mkdir -p -- "$backup"
aside=()
installed=()

rollback() {
  local rc=$?
  if [ "$rc" -ne 0 ]; then
    for item in "${installed[@]}"; do rm -rf -- "$prefix/$item"; done
    for item in "${aside[@]}"; do mv -- "$backup/$item" "$prefix/$item"; done
    printf 'package-native: failed; existing install in %s left unchanged or restored\n' "$prefix" >&2
  fi
  rm -rf -- "$stage"
  exit "$rc"
}
trap rollback EXIT

install -d -m 0755 -- "$stage/bin"
install -m 0755 -- "$bin" "$stage/bin/dev"
"$root/scripts/build-studio-assets.sh" --out "$stage/share/scarlett/studio"

# Promote: move each existing target aside, then move the staged one in. Rollback undoes only
# what this run did.
items=(bin/dev share/scarlett)
for item in "${items[@]}"; do
  mkdir -p -- "$(dirname -- "$prefix/$item")" "$(dirname -- "$backup/$item")"
  if [ -e "$prefix/$item" ]; then
    mv -- "$prefix/$item" "$backup/$item"
    aside+=("$item")
  fi
done
for item in "${items[@]}"; do
  mv -- "$stage/$item" "$prefix/$item"
  installed+=("$item")
done

printf 'packaged %s\n' "$prefix/bin/dev"
