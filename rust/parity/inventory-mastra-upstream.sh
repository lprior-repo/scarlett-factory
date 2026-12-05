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

# These pinned tsdown configurations expose their entry declarations as literals.
{
    for file in "${manifests[@]}"; do
        case $file in
            packages/_internals/auth/package.json|packages/_internals/deployer/package.json|packages/_internals/factory-contract/package.json|packages/_internals/find-workspaces/package.json|packages/_internals/voice/package.json|packages/_internals/workspace/package.json) ;;
            packages/_vendored/ai_v[4567]/package.json) ;;
            */*/*/package.json) continue ;;
            stores/*/package.json|server-adapters/*/package.json|agent-sdks/*/package.json|auth/*/package.json) ;;
            browser/*/package.json|channels/*/package.json|code-mode/*/package.json|deployers/*/package.json|embedders/*/package.json|integrations/*/package.json) ;;
            observability/*/package.json|pubsub/*/package.json|signals/*/package.json|voice/*/package.json|workflows/*/package.json|workspaces/*/package.json) ;;
            client-sdks/react/package.json|client-sdks/client-js/package.json|client-sdks/ai-sdk/package.json|mastracode/mastra-factory/package.json) ;;
            mastracode/factory/package.json|mastracode/sdk/package.json|mastracode/tui/package.json) ;;
            packages/auth/package.json|packages/_internal-core/package.json|packages/_external-types/package.json|packages/_llm-recorder/package.json|packages/_test-utils/package.json) ;;
            packages/core/package.json|packages/server/package.json|packages/agent-builder/package.json|packages/cli/package.json|packages/connect/package.json|packages/create-mastra/package.json) ;;
            packages/evals/package.json|packages/mcp/package.json|packages/rag/package.json) ;;
            packages/deployer/package.json|packages/editor/package.json|packages/fastembed/package.json|packages/loggers/package.json|packages/mcp-apps-components/package.json) ;;
            packages/mcp-docs-server/package.json|packages/mcp-registry-registry/package.json|packages/memory/package.json|packages/platform/package.json|packages/schema-compat/package.json) ;;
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
git -C "$upstream" show "$pin:mastracode/tui/tsconfig.build.json" > "$scratch/tui-types"
git -C "$upstream" show "$pin:tsconfig.build.json" > "$scratch/base-types"
ui_root=packages/playground-ui
git -C "$upstream" show "$pin:$ui_root/vite.config.ts" > "$scratch/ui-vite"
git -C "$upstream" show "$pin:$ui_root/src/style.ts" > "$scratch/ui-style"
ai4_root=packages/_vendored/ai_v4
git -C "$upstream" show "$pin:$ai4_root/tsdown.shared.ts" > "$scratch/ai4-shared"
git -C "$upstream" show "$pin:$ai4_root/tsdown.test.config.ts" > "$scratch/ai4-test"
git -C "$upstream" show "$pin:pnpm-lock.yaml" | awk '
    /^  [^ ]/ { package = "" }
    /^  packages\/_vendored\/ai_v[4567]:$/ { package = $1; sub(/:$/, "/", package) }
    package && /^      ai:$/ {
        if (getline <= 0 || $1 != "specifier:" || getline <= 0 || $1 != "version:") exit 1
        split($2, version, "[(]")
        print package, version[1]
    }
' > "$scratch/ai-versions"

jq -n --arg revision "$pin" \
    --rawfile files "$scratch/files" --rawfile patterns "$scratch/workspaces" \
    --rawfile manifests "$scratch/manifests" --rawfile vendor "$scratch/vendor" \
    --rawfile tsdown "$scratch/tsdown" \
    --slurpfile react_turbo "$scratch/react-turbo" \
    --slurpfile tui_types "$scratch/tui-types" --slurpfile base_types "$scratch/base-types" \
    --rawfile ui_vite "$scratch/ui-vite" --rawfile ui_style "$scratch/ui-style" \
    --rawfile ai4_shared "$scratch/ai4-shared" --rawfile ai4_test "$scratch/ai4-test" \
    --rawfile ai_versions "$scratch/ai-versions" \
    --slurpfile lock "$scarlett/package-lock.json" '
    def nul: split("\u0000")[:-1];
    def triples: nul | . as $fields | range(0;length;3) as $i | $fields[$i:$i+3];
    def interface:
        {name, version, private:(.private == true), type, main, "module":.module, browser, types, typings,
         typesVersions, exports, imports, bin, man, files, publishConfig, scripts}
        | with_entries(select(.value != null));
    def default_output_layout($config):
        if test("(?m)^[ ]+(outExtensions|entryFileNames|root|cwd):")
           or ([scan("(?m)^[ ]+outDir:[^\\n]*")] | any(test("^ +outDir: \u0027dist\u0027,$") | not))
        then error("Unsupported tsdown output layout in " + $config)
        else . end;
    def tsdown_array($config):
        [scan("(?m)^[ ]+entry: \\[([^\\]]*)\\],") | .[0]] as $arrays
        | if ($arrays | unique | length) != 1
             or ($arrays | length) != ([scan("(?m)^[ ]+entry:")] | length)
          then error("Expected identical literal tsdown entry arrays in " + $config)
          else $arrays[0] end;
    def literal_path:
        split(".") | join("\\.");
    def entry_regex($config):
        (if . == "src/**/*.ts" then "src/(?:[^/.][^/]*/)*[^/.][^/]*\\.ts"
         elif . == "src/**/*.test.ts" then "src/(?:[^/.][^/]*/)*[^/.][^/]*\\.test\\.ts"
         elif . == "src/**/test-utils.ts" then "src/(?:[^/.][^/]*/)*test-utils\\.ts"
         elif . == "src/**/__tests__/**" then "src/(?:[^/.][^/]*/)*__tests__/.*"
         else
             split("*") as $pieces
             | if ($pieces | length) == 1 then literal_path
               elif ($pieces | length) == 2 then ($pieces[0] | literal_path)
                 + (if $pieces[0] | endswith("/") then "[^/.][^/]*" else "[^/]*" end)
                 + ($pieces[1] | literal_path)
               else error("Unsupported tsdown glob in " + $config + ": " + .) end
         end) | "^" + . + "$";
    def tsdown_sources($config; $root; $paths):
        tsdown_array($config)
        | [split(",")[] | gsub("^\\s+|\\s+$"; "") | select(length > 0)
           | if test("^\u0027!?src/[A-Za-z0-9_./*-]+\\.ts\u0027$")
                or . == "\u0027!src/**/__tests__/**\u0027"
                or ($config == "client-sdks/react/tsdown.config.ts" and . == "\u0027src/hooks/!(shared|__tests__)/index.ts\u0027")
             then .[1:-1]
             else error("Unsupported tsdown entry in " + $config + ": " + .) end] as $entries
        | [$entries[] | select(startswith("!")) | ltrimstr("!") | entry_regex($config)] as $excluded
        | [ $entries[] | select(startswith("!") | not)
            | if contains("*") then
                entry_regex($config) as $pattern
                | $paths[] | select(startswith($root + "src/"))
                | ltrimstr($root) | select(test($pattern))
              elif . == "src/hooks/!(shared|__tests__)/index.ts" then
                $paths[] | select(startswith($root + "src/hooks/"))
                | ltrimstr($root) | select(test("^src/hooks/[^/.][^/]*/index\\.ts$"))
                | select(. != "src/hooks/shared/index.ts" and . != "src/hooks/__tests__/index.ts")
              else . end
            | . as $source
            | select(any($excluded[]; . as $pattern | $source | test($pattern)) | not) ]
        | unique;
    def named_entries($config):
        [scan("(?m)^[ ]+entry: \\{\\n([^}]+)^[ ]+\\},") | .[0]] as $objects
        | if ($objects | length) != 1 or ([scan("(?m)^[ ]+entry:")] | length) != 1
          then error("Expected a literal named tsdown entry map in " + $config)
          else $objects[0] end
        | [split("\n")[] | select(length > 0)
           | [capture("^ +(?<name>[A-Za-z0-9_-]+|\u0027[A-Za-z0-9_/-]+\u0027): \u0027(?<source>src/[A-Za-z0-9_./-]+\\.ts)\u0027,$")]
           | if length == 1 then .[0] | {source, outputStem:("dist/" + (.name | ltrimstr("\u0027") | rtrimstr("\u0027")))}
             else error("Unsupported named entry in " + $config) end];
    def mcp_entries($config):
        if [scan("(?m)^[ ]+(?:entry|outDir):[^\\n]*") | gsub("^ +"; "")] == [
            "entry: [\u0027src/index.ts\u0027],",
            "entry: { index: \u0027src/cli/index.ts\u0027 },",
            "outDir: \u0027dist/cli\u0027,"
          ] and (test("(?m)^[ ]+(outExtensions|entryFileNames|root|cwd):") | not)
        then [{source:"src/index.ts", outputStem:"dist/index"},
              {source:"src/cli/index.ts", outputStem:"dist/cli/index"}]
        else error("Unsupported MCP main and CLI entries in " + $config) end;
    def vendored_ai($root):
        $root | test("^packages/_vendored/ai_v[4567]/$");
    def ai_sources($config; $root; $paths):
        . as $main
        | (if $root == "packages/_vendored/ai_v4/" then $ai4_shared else $main end) as $formats
        | if ($formats | test("(?m)^  format: (?:\u0027esm\u0027|\\[\u0027esm\u0027\\]),$")
                          and test("(?m)^  fixedExtension: false,$") and test("(?m)^  dts: false,$")
                          and ([scan("(?m)^[ ]+format:")] | length) == 1) | not
          then error("Expected ESM-only vendored build in " + $config)
          elif $root == "packages/_vendored/ai_v4/" then
              if all(($main, $ai4_test); contains("  ...sharedConfig,") and (test("(?m)^[ ]+format:") | not))
              then tsdown_sources($config; $root; $paths)
                + ($ai4_test | default_output_layout($root + "tsdown.test.config.ts")
                   | tsdown_sources($root + "tsdown.test.config.ts"; $root; $paths))
              else error("Expected both AI v4 builds to inherit the pinned shared config") end
          else tsdown_sources($config; $root; $paths) end;
    def tsdown_entries($config; $root; $paths; $tracked):
        (if $root == "packages/mcp/" then mcp_entries($config)
         else default_output_layout($config)
           | if $root == "packages/evals/" or $root == "mastracode/tui/" then named_entries($config)
             else (if vendored_ai($root) then ai_sources($config; $root; $paths)
                   else tsdown_sources($config; $root; $paths) end)
               | map({source:., outputStem:(sub("^src/"; "dist/") | rtrimstr(".ts"))})
             end
         end)
        | if (map(.outputStem) | unique | length) != length
          then error("Duplicate output stem in " + $config)
          else map(.source = ($root + .source)
                 | if $tracked[.source] then . else error("Missing tsdown source in " + $config + ": " + .source) end)
          end;
    def vite_source_entries($root; $files; $tracked; $directory; $prefix; $kind):
        ($directory + "/") as $directory
        | $files[] | select(startswith($directory)) | . as $source
        | ltrimstr($directory)
        | select(split("/") | all(. != "__tests__"))
        | if $kind == "file" then
            select(test("\\.tsx?$") and (test("\\.(test|stories)\\.tsx?$") | not))
            | sub("\\.tsx?$"; "") | sub("(?:^|/)index$"; "")
          else
            select(endswith("/index.ts")) | rtrimstr("/index.ts")
            | . as $folder | split("/") as $parts
            | select(all(range(1; $parts|length); . as $depth
                      | ($root + $directory + ($parts[:$depth] | join("/")) + "/index.ts") as $ancestor
                      | $tracked[$ancestor] | not)) | $folder
          end
        | select(length > 0)
        | {source:($root + $source), outputStem:("dist/" + $prefix + "/" + .)};
    def vite_entries($root; $paths; $tracked):
        ($ui_vite | split("\n      entry: {\n")) as $sections
        | if ($sections | length) != 2
             or ($sections[1] | contains("\n      },\n      formats: [\u0027es\u0027, \u0027cjs\u0027],\n      fileName: (format, entryName) => `${entryName}.${format}.js`,") | not)
             or ($ui_vite | contains("const entryFile = resolve(distDir, `${name}.d.ts`);") | not)
          then error("Unsupported Playground UI Vite output layout") else $sections[1] end
        | split("\n      },\n")[0] | split("\n") as $declarations
        | [$paths[] | select(startswith($root + "src/")) | ltrimstr($root)] as $files
        | [$declarations[] | ltrimstr("        ")
           | [capture("^(?<name>[a-z-]+|\u0027[a-z/-]+\u0027): resolve\\(srcDir, \u0027(?<source>[a-z/.-]+\\.tsx?)\u0027\\),$")] as $literal
           | [capture("^\\.\\.\\.(?<kind>file|component)Entries\\(\u0027(?<directory>src/[a-z/-]+)\u0027, \u0027(?<prefix>[a-z/-]+)\u0027\\),$")] as $family
           | if ($literal | length) == 1 then $literal[0]
               | {source:($root + "src/" + .source), outputStem:("dist/" + (.name | ltrimstr("\u0027") | rtrimstr("\u0027")))}
             elif ($family | length) == 1 then $family[0]
               | vite_source_entries($root; $files; $tracked; .directory; .prefix; .kind)
             else error("Unsupported Playground UI Vite entry: " + .) end]
        | if (map(.outputStem) | unique | length) != length or any(.[]; $tracked[.source] | not)
          then error("Duplicate output stem or missing source for a Playground UI Vite entry") else . end;
    def vite_style($entries; $tracked):
        "packages/playground-ui/src/index.css" as $source
        | if $tracked[$source] and ($ui_style | rtrimstr("\n")) == "import \u0027./index.css\u0027;"
             and any($entries[]; .outputStem == "dist/style" and .source == "packages/playground-ui/src/style.ts")
             and ($ui_vite | contains("    libInjectCss(),"))
          then {"dist/style.css":{mapping:"build-input", source:$source}}
          else error("Cannot trace Playground UI style.css to its pinned Vite entry") end;
    def export_leaves($selector):
        if type == "object" or type == "array" then
            to_entries[] | .key as $key | .value | export_leaves($selector + [$key])
        else {selector:$selector, target:.} end;
    def classify_path($root; $tracked; $outputs; $assets; $relative):
        ($root == "packages/playground-ui/") as $vite
        | ($relative | if $vite then sub("\\.(d\\.ts|es\\.js|cjs\\.js)$"; "")
                       else sub("\\.(d\\.)?([cm]?js|[cm]?ts)$"; "") end) as $stem
        | if $tracked[$root + $relative] then . + {mapping:"tracked", source:($root + $relative)}
          elif $assets[$relative] then . + $assets[$relative]
          elif $relative != $stem and $outputs[$stem]
               and ((vendored_ai($root) | not) or ($relative | endswith(".js"))) then
              . + {mapping:(if $vite then "vite-entry" else "tsdown-entry" end), source:$outputs[$stem]}
          else .mapping = "unresolved" end;
    def independent_pattern($exports; $selector):
        ($selector | rtrimstr("*")) as $prefix
        | all($exports | keys[] | select(contains("*") and . != $selector);
              (rtrimstr("*")) as $other
              | endswith("*") and ($other | contains("*") | not)
                and (startswith($prefix) | not) and ($prefix | startswith($other) | not));
    def declared_pattern($root; $exports; $outputs):
        .target as $target
        | .selector[0] as $selector
        | (if $root == "client-sdks/react/" and $selector == "./hooks/*"
              and ($target | test("^\\./dist/hooks/\\*/index\\.(d\\.ts|js|cjs)$"))
           then "^dist/hooks/(?<name>[^/]+)/index$"
           elif $root == "packages/server/" and $selector == "./handlers/*"
              and ($target | test("^\\./dist/server/handlers/\\*\\.(d\\.ts|js|cjs)$"))
           then "^dist/server/handlers/(?<name>[^/]+)$"
           elif $selector == "./*"
              and ((($root == "mastracode/factory/" or $root == "mastracode/sdk/")
                    and ($target | test("^\\./dist/\\*\\.(d\\.ts|js)$")))
                   or (vendored_ai($root) and $target == "./dist/*.js"))
           then "^dist/(?<name>.+)$"
           elif $root == "packages/playground-ui/" then
              [$target | capture("^\\./dist/(?<prefix>[a-z-]+)/\\*\\.(d\\.ts|es\\.js|cjs\\.js)$")
               | select($selector == ("./" + .prefix + "/*"))
               | "^dist/" + .prefix + "/(?<name>.+)$"][0]
           else null end) as $pattern
        | if $pattern and independent_pattern($exports; $selector) then
            [ $outputs | to_entries[] | . as $entry
              | .key | capture($pattern).name as $name
              | ($selector | sub("\\*"; $name)) as $subpath
              | select($exports | has($subpath) | not)
              | {subpath:$subpath, target:($target | sub("\\*"; $name)), source:$entry.value}
            ] | if length > 0 then . else error("No build entries match " + $target) end
          else [] end;
    def external_declarations($assets; $exports):
        [$assets | to_entries[] | select(.value.mapping == "external-build-input")
         | (.key | ltrimstr("dist/") | rtrimstr(".d.ts") | "./" + .) as $subpath
         | select($exports | has($subpath) | not)
         | .value + {subpath:$subpath, target:("./" + .key)}];
    def cli_artifacts($config; $paths; $tracked; $outputs; $manifest):
        "packages/cli/" as $root
        | [$config.contents | scan("(?m)^    await copy\\(join\\(\u0027src\u0027, \u0027public\u0027, \u0027([a-z-]+)\u0027\\), join\\(\u0027dist\u0027, \u0027([a-z-]+)\u0027\\)\\);$")] as $copies
        | if ($copies | length) == 0
             or ($config.contents | contains("await copy(join(studioPath, \u0027dist\u0027), join(\u0027dist\u0027, \u0027studio\u0027));") | not)
             or ($config.contents | contains("await copy(join(factoryUIPath, \u0027dist\u0027), join(\u0027dist\u0027, \u0027factory\u0027));") | not)
             or ($config.contents | contains("await generateTypes(process.cwd());") | not)
             or $manifest.scripts.prepack != "tsx ../../scripts/generate-package-docs.ts"
          then error("Unsupported CLI dist layout") else
            {matches:(
               [$outputs | to_entries[] | {target:("./" + .key + ".js"), source:.value, mapping:"tsdown-entry"}]
               + [$copies[] | ($root + "src/public/" + .[0] + "/") as $from
                 | ("./dist/" + .[1] + "/") as $to
                 | $paths[] | select(startswith($from))
                 | {target:($to + ltrimstr($from)), source:., mapping:"build-input"}]),
             generated:[
               {kind:"chunks-and-source-maps", target:"./dist/*", recipe:$config.config},
               {kind:"declarations", target:"./dist/*.d.ts", recipe:($root + "tsconfig.build.json")},
               {kind:"copied-ui", target:"./dist/studio/*", recipe:"packages/playground/vite.config.ts"},
               {kind:"copied-ui", target:"./dist/factory/*", recipe:"mastracode/factory-ui/src/vite.config.ts"},
               {kind:"prepack-docs", target:"./dist/docs/*", recipe:"scripts/generate-package-docs.ts"}
             ]}
            | if all(.generated[]; $tracked[.recipe]) then . else error("Missing CLI artifact recipe") end
          end;
    def cli_export_pattern($cli; $exports):
        .target as $target
        | ($target | endswith(".js")) as $js
        | . + {mapping:"generated-pattern",
               matches:[$cli.matches[] | select(($js | not) or (.target | endswith(".js")))
                        | .target as $path
                        | (if $js then $path | rtrimstr(".js") else $path end) as $subpath
                        | select($exports | has($subpath) | not) | . + {subpath:$subpath}],
               generated:[$cli.generated[] | select(($js | not) or (.kind != "declarations" and .kind != "prepack-docs"))]};
    def classify_export($root; $tracked; $outputs; $assets; $exports; $cli):
        .target as $target
        | if $target == null then .mapping = "blocked"
          elif ($target | type) != "string" then .mapping = "invalid"
          elif $cli and .selector[0] == "./dist/*" and ($target == "./dist/*" or $target == "./dist/*.js")
               and independent_pattern($exports; "./dist/*") then
            cli_export_pattern($cli; $exports)
          elif vendored_ai($root) and .selector[0] == "./*" and $target == "./dist/*.d.ts"
               and independent_pattern($exports; "./*") then
            . + {mapping:"external-pattern", matches:external_declarations($assets; $exports)}
          elif ($target | contains("*")) then
            declared_pattern($root; $exports; $outputs) as $matches
            | if ($matches | length) > 0 then
                . + {mapping:(if $root == "packages/playground-ui/" then "vite-pattern" else "tsdown-pattern" end), matches:$matches}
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
    def tui_declarations($config; $tracked; $options; $base):
        "mastracode/tui/src/tui/index.ts" as $source
        | if ($config | contains("await generateTypes(process.cwd());"))
             and $options.extends == ["./tsconfig.json", "../../tsconfig.build.json"]
             and $options.include == ["src/**/*"]
             and $options.compilerOptions.rootDir == "./src"
             and $options.compilerOptions.outDir == "./dist"
             and $base.compilerOptions.emitDeclarationOnly == true
             and $base.compilerOptions.declaration == true
             and $tracked[$source]
          then {"dist/tui/index.d.ts":{mapping:"build-input", source:$source}}
          else error("Cannot trace the TUI declaration to its pinned source") end;
    def ai_assets($root; $versions; $tracked):
        $versions[$root] as $version
        | ($root + "scripts/copy-ai-dts-files.ts") as $recipe
        # Type leaves from the registry manifests for the exact pnpm-locked ai versions.
        | (if $version == "4.3.19" then
               {index:"dist/index.d.ts", test:"test/dist/index.d.ts",
                "mcp-stdio":"mcp-stdio/dist/index.d.ts", react:"react/dist/index.d.ts", rsc:"rsc/dist/index.d.ts"}
           elif (["5.0.285", "6.0.322", "7.0.162"] | index($version)) != null then
               {index:"dist/index.d.ts", test:"dist/test/index.d.ts", internal:"dist/internal/index.d.ts"}
           else error("No audited ai declaration manifest for " + $root) end) as $types
        | if $tracked[$recipe] | not then error("Missing ai declaration build recipe: " + $recipe) else
            ($types | with_entries(
              .value = {mapping:"external-build-input", recipe:$recipe,
                        input:{name:"ai", version:$version, path:.value}}
              | .key = ("dist/" + .key + ".d.ts")))
            + {"dist/index.cjs":{mapping:"not-declared-by-build", recipe:($root + "tsdown.config.ts")}}
          end;
    ($vendor | [triples | {path:.[0], sha256:.[1], interface:(.[2] | fromjson | interface)}]) as $bundles
    | ($files | nul) as $paths
    | (reduce $paths[] as $path ({}; .[$path] = true)) as $tracked
    | ($tsdown | [triples | {key:.[0], value:{config:.[1], contents:.[2]}}] | from_entries) as $configs
    | ($ai_versions | [scan("(?m)^([^ ]+) ([0-9.]+)$") | {key:.[0], value:.[1]}] | from_entries) as $ai_locks
    | ($manifests | [triples | . as $fields | ($fields[2] | fromjson) as $manifest
        | $fields[0] as $path | ($path | rtrimstr("package.json")) as $root
        | {path:$path, membership:$fields[1]}
          + (if ($manifest | type) == "object" then
              $configs[$path] as $config
              | (if $config then
                  $config.contents | tsdown_entries($config.config; $root; $paths; $tracked)
                 elif $root == "packages/playground-ui/" then vite_entries($root; $paths; $tracked)
                 else [] end) as $entries
              | ($entries | map({key:.outputStem, value:.source}) | from_entries) as $outputs
              | (if $root == "packages/cli/" then cli_artifacts($config; $paths; $tracked; $outputs; $manifest)
                 else null end) as $cli
              | (if $root == "client-sdks/react/" then react_assets($manifest; $tracked; $react_turbo[0])
                 elif $root == "mastracode/tui/" then tui_declarations($config.contents; $tracked; $tui_types[0]; $base_types[0])
                 elif $root == "packages/playground-ui/" then vite_style($entries; $tracked)
                 elif vendored_ai($root) then ai_assets($root; $ai_locks; $tracked)
                 else {} end) as $assets
              | ($manifest | legacy_leaves | map(legacy_target($root; $tracked; $outputs; $assets))) as $legacy
              | {interface:($manifest | interface)}
              + (if $config then
                   {tsdown:({config:$config.config, entries:$entries}
                     + if $root == "packages/_vendored/ai_v4/" then
                         {additionalConfigs:[$root + "tsdown.shared.ts", $root + "tsdown.test.config.ts"]}
                       else {} end)}
                 else {} end)
              + (if $root == "packages/playground-ui/" then {vite:{config:($root + "vite.config.ts"), entries:$entries}} else {} end)
              + (if ($manifest | has("exports")) then
                  {exportTargets:[$manifest.exports | export_leaves([]) | classify_export($root; $tracked; $outputs; $assets; $manifest.exports; $cli)]}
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
