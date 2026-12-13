# Native-only Scarlett UI smoke

On 2026-12-12 the installed Rust server and Dioxus UI passed the Chromium smoke with **68 requests, zero failed requests and zero fallback calls**. The report excludes a missing favicon from the failure count. The runner starts the shipped server for disposable PostgreSQL migrations and stops it before launching the native server with no usable PATH.

The smoke covers onboarding, the two-factory settings picker, factory-scoped Models, the Work sidebar and the empty board index. It waits for the model controls and Available models before navigating away. Earlier runs left the page while requests were still in flight.

The earlier 173-request inventory at `12bdf33` covered a different scenario. Both endpoints it recorded as unavailable, `GET /auth/me` and `GET /web/config/providers`, returned 200 when checked directly against the installed release with and without native-only parity flags. The project-scoped `GET /web/config/models` also returned 200. This does not establish parity for every route in that inventory.

Run the smoke from the repository root after installing a candidate.

```sh
release="$HOME/.local/lib/scarlett-native/current"
bash rust/parity/run-ui-native-only-smoke.sh "$release/scarlett-native" "$release/ui"
```

The runner prints the path of the per-request evidence. The separate [browser acceptance scenario](README.md#dioxus-browser-acceptance) exercises live board updates, card edits, persisted history, settings and theme persistence.
