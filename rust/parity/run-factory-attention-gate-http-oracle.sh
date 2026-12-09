#!/usr/bin/env bash
set -euo pipefail
if (($# != 2)); then
    printf 'usage: %s SHIPPED_FACTORY_APP RUST_APP_BINARY\n' "${0##*/}" >&2
    exit 2
fi
source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
app_source=$(realpath -e -- "$1")
binary=$(realpath -e -- "$2")
[[ -x $binary ]] || { printf 'Rust binary is not executable: %s\n' "$binary" >&2; exit 2; }
for file in "$app_source"/.env*; do
    [[ ! -e $file || ${file##*/} == .env.example ]] || { printf 'Refusing runtime env file: %s\n' "$file" >&2; exit 2; }
done
for tool in bwrap initdb rsync; do
    command -v "$tool" >/dev/null || { printf 'Missing required tool: %s\n' "$tool" >&2; exit 2; }
done
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
    exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" \
        run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi
lab=$(mktemp -d "${TMPDIR:-/tmp}/pg.XXXXXX")
chmod 700 "$lab"
app="$lab/app"
mkdir -p "$app" "$lab/home" "$lab/mastra" "$lab/gate" "$lab/tmp"
rsync -a --exclude=node_modules --exclude=.mastra --exclude='.env*' --exclude=.git --exclude=target "$app_source/" "$app/"
ln -s "$app_source/node_modules" "$app/node_modules"
mkdir -p "$app/.mastra"
cp "$source_dir/factory-attention-gate-inputs.jsonl" "$lab/gate/factory-request-gate-inputs.jsonl"
cp "$source_dir/factory-welcome-template.html" "$lab/gate/factory-welcome-template.html"
initdb -D "$lab/pgdata" --auth=trust --username=factory >/dev/null
mkdir -p "$lab/pgsock"
bwrap --unshare-net --unshare-pid --die-with-parent --clearenv --ro-bind / / \
    --bind "$lab" "$lab" --bind "$lab/mastra" "$app/.mastra" --proc /proc --dev /dev \
    --setenv PATH "$PATH" --setenv HOME "$lab/home" --setenv TMPDIR "$lab/tmp" --setenv APP "$app" \
    --setenv BINARY "$binary" --setenv LAB "$lab" --setenv ROOT "$lab/gate" \
    /bin/bash "$source_dir/run-factory-request-gate-http-oracle.sh" --inner
