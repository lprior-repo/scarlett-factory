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

# These build families declare their entries as literal arrays and keep the src layout in dist.
{
    for file in "${manifests[@]}"; do
        case $file in
            stores/*/*/package.json|server-adapters/*/*/package.json|agent-sdks/*/*/package.json|auth/*/*/package.json) continue ;;
            packages/core/package.json|stores/*/package.json|server-adapters/*/package.json|agent-sdks/*/package.json|auth/*/package.json) ;;
            client-sdks/react/package.json|client-sdks/client-js/package.json|client-sdks/ai-sdk/package.json) ;;
            packages/auth/package.json|packages/_internal-core/package.json|packages/_external-types/package.json|packages/_llm-recorder/package.json|packages/_test-utils/package.json) ;;
            packages/_internals/auth/package.json|packages/_internals/deployer/package.json|packages/_internals/factory-contract/package.json|packages/_internals/find-workspaces/package.json|packages/_internals/voice/package.json|packages/_internals/workspace/package.json) ;;
            *) continue ;;
        esac
        config=${file%package.json}tsdown.config.ts
        if git -C "$upstream" cat-file -e "$pin:$config" 2>/dev/null; then
            contents=$(git -C "$upstream" show "$pin:$config")
            printf '%s\0%s\0%s\0' "$file" "$config" "$contents"
        fi
    done
} > "$scratch/tsdown"
git -C "$upstream" show "$pin:client-sdks/react/turbo.json" > "$scratch/react-turbo"

jq -n --arg revision "$pin" \
    --rawfile files "$scratch/files" --rawfile patterns "$scratch/workspaces" \
    --rawfile manifests "$scratch/manifests" --rawfile vendor "$scratch/vendor" \
    --rawfile tsdown "$scratch/tsdown" \
    --slurpfile react_turbo "$scratch/react-turbo" \
    --slurpfile lock "$scarlett/package-lock.json" '
    def nul: split("\u0000")[:-1];
    def triples: nul | . as $fields | range(0;length;3) as $i | $fields[$i:$i+3];
    def interface:
        {name, version, private:(.private == true), type, main, "module":.module, browser, types, typings,
         typesVersions, exports, imports, bin, man, files, publishConfig, scripts}
        | with_entries(select(.value != null));
    def tsdown_sources($config; $root; $paths; $tracked):
        (capture("(?m)^[ ]+entry: \\[(?<items>[^\\]]*)\\],").items
         // error("Expected a literal tsdown entry array in " + $config))
        | [split(",")[] | gsub("^\\s+|\\s+$"; "") | select(length > 0)
           | if test("^\u0027!?src/[A-Za-z0-9_./*-]+\\.ts\u0027$")
                or ($config == "client-sdks/react/tsdown.config.ts" and . == "\u0027src/hooks/!(shared|__tests__)/index.ts\u0027")
             then .[1:-1]
             else error("Unsupported tsdown entry in " + $config + ": " + .) end] as $entries
        | [ $entries[] | select(startswith("!") | not)
            | if . == "src/*/index.ts" then
                $paths[] | select(startswith($root + "src/"))
                | ltrimstr($root) | select(test("^src/[^/]+/index\\.ts$"))
              elif . == "src/hooks/!(shared|__tests__)/index.ts" then
                $paths[] | select(startswith($root + "src/hooks/"))
                | ltrimstr($root) | select(test("^src/hooks/[^/.][^/]*/index\\.ts$"))
                | select(. != "src/hooks/shared/index.ts" and . != "src/hooks/__tests__/index.ts")
              elif contains("*") then error("Unsupported tsdown glob in " + $config)
              else . end
            | . as $source
            | select($entries | index("!" + $source) | not)
            | if $tracked[$root + $source] then $source
              else error("Missing tsdown source in " + $config + ": " + $source) end ]
        | unique;
    def export_leaves($selector):
        if type == "object" or type == "array" then
            to_entries[] | .key as $key | .value | export_leaves($selector + [$key])
        else {selector:$selector, target:.} end;
    def classify_path($root; $tracked; $outputs; $assets; $relative):
        ($relative | sub("\\.(d\\.)?([cm]?js|[cm]?ts)$"; "")) as $stem
        | if $tracked[$root + $relative] then . + {mapping:"tracked", source:($root + $relative)}
          elif $relative != $stem and $outputs[$stem] then
              . + {mapping:"tsdown-entry", source:$outputs[$stem]}
          elif $assets[$relative] then . + $assets[$relative]
          else .mapping = "unresolved" end;
    def react_pattern($root; $exports; $outputs):
        .target as $target
        | if $root == "client-sdks/react/" and .selector[0] == "./hooks/*"
             and ($target | test("^\\./dist/hooks/\\*/index\\.(d\\.ts|js|cjs)$"))
             and ($exports | keys | map(select(contains("*")))) == ["./hooks/*"]
          then
            [ $outputs | to_entries[] | . as $entry
              | .key | capture("^dist/hooks/(?<hook>[^/]+)/index$").hook as $hook
              | ("./hooks/" + $hook) as $subpath
              | select($exports | has($subpath) | not)
              | {subpath:$subpath, target:($target | sub("\\*"; $hook)), source:$entry.value}
            ] | if length > 0 then . else error("No React hook entries match " + $target) end
          else [] end;
    def classify_export($root; $tracked; $outputs; $assets; $exports):
        .target as $target
        | if $target == null then .mapping = "blocked"
          elif ($target | type) != "string" then .mapping = "invalid"
          elif ($target | contains("*")) then
            react_pattern($root; $exports; $outputs) as $matches
            | if ($matches | length) > 0 then . + {mapping:"tsdown-pattern", matches:$matches}
              else .mapping = "pattern" end
          elif ($target | startswith("./") | not) then .mapping = "unresolved"
          else classify_path($root; $tracked; $outputs; $assets; ($target | ltrimstr("./")))
          end;
    def legacy_leaves:
        [ ("main", "module", "types", "typings", "browser", "bin") as $field
          | .[$field] | select(type == "string" or ($field == "bin" and type == "object"))
          | export_leaves([$field]) ];
    def legacy_target($root; $tracked; $outputs; $assets):
        if (.target | type) != "string" then .mapping = "invalid"
        elif (.target | (startswith("/") or test("(^|/)\\.\\.(/|$)") or contains("\\") or contains(":") or contains("*"))) then
            .mapping = "unresolved"
        else classify_path($root; $tracked; $outputs; $assets; (.target | ltrimstr("./"))) end;
    def react_assets($manifest; $tracked; $turbo):
        if $manifest.scripts["build:css"] == "tailwindcss -i src/ui/index.css -o dist/react.css"
           and ($turbo.tasks.build.dependsOn | index("build:css")) != null
           and $turbo.tasks["build:css"].outputs == ["dist/react.css"]
           and $tracked["client-sdks/react/src/ui/index.css"]
        then {"dist/react.css":{mapping:"build-input", source:"client-sdks/react/src/ui/index.css"}}
        else error("Cannot trace React stylesheet to its pinned build input") end;
    ($vendor | [triples | {path:.[0], sha256:.[1], interface:(.[2] | fromjson | interface)}]) as $bundles
    | ($files | nul) as $paths
    | (reduce $paths[] as $path ({}; .[$path] = true)) as $tracked
    | ($tsdown | [triples | {key:.[0], value:{config:.[1], contents:.[2]}}] | from_entries) as $configs
    | ($manifests | [triples | . as $fields | ($fields[2] | fromjson) as $manifest
        | $fields[0] as $path | ($path | rtrimstr("package.json")) as $root
        | {path:$path, membership:$fields[1]}
          + (if ($manifest | type) == "object" then
              $configs[$path] as $config
              | (if $config then
                  $config.contents | tsdown_sources($config.config; $root; $paths; $tracked)
                  | map({source:($root + .), outputStem:(sub("^src/"; "dist/") | rtrimstr(".ts"))})
                 else [] end) as $entries
              | ($entries | map({key:.outputStem, value:.source}) | from_entries) as $outputs
              | (if $root == "client-sdks/react/" then react_assets($manifest; $tracked; $react_turbo[0])
                 else {} end) as $assets
              | ($manifest | legacy_leaves | map(legacy_target($root; $tracked; $outputs; $assets))) as $legacy
              | {interface:($manifest | interface)}
              + (if $config then {tsdown:{config:$config.config, entries:$entries}} else {} end)
              + (if ($manifest | has("exports")) then
                  {exportTargets:[$manifest.exports | export_leaves([]) | classify_export($root; $tracked; $outputs; $assets; $manifest.exports)]}
                 else {} end)
              + (if ($legacy | length) > 0 then {legacyTargets:$legacy} else {} end)
             else {manifestType:($manifest | type)} end)]) as $packages
    | {
        revision: $revision,
        workspacePatterns: ($patterns | split("\n")[:-1]),
        upstreamFiles: $paths,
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
