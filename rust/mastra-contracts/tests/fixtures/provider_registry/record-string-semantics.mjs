// Records the Node 24 semantics that the Rust stored-string helpers must reproduce:
//   concat:  `a + b` joins code units, so an adjacent lone high and low surrogate become one code point.
//   netlify: `${providerId}/${model}` (shipped @mastra/core netlify-BT7R5zDf.js:54172).
//   spread:  `[...models]` over a string models value (provider-registry-B9YvVrng.js:129,146).
// Each case's `input` is JSON text made by JSON.stringify, so Rust parses exactly the text Node serialised.
// Usage: node record-string-semantics.mjs <outFile>   (writes expected/string-semantics.json)
import fs from "node:fs";

const outFile = process.argv[2];
if (!outFile) throw new Error("usage: node record-string-semantics.mjs <outFile>");

const concatCases = [
  { name: "halves_of_u1f600_merge", parts: ["\ud83d", "\ude00"] },
  { name: "high_high_low_merges_last_pair", parts: ["\ud83d", "\ud83d", "\ude00"] },
  { name: "low_then_high_stays_split", parts: ["\ude00", "\ud83d"] },
  { name: "high_then_u10ffff_stays_split", parts: ["\ud83d", String.fromCodePoint(0x10ffff)] },
  { name: "literal_stand_in_char_then_low_stays_split", parts: [String.fromCodePoint(0xf003d), "\ude00"] },
];

const netlifyCases = [
  { name: "netlify_high_key_low_model_joins_with_slash", providers: { "\ud83d": { models: ["\ude00"] } } },
  { name: "netlify_low_key_high_model_joins_with_slash", providers: { "\ude00": { models: ["\ud83d"] } } },
];

const spreadCases = [
  { name: "u10ffff_is_one_element", models: String.fromCodePoint(0x10ffff) },
  { name: "lone_high_stand_in_char_and_ascii_are_three_elements", models: "\ud83d" + String.fromCodePoint(0xf0000) + "a" },
];

const netlifyModels = (data) => {
  const models = [];
  for (const [providerId, provider] of Object.entries(data.providers)) for (const model of provider.models) models.push(`${providerId}/${model}`);
  return models;
};

const record = (name, input, value) => ({ name, input: JSON.stringify(input), expected: JSON.stringify(value) });

const out = {
  concat: concatCases.map(({ name, parts }) => record(name, parts, [parts.reduce((a, b) => a + b)])),
  netlify: netlifyCases.map(({ name, providers }) => record(name, { providers }, netlifyModels({ providers }))),
  spread: spreadCases.map(({ name, models }) => {
    const registry = { providers: { openrouter: { models } } };
    const openrouterConfig = registry.providers["openrouter"];
    return record(name, registry, [...(openrouterConfig?.models ?? [])]);
  }),
};

fs.writeFileSync(outFile, JSON.stringify(out, null, 2) + "\n");
