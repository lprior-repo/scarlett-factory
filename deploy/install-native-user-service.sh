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
install -D -m 0755 "$target_dir/release/dev" "$HOME/.local/lib/scarlett-native/scarlett-native"
install -D -m 0644 "$repo_root/deploy/systemd/scarlett-native.service" "$HOME/.config/systemd/user/scarlett-native.service"
printf 'Installed the native binary and scarlett-native.service. The service is not enabled or started.\n'
