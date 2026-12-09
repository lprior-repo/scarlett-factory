import { createHash } from "node:crypto";
import { readFile, writeFile } from "node:fs/promises";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const packageRoot = resolve(
  process.env.SCARLETT_PINNED_MEMORY_PACKAGE ??
    "/home/lewis/.cache/scarlett-session-pinned.d7jxqg/node_modules/@mastra/memory",
);
const projectRoot = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
const packageFile = join(packageRoot, "package.json");
const processorEntry = join(packageRoot, "dist/processors/index.js");
const bundledSourceFile = join(packageRoot, "dist/src-CHDmfrJu.js");
const baselineFile = join(projectRoot, "rust/parity/factory-live-controller-http-original.json");
const expectedHashes = {
  package: "c0c8075f41b2241f762db3389a31c0b183ee17a6191b93d7db1c6c80a5047714",
  processorEntry: "0e8c4ecd974ef2739bce4429cde6ce64245850f8ed8b61b6f4830ad9f9b3ea7e",
  bundle: "859a00f1d7b4439b44e2bfc6cb466c54a9f75121271de60f604d48284c9f036e",
  baseline: "140e13d890dbeebce777372bfe41bda487b50df67820e24e879849acef6ac2a1",
};
const cutpointSpecs = [
  {
    name: "tokenx-default-text-estimator",
    start: 25882,
    end: 25973,
    sha256: "0cc074bc571ec5b47b3330d489b5dd0a9c183fde65dff8990f3315c4709f5b50",
  },
  {
    name: "token-estimate-cache-entry-contract",
    start: 28602,
    end: 28735,
    sha256: "8ef2ac0440c326c6ea31313d02798283309ad7e4c8ed6b5634c5be999af766c4",
  },
  {
    name: "token-counter-text-estimate-cache-path",
    start: 29428,
    end: 29517,
    sha256: "9b6e0e8591d68e9a4a50643fbee729e4415f26ce0ecab63f0a3f949a12193824",
  },
];

const digest = (bytes) => createHash("sha256").update(bytes).digest("hex");
const verifyDigest = (name, bytes) => {
  const actual = digest(bytes);
  if (actual !== expectedHashes[name]) {
    throw new Error(`${name} digest did not match the pinned manifest`);
  }
  return actual;
};
const [packageBytes, processorBytes, bundledSource, baselineBytes] = await Promise.all([
  readFile(packageFile),
  readFile(processorEntry),
  readFile(bundledSourceFile, "utf8"),
  readFile(baselineFile),
]);
const packageSha256 = verifyDigest("package", packageBytes);
const processorEntrySha256 = verifyDigest("processorEntry", processorBytes);
const bundleSha256 = verifyDigest("bundle", Buffer.from(bundledSource));
const baselineSha256 = verifyDigest("baseline", baselineBytes);
const packageManifest = JSON.parse(packageBytes.toString("utf8"));
if (packageManifest.name !== "@mastra/memory" || packageManifest.version !== "1.42.0-alpha.3") {
  throw new Error("pinned package identity did not match the capture manifest");
}
if (packageManifest.exports?.["./processors"]?.import?.default !== "./dist/processors/index.js") {
  throw new Error("TokenCounter import is not the pinned public processor entry");
}
const sourceLines = bundledSource.split("\n");
const verifiedCutpoints = cutpointSpecs.map((cutpoint) => {
  const actual = digest(sourceLines.slice(cutpoint.start - 1, cutpoint.end).join("\n"));
  if (actual !== cutpoint.sha256) {
    throw new Error(`${cutpoint.name} source cutpoint did not match the pinned manifest`);
  }
  return cutpoint;
});
const { TokenCounter } = await import(pathToFileURL(processorEntry).href);
if (typeof TokenCounter !== "function") {
  throw new Error("TokenCounter was not exported by the pinned public processor entry");
}
const counter = new TokenCounter();
if (counter.cacheSource !== "v8:tokenx" || counter.countString !== TokenCounter.prototype.countString) {
  throw new Error("the exported counter did not select the stock tokenx estimator");
}
if (typeof counter.readOrPersistPartEstimate !== "function") {
  throw new Error("the exported counter did not expose the text annotation path");
}
const sourceCases = [
  { name: "empty", text: "" },
  { name: "english_sentence", text: "The quick brown fox jumps over the lazy dog." },
  { name: "numeric_runs", text: "123456789 0042 7" },
  { name: "punctuation_runs", text: "Wait... yes?! -- (done)" },
  { name: "non_bmp_utf16_length", text: "𐌰𐌱𐌲𐌳" },
  { name: "emoji_single_pictograph", text: "😀" },
  { name: "emoji_zwj_sequence", text: "👨‍👩‍👧‍👦" },
  { name: "cjk_han", text: "漢字漢字漢" },
  { name: "kana", text: "カタカナ" },
  { name: "language_german_precedes_french", text: "üééééé" },
  { name: "language_french_precedes_polish", text: "óóóóóó" },
  { name: "language_russian", text: "Привет" },
  { name: "language_greek", text: "Καλημέρα" },
  { name: "whitespace_structured_lf", text: "one\n  two" },
  { name: "whitespace_unstructured", text: "one \t two" },
  { name: "whitespace_bom", text: "a\uFEFFb" },
  { name: "whitespace_nel_is_not_javascript_space", text: "a\u0085b" },
  { name: "whitespace_unicode_line_separator", text: "a\u2028b" },
  { name: "whitespace_crlf", text: "a\r\nb" },
];
const baseline = JSON.parse(baselineBytes.toString("utf8"));
const nativeMessages = baseline.transcript?.messages;
if (!Array.isArray(nativeMessages)) {
  throw new Error("native HTTP baseline did not contain transcript messages");
}
const nativeRows = nativeMessages.flatMap((message, messageIndex) =>
  (message.content?.parts ?? []).flatMap((part, partIndex) => {
    const annotation = part.providerMetadata?.mastra?.tokenEstimate;
    if (part.type !== "text" || typeof part.text !== "string" || !annotation) {
      return [];
    }
    return [{
      name: `native_http_${message.role}_${messageIndex}_${partIndex}`,
      text: part.text,
      nativeBaseline: { rowId: message.id, annotation },
    }];
  }),
);
if (nativeRows.length !== 2) {
  throw new Error("native HTTP baseline text annotation count changed");
}
const cases = [...sourceCases, ...nativeRows].map((testCase) => {
  const part = { type: "text", text: testCase.text };
  const tokens = counter.countString(testCase.text);
  const persistedTokens = counter.readOrPersistPartEstimate(part, "text", testCase.text);
  const annotation = part.providerMetadata?.mastra?.tokenEstimate;
  if (!annotation || persistedTokens !== tokens || annotation.tokens !== tokens) {
    throw new Error(`TokenCounter produced an incomplete annotation for ${testCase.name}`);
  }
  if (testCase.nativeBaseline) {
    const expected = testCase.nativeBaseline.annotation;
    const fields = ["v", "source", "key", "tokens"];
    if (fields.some((field) => annotation[field] !== expected[field])) {
      throw new Error(`native HTTP annotation did not match TokenCounter for ${testCase.name}`);
    }
  }
  return {
    name: testCase.name,
    text: testCase.text,
    tokens,
    annotation,
    ...(testCase.nativeBaseline ? { nativeBaseline: testCase.nativeBaseline } : {}),
  };
});
const oracle = {
  manifest: {
    package: packageManifest.name,
    packageVersion: packageManifest.version,
    nodeVersion: process.version,
    publicExport: "@mastra/memory/processors:TokenCounter",
    tokenizerCall: "TokenCounter.countString(text)",
    annotationCall: "TokenCounter.readOrPersistPartEstimate(part, 'text', text)",
    annotationScope: "text",
    tokenEstimateVersion: 8,
    cacheSource: "v8:tokenx",
    packageJsonSha256: packageSha256,
    publicProcessorEntry: "dist/processors/index.js",
    publicProcessorEntrySha256: processorEntrySha256,
    bundledSource: "dist/src-CHDmfrJu.js",
    bundledSourceSha256: bundleSha256,
    sourceCutpoints: verifiedCutpoints,
    nativeHttpBaseline: {
      path: "rust/parity/factory-live-controller-http-original.json",
      sha256: baselineSha256,
      annotatedTextPartCount: nativeRows.length,
    },
  },
  cases,
};
const output = resolve(projectRoot, "rust/parity/om-text-token-estimate-oracle.json");
await writeFile(output, `${JSON.stringify(oracle, null, 2)}\n`);
process.stdout.write(`Captured ${cases.length} TokenCounter text cases to ${output}\n`);
