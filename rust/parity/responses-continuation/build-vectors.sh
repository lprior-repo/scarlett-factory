#!/usr/bin/env bash
# Builds the shipped-converter vectors. The live OpenAI Responses model calls
# convertToOpenAIResponsesInput$1 (netlify-BT7R5zDf.js), which the bundle does
# not export, so a copy with an appended export is loaded from a cache directory;
# generation itself runs with no network namespace.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
dist="$HOME/src/Scarlett/node_modules/@mastra/core/dist"
cache="$HOME/.cache/tmp/vecgen"
mkdir -p "$cache/dist"
ln -sfn "$HOME/src/Scarlett/node_modules" "$cache/node_modules"
for f in "$dist"/*; do
  name="$(basename "$f")"
  [ "$name" = netlify-BT7R5zDf.js ] && continue
  ln -sfn "$f" "$cache/dist/$name"
done
cp "$dist/netlify-BT7R5zDf.js" "$cache/dist/netlify-BT7R5zDf.js"
printf '\nexport { convertToOpenAIResponsesInput$1 as convertToOpenAIResponsesInput };\n' >> "$cache/dist/netlify-BT7R5zDf.js"
out="$here/../../factory-turn/tests/data/responses_continuation_vectors.jsonl"
mkdir -p "$(dirname "$out")"
bwrap --unshare-net --ro-bind / / --dev /dev --proc /proc \
  "$(command -v node)" "$here/gen-vectors.mjs" > "$out.tmp"
mv "$out.tmp" "$out"
echo "wrote $out"
