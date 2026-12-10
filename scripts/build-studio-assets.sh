#!/usr/bin/env bash
# Packages the Factory SPA (`dist/factory`) from the exact Mastra CLI tarball pinned in
# package-lock.json, and installs it to an output directory. Cargo builds never run this
# and never touch the network: the Rust app finds the result by lookup at run time.
#
# Usage:
#   scripts/build-studio-assets.sh [--out DIR]          # default DIR: ${XDG_CACHE_HOME:-~/.cache}/scarlett/studio
#   scripts/build-studio-assets.sh --out PREFIX/share/scarlett/studio   # install next to an installed binary
#   MASTRA_CLI_TGZ=/path/mastra-1.40.3-alpha.12.tgz scripts/build-studio-assets.sh   # offline, local tarball
#   scripts/build-studio-assets.sh --regenerate-manifest   # rewrite scripts/studio-assets.sha256 (maintainers)
#
# Checks, in order: the tarball's sha512 against the lockfile `integrity`, then every extracted
# file's sha256 against scripts/studio-assets.sha256 with an exact file count. Nothing is written
# to DIR until both pass. Upstream LICENSE.md is installed beside DIR, not inside it, because the
# original does not serve it and the SPA directory is served verbatim.
#
# Requires: bash, curl (only when MASTRA_CLI_TGZ is unset), jq, openssl, tar, sha256sum, base64.
set -euo pipefail

root=$(CDPATH='' cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
lock="$root/package-lock.json"
manifest="$root/scripts/studio-assets.sha256"
package_key="node_modules/mastra"

die() { printf 'build-studio-assets: %s\n' "$*" >&2; exit 1; }

out=""
regenerate=0
while [ $# -gt 0 ]; do
  case "$1" in
    --out) [ $# -ge 2 ] || die "--out needs a directory"; out="$2"; shift 2 ;;
    --regenerate-manifest) regenerate=1; shift ;;
    -h|--help) sed -n '2,15p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) die "unknown argument: $1" ;;
  esac
done
[ -n "$out" ] || out="${XDG_CACHE_HOME:-$HOME/.cache}/scarlett/studio"

version=$(jq -er --arg k "$package_key" '.packages[$k].version' "$lock") || die "no $package_key in lockfile"
resolved=$(jq -er --arg k "$package_key" '.packages[$k].resolved' "$lock")
integrity=$(jq -er --arg k "$package_key" '.packages[$k].integrity' "$lock")
[ "$version" = "1.40.3-alpha.12" ] || die "lockfile pins mastra $version, expected 1.40.3-alpha.12"

work=$(mktemp -d "${TMPDIR:-/tmp}/studio-assets.XXXXXX")
trap 'rm -rf "$work"' EXIT

tgz="$work/mastra.tgz"
if [ -n "${MASTRA_CLI_TGZ:-}" ]; then
  cp -- "$MASTRA_CLI_TGZ" "$tgz"
else
  curl -fsSL --proto '=https' --tlsv1.2 -o "$tgz" "$resolved"
fi

actual="sha512-$(openssl dgst -sha512 -binary "$tgz" | base64 -w0)"
[ "$actual" = "$integrity" ] || die "tarball integrity mismatch: got $actual, lockfile has $integrity"

tar -xzf "$tgz" -C "$work" package/dist/factory package/LICENSE.md
src="$work/package/dist/factory"
[ -f "$src/index.html" ] || die "tarball has no dist/factory/index.html"

if [ "$regenerate" -eq 1 ]; then
  (cd "$src" && find . -type f -print0 | sort -z | xargs -0 sha256sum) > "$manifest"
  printf 'wrote %s (%s files, mastra %s)\n' "$manifest" "$(wc -l < "$manifest")" "$version"
  exit 0
fi

[ -f "$manifest" ] || die "missing $manifest"
files=$(cd "$src" && find . -type f | wc -l)
expected=$(wc -l < "$manifest")
[ "$files" = "$expected" ] || die "file count $files, manifest lists $expected"
(cd "$src" && sha256sum --strict --quiet -c "$manifest") || die "file checksums do not match $manifest"

stage="$work/stage"
cp -a "$src" "$stage"

license_dir="$(dirname -- "$out")/licenses/mastra-$version"
mkdir -p "$(dirname -- "$out")"
rm -rf -- "$out" "$license_dir"
mv -- "$stage" "$out"
mkdir -p -- "$license_dir"
cp -- "$work/package/LICENSE.md" "$license_dir/LICENSE.md"

printf 'installed mastra %s Factory SPA (%s files) to %s\nlicense: %s\n' \
  "$version" "$files" "$out" "$license_dir/LICENSE.md"
