# Endpoint classification brief

You classify HTTP operations of the Scarlett server so a TLA+ model can check them.
Source archive (read-only, HEAD = 42db5275): externally preserved upstream source archive
Never edit the repository. Never run cargo. Use grep, sed -n, and file reading only.

## Input
./http/packets/group-NN.json — one object per operation with: id, method, path,
summary, description, params, body_fields (* = required), responses, x (x-source = old v3 handler
location, ignore its line numbers), handler_42db5275 (path:line of the handler at HEAD, may be empty),
mount_42db5275 (router line at HEAD), present_at_42db5275, and `proposed` {resource, parent, kind}.

## How to find the handler
1. If handler_42db5275 is set, open it there.
2. Otherwise open mount_42db5275 in crates/scarlett-server/src/api/factory-router.rs, read which
   function or module handles the route, then grep crates/ for that function to find its body.
3. Read enough of the handler to decide every field below. Follow calls one level if needed.

## Output
Write ./http/out/group-NN.yaml : a YAML list, one entry per packet operation, in
packet order, with EXACTLY these fields:

- id: operationId copied exactly
  method: copied exactly
  path: copied exactly
  kind: read | list | create | update | delete | action | stream | external_effect
  resource: snake_case noun the operation acts on (start from proposed.resource; change only with evidence)
  parent: snake_case owning resource, or root
  mutates: true if it can change any durable state (database, files, queue, remote system)
  scope: public | authenticated | tenant | project | owner | admin | signature
  idempotency: safe | idempotent | request_id | natural_key | none
  effects: non-empty list from: none, store_create, store_update, store_delete, cascade_delete,
    enqueue, external_git, external_provider, external_http, model_inference, process_spawn,
    file_write, stream_open, audit_write
  cascade: list of child resources removed when this delete succeeds ([] if none or not a delete)
  availability: always | conditional_gitlab | feature_flag | config_required | retired
  stream: none | sse | websocket | chunked
  errors: list of non-2xx HTTP status integers the handler can return, e.g. [400, 404, 409]
  preconditions: 1-4 short strings (what must hold for success)
  postconditions: 1-4 short strings (what holds after success)
  handler: path:line of the handler function at HEAD (relative to the repo root)
  confidence: high | medium | low
  notes: one short sentence, or ""

Definitions
- kind: read = one resource, no change; list = a collection or search, no change; stream = long-lived
  response (SSE, websocket); external_effect = its main purpose is an effect outside Scarlett
  (git push, PR, provider call, webhook send). Use action for verbs on a resource (approve, cancel,
  run, clone...). A GET that changes state is an action, never read or list.
- scope: public = no identity needed; authenticated = any signed-in caller; tenant = within the
  caller's organization; project = requires access to the project in the path; owner = only the
  owner of the resource/session; admin = administrative capability; signature = verified webhook signature.
- idempotency: safe = no state change; idempotent = repeating gives the same state (PUT, most DELETE);
  request_id = a client request ID deduplicates; natural_key = a unique key in the data deduplicates
  (upsert by name); none = each call can create a new effect.
- mutates false requires effects [none] or only stream_open/model_inference. mutates true requires
  at least one mutating effect.
- availability: conditional_gitlab only for /web/gitlab routes; config_required when the handler returns
  503/501 or "not configured" without a setting; retired only if present_at_42db5275 is "no"
  (then handler is "" and errors may be [404]).
- confidence: high when you read the handler body; medium when you inferred from names and the router;
  low when you could not find the handler.

## Before you finish
Run: python3 ./http/check_group.py NN
Fix every problem it lists and rerun until it prints OK. Then reply with one line:
"group NN: OK <entries> entries, <h>/<m>/<l> high/medium/low confidence". Nothing else.
