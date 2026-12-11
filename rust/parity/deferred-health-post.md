# Deferred `POST /health` parity case

This is a record of a comparison fixture, not an active native replay or a verified native response.

The separate loopback `--health-only PORT` listener registers an Axum GET route and does not exercise the normal router's comparison fallback. In the comparison router, unsupported health methods fall through to the original proxy. An answer from the liveness listener cannot verify what the normal router returns.

## Recorded comparison case

- Request: `POST /health`
- Status: `404`
- Body: `404 Not Found`
- Headers: `access-control-expose-headers: Content-Length,X-Requested-With,WWW-Authenticate`, `content-type: text/plain; charset=UTF-8`, and `vary: Origin`
- Recorded effects: empty
- Source commit: `200c26f14d9c286125de4362136a06e63f57db86` (response metadata blob `7fa049e9494840f7ada77fb685295f6facd7d904`, body blob `3b8195e0c878aad4b1d587cbc275098096031870`)

Before registering this case in native parity, verify the status, body, headers, and absence of effects against the intended normal-router profile in isolation. Do not substitute the liveness listener or a stand-in router.
