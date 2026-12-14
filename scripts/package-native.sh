#!/usr/bin/env bash
set -euo pipefail

root=$(CDPATH='' cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
source "$root/deploy/native-release-guard.sh"
die() { printf 'package-native: %s\n' "$*" >&2; exit 1; }

prefix=""
bin=""
while [ $# -gt 0 ]; do
  case "$1" in
    --prefix) [ $# -ge 2 ] || die "--prefix needs a directory"; prefix="$2"; shift 2 ;;
    --bin) [ $# -ge 2 ] || die "--bin needs a path"; bin="$2"; shift 2 ;;
    -h|--help) printf 'Usage: %s --prefix DIRECTORY --bin RUST_SERVER\n' "${0##*/}"; exit 0 ;;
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
  [ "$out" = "$marker" ] || die "$1 reports build mode '$out', expected '$marker'"
}
install -d -m 0755 -- "$prefix"
exec 9>"$prefix/.package-native.lock"
flock -n 9 || die "another package-native run holds $prefix/.package-native.lock"

check_mode "$bin"
capabilities=$(native_release_capability "$bin") \
  || die "binary does not report a recognized release capability"
candidate_digest=$(sha256sum -- "$bin") || die "could not checksum candidate binary"
candidate_digest=${candidate_digest%% *}

id_re='^releases/[0-9]{8}T[0-9]{6}Z-[0-9a-f]{12}(-[0-9]+)?$'
if [ -e "$prefix/current" ] || [ -L "$prefix/current" ]; then
  [ -L "$prefix/current" ] || die "$prefix/current is not a symlink; move it aside first"
  prev=$(readlink -- "$prefix/current")
  [[ "$prev" =~ $id_re ]] || die "$prefix/current points at '$prev', not a releases/<id> this tool made"
  [ -x "$prefix/$prev/bin/dev" ] || die "$prefix/current points at $prev, which has no bin/dev"
  current_capabilities=$(native_release_manifest "$prefix/$prev" "$prefix/$prev/bin/dev" 2>/dev/null || true)
  native_package_replacement_allowed "$capabilities" "${current_capabilities:-unknown}" \
    || die "package-native cannot downgrade this prefix to an unsupported or unknown sidecar capability"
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
staged_capabilities=$(native_release_capability "$stage/bin/dev") \
  || die "staged binary does not report a recognized release capability"
staged_digest=$(sha256sum -- "$stage/bin/dev") || die "could not checksum staged binary"
staged_digest=${staged_digest%% *}
[ "$staged_capabilities" = "$capabilities" ] \
  || die "candidate capability changed after the package policy check"
[ "$staged_digest" = "$candidate_digest" ] \
  || die "candidate binary changed after the package policy check"
native_write_release_manifest "$stage/bin/dev" "$stage" \
  || die "could not write staged release capability manifest"
"$root/scripts/build-web.sh" "$stage/share/scarlett/studio"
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
