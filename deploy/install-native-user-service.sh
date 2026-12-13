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
ui=$(cd rust/web && dx build --platform web --release --locked --json-output |
  jq -Rer 'fromjson? | .json? | fromjson? | .BuildsFinished.client.path // empty')
test -s "$ui/index.html"
root="$HOME/.local/lib/scarlett-native"
mkdir -p "$root"
release=$(mktemp -d "$root/release.XXXXXXXX")
install -m 0755 "$target_dir/release/dev" "$release/scarlett-native"
cp -R "$ui" "$release/ui"
ln -s "$release" "$release.next"
mv -Tf "$release.next" "$root/current"
install -D -m 0644 "$repo_root/deploy/systemd/scarlett-native.service" "$HOME/.config/systemd/user/scarlett-native.service"
printf 'Installed Scarlett and the Dioxus UI in %s. Service state unchanged.\n' "$release"
