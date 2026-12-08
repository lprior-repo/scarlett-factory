import { homedir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const modules = join(process.env.MASTRA_LAB ?? join(homedir(), ".cache/scarlett-VelvetIntegrate-lab"), "node_modules");
const factoryPath = join(modules, "@mastra/factory/dist/integrations/platform/platform-connect.js");
const connectPath = join(modules, "@mastra/connect/dist/index.js");
const factory = await import(pathToFileURL(factoryPath).href);
const { ConnectClient } = await import(pathToFileURL(connectPath).href);
const syntheticToken = "synthetic-platform-connect-token";
const rows = [];

function bodyCapture(init) {
  return Object.hasOwn(init, "body")
    ? { state: "value", value: init.body }
    : { state: "missing" };
}

async function captureProxy(name, fixtureInput, url, init, rejectRaw = false) {
  const calls = [];
  const response = { marker: name, status: 207 };
  const failure = new Error("synthetic raw client failure");
  const connect = {
    baseUrl: fixtureInput.serialized.baseUrl,
    async fetchRaw(method, path, options) {
      calls.push({
        method,
        path,
        headers: Object.entries(options.headers),
        body: bodyCapture(options),
        signalForwarded: options.signal === fixtureInput.signal,
      });
      if (rejectRaw) throw failure;
      return response;
    },
  };
  try {
    const result = await factory.connectProxyFetch(connect)(url, init);
    rows.push({
      name,
      operation: "proxy",
      input: fixtureInput.serialized,
      output: { sameResponse: result === response, response: result, calls },
    });
  } catch (error) {
    rows.push({
      name,
      operation: "proxy",
      input: fixtureInput.serialized,
      output: {
        error: { name: error?.name ?? null, message: String(error?.message ?? error) },
        sameError: error === failure,
        calls,
      },
    });
  }
}

async function captureWrappedFetch(name, { status, retryAfter, transportError, errorMessage, signal }) {
  const logs = [];
  const order = [];
  const originalWrite = process.stderr.write;
  process.stderr.write = function (chunk, encoding, callback) {
    logs.push(String(chunk));
    order.push("log");
    if (typeof encoding === "function") encoding();
    if (typeof callback === "function") callback();
    return true;
  };
  const response = new Response("synthetic response body", {
    status,
    headers: retryAfter === undefined ? {} : { "retry-after": retryAfter },
  });
  const failure = new TypeError(errorMessage ?? `transport rejected ${syntheticToken}`);
  let request;
  const fetch = async (input, init) => {
    order.push("fetch");
    request = {
      url: String(input),
      method: init?.method ?? "GET",
      headers: [...new Headers(init?.headers).entries()].map(([key, value]) => [
        key,
        value === `Bearer ${syntheticToken}` ? "Bearer [SYNTHETIC]" : value,
      ]),
      body: init?.body ?? null,
      redirect: init?.redirect ?? null,
      signalAborted: init?.signal?.aborted ?? false,
    };
    if (transportError) throw failure;
    return response;
  };
  try {
    const client = factory.createPlatformConnectClient({
      baseUrl: "https://connect.example/api",
      accessToken: syntheticToken,
      fetch,
    });
    const controller = new AbortController();
    if (signal) controller.abort();
    let returned;
    let thrown;
    try {
      returned = await client.fetchRaw("PATCH", "/route/item?private=synthetic", {
        headers: { "X-Trace": "  capture  " },
        body: { enabled: true },
        signal: signal ? controller.signal : undefined,
      });
    } catch (error) {
      thrown = error;
    }
    rows.push({
      name,
      operation: "wrapped_fetch",
      input: { signalAborted: Boolean(signal), status, retryAfter, transportError, errorMessage: errorMessage ?? null },
      output: {
        request,
        order,
        logs,
        sameResponse: returned === response,
        response: returned ? { status: returned.status, body: await returned.text() } : null,
        sameError: thrown === failure,
        error: thrown ? { name: thrown.name, message: thrown.message } : null,
      },
    });
  } finally {
    process.stderr.write = originalWrite;
  }
}

const baseUrl = "https://connect.example/platform/v2";
const makeProxy = (name, urlKind, url, init, extra = {}) => ({
  name,
  serialized: {
    baseUrl,
    urlKind,
    url,
    init: init === undefined ? null : init,
    ...extra,
  },
  signal: init?.signal,
});

const proxyCases = [
  {
    name: "proxy_string_headers_body_signal",
    urlKind: "string",
    url: `${baseUrl}/provider/items?private=synthetic#fragment`,
    init: {
      method: "patch",
      headers: [["X-Trace", " first "], ["x-trace", "second"], ["Accept", " application/json "]],
      body: '{"enabled":true}',
      signal: true,
    },
  },
  {
    name: "proxy_url_object",
    urlKind: "url",
    url: `${baseUrl}/provider/encoded%20path?private=synthetic`,
    init: { body: "false" },
  },
  {
    name: "proxy_request_object",
    urlKind: "request",
    url: `${baseUrl}/provider/request?q=synthetic`,
    init: null,
    requestMethod: "POST",
    requestHeaders: [["x-request-only", "not copied"]],
    requestBody: "not copied",
  },
  { name: "proxy_missing_body", urlKind: "string", url: `${baseUrl}/provider/missing`, init: {} },
  { name: "proxy_null_body", urlKind: "string", url: `${baseUrl}/provider/null`, init: { body: null } },
  { name: "proxy_empty_string_body", urlKind: "string", url: `${baseUrl}/provider/empty`, init: { body: "" } },
  { name: "proxy_json_null_body", urlKind: "string", url: `${baseUrl}/provider/json-null`, init: { body: "null" } },
  { name: "proxy_json_false_body", urlKind: "string", url: `${baseUrl}/provider/json-false`, init: { body: "false" } },
  { name: "proxy_json_empty_string_value", urlKind: "string", url: `${baseUrl}/provider/json-empty-string`, init: { body: '""' } },
  { name: "proxy_non_string_body", urlKind: "string", url: `${baseUrl}/provider/non-string`, init: { body: { enabled: true } } },
  { name: "proxy_invalid_json_body", urlKind: "string", url: `${baseUrl}/provider/invalid-json`, init: { body: "{" } },
  { name: "proxy_sibling_suffix_rejected", urlKind: "string", url: "https://connect.example/platform/v2evil/provider", init: {} },
  { name: "proxy_other_origin_rejected", urlKind: "string", url: "https://outside.example/platform/v2/provider", init: {} },
  { name: "proxy_exact_base_rejected", urlKind: "string", url: baseUrl, init: {} },
  { name: "proxy_invalid_url", urlKind: "string", url: "not a valid URL", init: {} },
  { name: "proxy_header_normalization", urlKind: "string", url: `${baseUrl}/provider/headers`,
    init: { headers: [["X-Trace", "\r\n  capture \r\n"], ["set-cookie", "a=1"], ["Set-Cookie", "b=2"]] } },
  { name: "proxy_empty_header_name", urlKind: "string", url: `${baseUrl}/provider/headers`,
    init: { headers: [["", "synthetic"]] } },
  { name: "proxy_invalid_header_value", urlKind: "string", url: `${baseUrl}/provider/headers`,
    init: { headers: [["X-Trace", "first\nsecond"]] } },
  { name: "proxy_non_byte_header", urlKind: "string", url: `${baseUrl}/provider/headers`,
    init: { headers: [["X-Trace", "Ā"]] } },
  { name: "proxy_checks_non_string_body_before_headers", urlKind: "string", url: `${baseUrl}/provider/headers`,
    init: { body: {}, headers: [["", "synthetic"]] } },
];

for (const testCase of proxyCases) {
  const fixtureInput = makeProxy(testCase.name, testCase.urlKind, testCase.url, testCase.init, {
    requestMethod: testCase.requestMethod,
    requestHeaders: testCase.requestHeaders,
    requestBody: testCase.requestBody,
  });
  const controller = new AbortController();
  const init = testCase.init === null || testCase.init === undefined
    ? undefined
    : {
        ...testCase.init,
        ...(testCase.init.signal ? { signal: controller.signal } : {}),
      };
  fixtureInput.signal = init?.signal;
  fixtureInput.serialized.signal = Boolean(init?.signal);
  const url = testCase.urlKind === "url"
    ? new URL(testCase.url)
    : testCase.urlKind === "request"
      ? new Request(testCase.url, {
          method: testCase.requestMethod,
          headers: Object.fromEntries(testCase.requestHeaders),
          body: testCase.requestBody,
        })
      : testCase.url;
  await captureProxy(testCase.name, fixtureInput, url, init);
}

const rawFailureCase = makeProxy(
  "proxy_raw_error_preserved",
  "string",
  `${baseUrl}/provider/error`,
  {},
);
await captureProxy(
  rawFailureCase.name,
  rawFailureCase,
  rawFailureCase.serialized.url,
  {},
  true,
);

const existing = new ConnectClient({
  baseUrl: "https://connect.example/api",
  accessToken: syntheticToken,
});
const passedThrough = factory.createPlatformConnectClient(existing);
rows.push({
  name: "existing_client_passthrough",
  operation: "bootstrap",
  input: { isConnectClient: existing instanceof ConnectClient },
  output: { sameInstance: passedThrough === existing, baseUrl: passedThrough.baseUrl },
});

await captureWrappedFetch("wrapped_500_logs_retry_after", {
  status: 502,
  retryAfter: "15",
  transportError: false,
  signal: true,
});
await captureWrappedFetch("wrapped_302_not_logged", {
  status: 302,
  retryAfter: "4",
  transportError: false,
  signal: false,
});
await captureWrappedFetch("wrapped_200_not_logged", {
  status: 200,
  retryAfter: undefined,
  transportError: false,
  signal: false,
});
await captureWrappedFetch("wrapped_transport_error_redacted", {
  status: 200,
  retryAfter: undefined,
  transportError: true,
  signal: false,
});
await captureWrappedFetch("wrapped_transport_error_preserved", {
  status: 200,
  retryAfter: undefined,
  transportError: true,
  errorMessage: "transport rejected without a credential",
  signal: false,
});

for (const row of rows) process.stdout.write(`${JSON.stringify(row)}\n`);
