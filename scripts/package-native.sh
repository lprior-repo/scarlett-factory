#!/usr/bin/env bash
# Installs a native-only `dev` build and the pinned Factory SPA into a prefix as an immutable release:
#   <prefix>/releases/<id>/bin/dev
#   <prefix>/releases/<id>/share/scarlett/studio                  (Factory SPA)
#   <prefix>/releases/<id>/share/scarlett/licenses/mastra-<v>/LICENSE.md
#   <prefix>/current  -> releases/<id>                           (switched with one rename)
#   <prefix>/bin/dev  -> ../current/bin/dev
#
# Owned paths: releases/, current, bin/dev, and .package-native.lock. Nothing else under the prefix is
# read, moved or deleted, so unrelated siblings (including other files under share/) survive.
#
# Usage:
#   cargo +stable build --offline --locked --release --features native-only --manifest-path rust/app/Cargo.toml
#   scripts/package-native.sh --prefix DIR --bin rust/app/target/release/dev
#
# The release is built and checked completely inside releases/.stage-<id>, then renamed to
# releases/<id>. The switch of current is a single rename(2) of a symlink. Power loss or SIGKILL before
# the switch leaves current on the previous release; a stale .stage-* dir is removed by the next run.
# Previous releases are kept; prune them by hand. Only one run may execute at a time (flock).
#
# The binary must be native-only: `dev --build-mode` (run here, on the staged binary and again on the
# installed one) must print exactly `scarlett-build-mode:native-only`. The default build spawns the Node
# comparison original. The SPA comes from scripts/build-studio-assets.sh, which needs network (or
# MASTRA_CLI_TGZ=<tarball>) and never runs inside Cargo. No service unit is installed or restarted.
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
    -h|--help) sed -n '2,25p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) die "unknown argument: $1" ;;
  esac
done
[ -n "$prefix" ] || die "--prefix is required"
[ -n "$bin" ] || die "--bin is required"
[ -f "$bin" ] && [ -x "$bin" ] || die "$bin is not an executable file"

marker='scarlett-build-mode:native-only'
check_mode() {
  local out
  out=$("$1" --build-mode 2>/dev/null) || die "$1 --build-mode failed"
  [ "$out" = "$marker" ] || die "$1 reports build mode '$out'; need a native-only build (--features native-only)"
}
check_mode "$bin"

install -d -m 0755 -- "$prefix"
exec 9>"$prefix/.package-native.lock"
flock -n 9 || die "another package-native run holds $prefix/.package-native.lock"

install -d -m 0755 -- "$prefix/releases" "$prefix/bin"
[ ! -e "$prefix/bin/dev" ] || [ -L "$prefix/bin/dev" ] \
  || die "$prefix/bin/dev is a regular file; remove it so bin/dev can become a link to current"
rm -rf -- "$prefix/releases"/.stage-*

id="$(date -u +%Y%m%dT%H%M%SZ)-$(sha256sum -- "$bin" | cut -c1-12)"
rel="$prefix/releases/$id"
stage="$prefix/releases/.stage-$id"
[ ! -e "$rel" ] || die "$rel already exists"

prev=""
if [ -L "$prefix/current" ]; then prev=$(readlink -- "$prefix/current"); fi

rel_made=0
switched=0
rollback() {
  local rc=$?
  if [ "$rc" -ne 0 ]; then
    if [ "$switched" -eq 1 ]; then
      if [ -n "$prev" ]; then
        ln -sfn -- "$prev" "$prefix/current.new" && mv -T -- "$prefix/current.new" "$prefix/current"
      else
        rm -f -- "$prefix/current" "$prefix/bin/dev"
      fi
    fi
    [ "$rel_made" -eq 0 ] || rm -rf -- "$rel"
    rm -rf -- "$stage"
    printf 'package-native: failed; current still points at %s\n' "${prev:-nothing}" >&2
  fi
  exec 9>&-
  exit "$rc"
}
trap rollback EXIT

install -d -m 0755 -- "$stage/bin"
install -m 0755 -- "$bin" "$stage/bin/dev"
check_mode "$stage/bin/dev"
"$root/scripts/build-studio-assets.sh" --out "$stage/share/scarlett/studio"

mv -T -- "$stage" "$rel"
rel_made=1

# bin/dev is a link through current, so it is set before the switch and needs no second rename.
ln -sfn -- ../current/bin/dev "$prefix/bin/dev.new"
mv -T -- "$prefix/bin/dev.new" "$prefix/bin/dev"

ln -sfn -- "releases/$id" "$prefix/current.new"
mv -T -- "$prefix/current.new" "$prefix/current"
switched=1

check_mode "$prefix/bin/dev"
printf 'packaged %s (release %s)\n' "$prefix/bin/dev" "$id"
