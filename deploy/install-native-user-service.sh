#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
native_env="${HOME}/.config/scarlett/native.env"
target_dir="${CARGO_TARGET_DIR:-${repo_root}/rust/app/target}"

if [[ "$target_dir" != /* ]]; then
  target_dir="${repo_root}/${target_dir}"
fi

if [[ ! -f "$native_env" ]]; then
  printf 'Create %s from %s, set a dedicated database and encryption key, then run this installer again.\n' "$native_env" "$repo_root/deploy/native.env.example" >&2
  exit 1
fi

cd "$repo_root"
export CARGO_TARGET_DIR="$target_dir"
cargo build --locked --release --manifest-path "$repo_root/rust/app/Cargo.toml"
cargo build --locked --release --manifest-path "$repo_root/rust/velvet-feeder-rs/Cargo.toml"
cargo build --locked --release --manifest-path "$repo_root/rust/velvet-merge-rs/Cargo.toml"
root="$HOME/.local/lib/scarlett-native"
mkdir -p "$root"
release=$(mktemp -d "$root/release.XXXXXXXX")
trap 'rm -rf -- "$release"' EXIT
"$repo_root/scripts/build-web.sh" "$release/ui"
install -m 0755 "$target_dir/release/dev" "$release/scarlett-native"
install -m 0755 "$target_dir/release/velvet-feeder" "$release/scarlett-velvet-feeder"
install -m 0755 "$target_dir/release/velvet-merge" "$release/scarlett-velvet-merge"
mkdir "$release/systemd"
unit_dir="$HOME/.config/systemd/user"
mkdir -p "$unit_dir"
for source in "$repo_root"/deploy/systemd/scarlett-native*.service; do
  unit=${source##*/}
  install -m 0644 "$source" "$release/systemd/$unit"
  install -m 0644 "$source" "$unit_dir/$unit"
done
ln -s "$release" "$release.next"
mv -Tf "$release.next" "$root/current"
trap - EXIT
printf 'Installed Scarlett, the Dioxus UI and both Velvet workers in %s. Service state is unchanged. Run systemctl --user daemon-reload before starting or restarting the native service.\n' "$release"
