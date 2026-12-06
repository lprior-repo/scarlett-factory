# Scarlett-owned non-Mastra HTTP route inventory

Audited upstream `main` at `54a5977942557c93a243717f523bbbaf1cbd42ac`.

## Result

No Scarlett-owned non-Mastra HTTP routes are registered in this revision, so there are no route gaps or implementable batches in this scope. The server entrypoint is `src/mastra/index.ts`; it constructs `MastraFactory` and calls `factory.prepare()` (lines 130–154), then exports the Mastra instance (below the entrypoint setup). It contains no HTTP route registration (`apiRoutes`, `app.get/post`, webhook handler registration, or `/web/*` routes). Its imports configure Mastra itself and integrations; route registrations emitted by those packages are Mastra routes, not Scarlett-owned routes.

| Method | Path | Scarlett source registration | Native handler in `rust/parity/factory-router.rs` |
|---|---|---|---|
| — | — | None found in Scarlett source | N/A |

## Scope boundary

`rust/parity/factory-router.rs` routes Mastra API surfaces and the generated health endpoint. Those are outside this task's Scarlett-owned non-Mastra inventory. Similarly, integration webhook behavior is configured as Mastra integration setup in `src/mastra/index.ts:48-84`; there is no Scarlett-owned webhook route registration in this source revision. The requested peer-owned route groups are not treated as scope.

No native route batches or HTTP oracle runner can be produced without a Scarlett-owned route registration/source contract to reproduce. Adding inferred endpoints would invent behavior rather than preserve the shipped app contract.
