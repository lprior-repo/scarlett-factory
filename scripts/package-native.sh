#!/usr/bin/env bash
# Installs a native-only `dev` build and the pinned Factory SPA into a prefix as an immutable release:
#   <prefix>/releases/<id>/bin/dev
#   <prefix>/releases/<id>/share/scarlett/studio                  (Factory SPA)
#   <prefix>/releases/<id>/share/scarlett/licenses/mastra-<v>/LICENSE.md
#   <prefix>/current  -> releases/<id>                           (switched with one rename)
#   <prefix>/bin/dev  -> ../current/bin/dev                      (created once, after the switch)
#
# Owned paths: releases/, current, bin/dev, and .package-native.lock. Nothing else under the prefix is
# read, moved or deleted, so unrelated siblings (including other files under share/) survive.
#
# Usage:
#   cargo +stable build --offline --locked --release --features native-only --manifest-path rust/app/Cargo.toml
#   scripts/package-native.sh --prefix DIR --bin rust/app/target/release/dev
#
# The release is built and checked completely inside releases/.stage-<id>, then renamed to
# releases/<id>. The switch of current is a single rename(2) of a symlink. Failure before the switch
# leaves current and bin/dev untouched. Failure after the switch points current back at the previous
# release (or removes it on a first install) and removes a bin/dev this run created. If that restore
# itself fails, current still names the new release, so the new release is kept with bin/dev, and
# the error says so. Previous releases are kept; prune them by hand. Only one run may execute at a
# time (flock). A stale .stage-* dir from a killed run is removed by the next run.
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
    -h|--help) sed -n '2,27p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; exit 0 ;;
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

# Preflight every owned entry before anything changes.
id_re='^releases/[0-9]{8}T[0-9]{6}Z-[0-9a-f]{12}(-[0-9]+)?$'
if [ -e "$prefix/current" ] || [ -L "$prefix/current" ]; then
  [ -L "$prefix/current" ] || die "$prefix/current is not a symlink; move it aside first"
  prev=$(readlink -- "$prefix/current")
  [[ "$prev" =~ $id_re ]] || die "$prefix/current points at '$prev', not a releases/<id> this tool made"
  [ -x "$prefix/$prev/bin/dev" ] || die "$prefix/current points at $prev, which has no bin/dev"
else
  prev=""
fi
if [ -e "$prefix/bin/dev" ] || [ -L "$prefix/bin/dev" ]; then
  [ -L "$prefix/bin/dev" ] && [ "$(readlink -- "$prefix/bin/dev")" = "../current/bin/dev" ] \
    || die "$prefix/bin/dev exists and is not a link to ../current/bin/dev; move it aside first"
  bin_link_made=0
else
  bin_link_made=1
fi
install -d -m 0755 -- "$prefix/releases" "$prefix/bin"
rm -rf -- "$prefix/releases"/.stage-*

id="$(date -u +%Y%m%dT%H%M%SZ)-$(sha256sum -- "$bin" | cut -c1-12)-$$"
rel="$prefix/releases/$id"
stage="$prefix/releases/.stage-$id"
[ ! -e "$rel" ] || die "$rel already exists"

rel_made=0
switched=0
rollback() {
  local rc=$?
  if [ "$rc" -ne 0 ]; then
    local keep_release=0
    if [ "$switched" -eq 1 ]; then
      if [ -n "$prev" ]; then
        if ln -sfn -- "$prev" "$prefix/current.new" && mv -T -- "$prefix/current.new" "$prefix/current"; then
          printf 'package-native: failed; current restored to %s\n' "$prev" >&2
        else
          rm -f -- "$prefix/current.new"
          keep_release=1
          printf 'package-native: failed AND could not restore current; current still names new release %s, kept with its bin/dev\n' "$id" >&2
        fi
      else
        rm -f -- "$prefix/current"
      fi
    fi
    if [ "$keep_release" -eq 0 ] && [ "$bin_link_made" -eq 1 ]; then
      rm -f -- "$prefix/bin/dev"
    fi
    if [ "$rel_made" -eq 1 ] && [ "$keep_release" -eq 0 ]; then rm -rf -- "$rel"; fi
    [ "$rel_made" -eq 1 ] || rm -rf -- "$stage"
  fi
  exec 9>&-
  exit "$rc"
}
trap rollback EXIT

install -d -m 0755 -- "$stage/bin"
install -m 0755 -- "$bin" "$stage/bin/dev"
check_mode "$stage/bin/dev"
"$root/scripts/build-studio-assets.sh" --out "$stage/share/scarlett/studio"
# Explicit modes, independent of the packager's umask: directories 0755, files 0644 (bin/dev stays 0755).
find "$stage" -type d -exec chmod 0755 {} +
find "$stage" -type f -exec chmod 0644 {} +
chmod 0755 -- "$stage/bin/dev"

mv -T -- "$stage" "$rel"
rel_made=1

ln -sfn -- "releases/$id" "$prefix/current.new"
mv -T -- "$prefix/current.new" "$prefix/current"
switched=1

if [ "$bin_link_made" -eq 1 ]; then
  ln -s -- ../current/bin/dev "$prefix/bin/dev"
fi
check_mode "$prefix/bin/dev"
printf 'packaged %s (release %s)\n' "$prefix/bin/dev" "$id"
