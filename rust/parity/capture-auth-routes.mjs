const base = "http://127.0.0.1:4127";
const rows = [];
async function send(name, method, path, {data, raw, origin, headers = {}} = {}) {
  const requestHeaders = {"content-type": "application/json", ...headers};
  if (origin !== undefined && origin !== null) requestHeaders.origin = origin;
  const response = await fetch(base + path, {
    method,
    signal: AbortSignal.timeout(8000),
    headers: requestHeaders,
    body: data === undefined ? raw : JSON.stringify(data),
  });
  const text = await response.text();
  const contentType = response.headers.get("content-type") ?? "";
  const body = contentType.startsWith("application/json") ? JSON.parse(text) : text;
  const compared = Object.fromEntries(
    ["content-type", "vary", "set-cookie", "location", "access-control-allow-origin"].map((key) => [key, response.headers.get(key)]),
  );
  rows.push({name, status: response.status, headers: compared, body});
}

// GET /auth/me is the factory's only registered root auth route for LocalFactoryAuth.
// It is origin-aware: loopback hosts/origins authenticate, foreign origins do not.
await send("auth_me_get_no_origin", "GET", "/auth/me", {origin: null});
await send("auth_me_get_origin_loopback", "GET", "/auth/me", {origin: base});
await send("auth_me_get_origin_localhost", "GET", "/auth/me", {origin: "http://localhost:5173"});
await send("auth_me_get_origin_foreign", "GET", "/auth/me", {origin: "https://example.invalid"});
await send("auth_me_post", "POST", "/auth/me", {origin: base});
await send("auth_me_options", "OPTIONS", "/auth/me", {origin: base});

// LocalFactoryAuth is neither an SSO provider nor an HTTP auth handler, so the factory
// registers no /auth/login, /auth/callback, /auth/logout, or /auth/api/* routes. Those
// paths fall through to the deployer HTML catch-all (GET/HEAD) or a plain 404 (other methods).
await send("auth_login_get", "GET", "/auth/login", {origin: base});
await send("auth_login_get_returnto", "GET", "/auth/login?returnTo=/dashboard", {origin: base});
await send("auth_login_post", "POST", "/auth/login", {origin: base});
await send("auth_logout_get", "GET", "/auth/logout", {origin: base});
await send("auth_callback_get", "GET", "/auth/callback", {origin: base});
await send("auth_callback_code", "GET", "/auth/callback?code=code&state=state", {origin: base});
await send("auth_api_foo_get", "GET", "/auth/api/foo", {origin: base});
await send("auth_api_foo_post", "POST", "/auth/api/foo", {origin: base});
await send("auth_api_sign_in_post", "POST", "/auth/api/sign-in", {origin: base});

process.stdout.write(JSON.stringify(rows));