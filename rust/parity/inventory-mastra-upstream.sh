#!/usr/bin/env bash
# Emit a source census, not a parity result. No npm install, checkout, or build is needed.
set -euo pipefail
export LC_ALL=C

if (( $# != 1 )); then
    printf 'Usage: bash %s /path/to/mastra-checkout\n' "$0" >&2
    exit 2
fi
upstream=$1
pin=f342fd8c07f68339b254d15efa4ce91028efb116
scarlett=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
if ! git -C "$upstream" cat-file -e "$pin^{commit}"; then
    printf 'Missing pinned upstream commit %s\n' "$pin" >&2
    exit 1
fi

scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
git -C "$upstream" ls-tree -rz --name-only "$pin" > "$scratch/files"
git -C "$upstream" show "$pin:pnpm-workspace.yaml" |
    awk '/^packages:$/ { packages=1; next } packages && /^  - / { print substr($0,5); next } { packages=0 }' > "$scratch/workspaces"
mapfile -t patterns < "$scratch/workspaces"
(( ${#patterns[@]} > 0 ))
# Only literal paths and one-level globs occur in this pin; fail if the pin's format changes.
for pattern in "${patterns[@]}"; do
    if [[ ! $pattern =~ ^[a-zA-Z0-9_-]+(/[a-zA-Z0-9_-]+)*(/\*)?$ ]]; then
        printf 'Unsupported workspace pattern: %s\n' "$pattern" >&2
        exit 1
    fi
done

manifests=()
while IFS= read -r -d '' file; do
    case $file in
        package.json|*/package.json) manifests+=("$file") ;;
    esac
done < "$scratch/files"
(( ${#manifests[@]} > 0 ))
printf '%s\n' "${manifests[@]/#/$pin:}" | git -C "$upstream" cat-file --batch > "$scratch/blobs"

{
    for file in "${manifests[@]}"; do
        read -r _ kind length
        [[ $kind == blob && $length =~ ^[0-9]+$ ]]
        IFS= read -r -N "$length" manifest
        IFS= read -r separator
        [[ -z $separator ]]
        case $file in
            package.json) membership=root ;;
            *)
                membership=outside-workspace
                directory=${file%/package.json}
                for pattern in "${patterns[@]}"; do
                    if [[ $pattern == */\* ]]; then
                        parent=${pattern%/*}
                        [[ ${directory%/*} == "$parent" && $directory != "$parent" ]] || continue
                    else
                        [[ $directory == "$pattern" ]] || continue
                    fi
                    membership=workspace
                    break
                done
                ;;
        esac
        printf '%s\0%s\0%s\0' "$file" "$membership" "$manifest"
    done
} < "$scratch/blobs" > "$scratch/manifests"

{
    for archive in "$scarlett"/vendor/*.tgz; do
        manifest=$(tar -xOf "$archive" package/package.json)
        sha=$(sha256sum < "$archive")
        printf '%s\0%s\0%s\0' "${archive#"$scarlett/"}" "${sha%% *}" "$manifest"
    done
} > "$scratch/vendor"

jq -n --arg revision "$pin" \
    --rawfile files "$scratch/files" --rawfile patterns "$scratch/workspaces" \
    --rawfile manifests "$scratch/manifests" --rawfile vendor "$scratch/vendor" \
    --slurpfile lock "$scarlett/package-lock.json" '
    def nul: split("\u0000")[:-1];
    def triples: nul | . as $fields | range(0;length;3) as $i | $fields[$i:$i+3];
    def interface:
        {name, version, private:(.private == true), type, main, "module":.module, browser, types, typings,
         typesVersions, exports, imports, bin, man, files, publishConfig, scripts}
        | with_entries(select(.value != null));
    ($vendor | [triples | {path:.[0], sha256:.[1], interface:(.[2] | fromjson | interface)}]) as $bundles
    | ($manifests | [triples | . as $fields | ($fields[2] | fromjson)
        | {path:$fields[0], membership:$fields[1]}
          + (if type == "object" then {interface:interface} else {manifestType:type} end)]) as $packages
    | {
        revision: $revision,
        workspacePatterns: ($patterns | split("\n")[:-1]),
        upstreamFiles: ($files | nul),
        upstreamPackages: $packages,
        scarlett: {
            archives: $bundles,
            packages: [$lock[0].packages | to_entries[]
                | select(.key | test("(^|/)node_modules/(mastra|mastracode|create-mastra|@mastra/[^/]+)$"))
                | . as $entry
                | (.key | split("node_modules/") | last) as $name
                | {path:.key, name:$name, version:.value.version,
                   resolved:.value.resolved, integrity:.value.integrity,
                   archive:([$bundles[] | select("file:" + .path == $entry.value.resolved) | .path] | first),
                   upstreamPaths:[$packages[] | select(.interface.name == $name) | .path]} ]
        }
    }'
