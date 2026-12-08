// Parity-lab fetch shim, loaded with NODE_OPTIONS=--require. Rewrites requests to
// hosts listed in FAKE_HOST_MAP ("host=origin,host=origin") to origin + pathname + search.
// The origin may carry a path prefix, so the fake can still see the original host.
// Unlisted hosts are left untouched; the lab network namespace stops them from escaping.
"use strict";

const hostMap = new Map();
for (const entry of (process.env.FAKE_HOST_MAP ?? "").split(",")) {
  const separator = entry.indexOf("=");
  if (separator > 0) hostMap.set(entry.slice(0, separator).trim(), entry.slice(separator + 1).trim());
}

if (hostMap.size > 0) {
  const realFetch = globalThis.fetch;
  globalThis.fetch = function fakeHostFetch(input, init) {
    const isRequest = typeof input === "object" && input !== null && typeof input.url === "string";
    const source = new URL(isRequest ? input.url : String(input));
    const origin = hostMap.get(source.host);
    if (origin !== undefined) {
      const target = new URL(origin + source.pathname + source.search);
      input = isRequest ? new Request(target, input) : target;
    }
    return realFetch.call(this, input, init);
  };
}
