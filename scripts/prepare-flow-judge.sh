#!/usr/bin/env bash
set -euo pipefail
shopt -s nullglob dotglob

fail() { printf '%s\n' "$1" >&2; exit 1; }
executable() {
  [[ -f $1 && -s $1 && -x $1 ]] || fail "Missing or invalid executable: $1"
}

(( $# == 4 )) || {
  echo 'Usage: bash scripts/prepare-flow-judge.sh OUT TITANIA_BIN_DIR DYLINT_TOOLS REGISTRY' >&2
  exit 2
}
for path in "$@" "${RUSTUP_HOME:-}" "${CARGO_HOME:-}"; do
  [[ $path == /* ]] || fail 'All paths including RUSTUP_HOME and CARGO_HOME must be absolute'
done
parent=$(realpath -e -- "$(dirname -- "$1")")
out=$parent/$(basename -- "$1")
[[ ! -e $out && ! -L $out ]] || fail "Output already exists: $out"
judge=$(realpath -e -- "$2/titania-check")
plugin=$(realpath -e -- "$2/libtitania_dylint.so")
tools=$(realpath -e -- "$3")
registry=$(realpath -e -- "$4")
chains=$(realpath -e -- "$RUSTUP_HOME/toolchains")
drivers=$(realpath -e -- "$tools/drivers")
executable "$judge"
[[ -f $plugin && -s $plugin ]] || fail "Invalid plugin: $plugin"

public=index.crates.io-1949cf8c6b5b557f
index=$registry/index/$public
roots=("$registry"/* "$registry"/{index,cache,src}/*)
(( ${#roots[@]} == 6 )) || fail 'Expected only a frozen crates.io index, cache and src'
unsafe=$(find "$registry" ! -type d ! -type f -print -quit)
[[ -z $unsafe ]] || fail "Unexpected registry link or special file: $unsafe"
grep -Eq '"dl"[[:space:]]*:[[:space:]]*"https://static\.crates\.io/crates"' "$index/config.json" || fail 'Expected public crates.io index'
[[ $(find "$index/.cache" -type f -size +0c -print -quit) ]] || fail 'Empty registry index'
archives=("$registry/cache/$public"/*.crate)
(( ${#archives[@]} )) || fail 'Empty registry cache'
for archive in "${archives[@]}"; do
  name=${archive##*/}
  src=$registry/src/$public/${name%.crate}
  [[ -f $archive && -s $archive && -f $src/Cargo.toml && -s $src/Cargo.toml && -f $src/.cargo-ok ]] || fail "Incomplete registry package: $name"
done

pin=$(awk -F'"' '$1 ~ /^channel[[:space:]]*=/ {print $2}' "$(dirname -- "${BASH_SOURCE[0]}")/../rust-toolchain.toml")
[[ $pin =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || fail 'Expected the pinned Scarlett Rust version'

nightlies=("$drivers"/*)
(( ${#nightlies[@]} )) || fail 'No Dylint drivers'
for dir in "${nightlies[@]}"; do
  name=${dir##*/}
  [[ $name == nightly-?*-x86_64-unknown-linux-gnu ]] || fail "Unexpected driver directory: $name"
  files=("$dir"/*)
  [[ ${#files[@]} == 1 && ! -L $dir && ! -L $dir/dylint-driver ]] || fail "Expected only a standalone driver in $dir"
  executable "$dir/dylint-driver"
done
for dir in "$pin-x86_64-unknown-linux-gnu" "${nightlies[@]##*/}"; do
  [[ ! -L $chains/$dir ]] || fail "Linked toolchain is not portable: $dir"
  for component in cargo rustc rustdoc rustfmt cargo-fmt cargo-clippy clippy-driver; do
    executable "$chains/$dir/bin/$component"
  done
done
dbs=("$tools/cargo/advisory-dbs"/advisory-db-?*)
(( ${#dbs[@]} )) || fail 'No offline advisory database'
for db in "${dbs[@]}"; do
  [[ $(find "$db/crates" -type f -name 'RUSTSEC-*.md' -size +0c -print -quit) ]] || fail "Empty advisory database: $db"
done

for path in "$registry" "$chains" "$drivers" "${dbs[@]}"; do
  [[ $out != "$path"/* ]] || fail "Output must be outside judge inputs: $path"
done
stage=$(mktemp -d -- "$parent/.flow-judge.XXXXXXXX")
trap 'rm -rf -- "$stage"' EXIT
mkdir -m 755 "$stage/bin" "$stage/advisory-dbs"
for src in "$CARGO_HOME"/bin/{rustup,cargo,rustdoc,rustc,rustfmt,cargo-fmt,cargo-clippy,clippy-driver} \
           "$tools"/bin/{cargo-dylint,dylint-link,cargo-deny}; do
  name=${src##*/}
  executable "$src"
  if [[ $name != rustup && $src -ef $CARGO_HOME/bin/rustup ]]; then
    ln "$stage/bin/rustup" "$stage/bin/$name"
  else
    install -m 755 "$src" "$stage/bin/$name"
  fi
done
probe=(--unshare-all --cap-drop ALL --new-session --die-with-parent --clearenv
       --ro-bind /usr /usr --proc /proc --dev /dev --tmpfs /tmp
       --ro-bind "$stage/bin" /judge-bin --ro-bind "$chains" /tmp/.rustup/toolchains
       --setenv HOME /tmp --setenv PATH /judge-bin:/usr/bin --setenv CARGO_NET_OFFLINE true)
for path in /bin /sbin /lib /lib64; do
  if [[ -L $path ]]; then probe+=(--symlink "$(readlink -- "$path")" "$path"); fi
done
if [[ -d /etc/alternatives ]]; then probe+=(--ro-bind /etc/alternatives /etc/alternatives); fi
bwrap "${probe[@]}" --remount-ro / --chdir /tmp -- /usr/bin/sh -ec '
  printf "int main(void) { return 0; }\n" | clang -fuse-ld=lld -x c - -o /tmp/probe
  for pin in "$@"; do
    export RUSTUP_TOOLCHAIN=$pin
    for program in cargo rustc rustdoc rustfmt clippy-driver; do
      "$program" --version >/dev/null
    done
    cargo fmt --version >/dev/null
    cargo clippy --version >/dev/null
  done
  cargo dylint --version >/dev/null
  cargo deny --version >/dev/null
' sh "$pin" "${nightlies[@]##*/}" || fail 'Offline compiler or linker unavailable in the judge sandbox'
ln -sT "$plugin" "$stage/libtitania_dylint.so"
ln -sT "$chains" "$stage/toolchains"
ln -sT "$registry" "$stage/registry"
ln -sT "$drivers" "$stage/drivers"
ln -s -- "${dbs[@]}" "$stage/advisory-dbs/"
chmod 755 "$stage"
mv -nT -- "$stage" "$out"
[[ ! -d $stage ]] || fail "Output already exists: $out"
trap - EXIT
printf -- '--judge %q --judge-tools %q\n' "$judge" "$out"
