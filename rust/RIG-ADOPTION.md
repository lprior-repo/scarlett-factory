# Rig adoption map: factory-turn provider boundary

Scope: `rust/factory-turn` only (single owner of the rig-backed provider boundary).
Rig: `rig-core` 0.47.1, Anthropic Messages wire (`providers/anthropic`).
Oracle: `tests/fixtures/turn_loop.json` (captured from the original `@mastra/core` Agent).

Rig source paths below are relative to `rig-core-0.47.1/src/`.

## Responsibility map

| Hand-rolled (factory-turn) | Rig 0.47.1 | Wire-identical? | Evidence |
|---|---|---|---|
| Request body envelope `model`, `max_tokens`, `system`, `messages` | `providers/anthropic/completion.rs` `base()` (~L268-350) via `Wire::encode` | Yes for system (`[{type:text,text}]`), model, messages text blocks. `max_tokens` must be set explicitly: rig's `max_tokens()` (`wire.rs:551`, `pub(super)`) errors without it. | `turn_wire.rs:36-66`; fixture `max_tokens: 128000` |
| Tool definitions `name`, `description`, `input_schema` | `completion.rs` `tools()` (~L585-630) | Only with `Quirks` eager flag off: rig adds `eager_input_streaming: true` per tool by default (`wire.rs:123`, `completion.rs:623`). Needs `ToolInputStreaming::Off`. Non-strict root `allOf/anyOf/oneOf` are nested by rig (`nest_root_combinators`); hand-rolled passes schema verbatim. Differs only for those root keywords. | `turn_tools.rs:43-55` |
| `tool_choice: {type:auto}` | `tool_choice()` `completion.rs:585` maps `ToolChoice::Auto` to `{type:auto}` | Yes | `turn_wire.rs:~62` |
| Headers `x-api-key`, `anthropic-version: 2023-06-01`, `content-type` | `wire.rs` `headers_with` (~L440-480), `with_version`, `Messages::encode` (~L731) | Yes if `with_version("2023-06-01")` is set. Rig's default version is `ANTHROPIC_VERSION_LATEST`. | `turn_wire.rs:14,54-56` |
| `anthropic-beta: structured-outputs-2025-11-13` only when tools present | `betas_with` (`wire.rs:482`) merges configured betas, then per-request extras | Achievable: set the beta per call when tools are non-empty, via `with_beta`. Rig adds nothing else without `BetaHeader` mode. | `turn_wire.rs:55-57` |
| Tool-result message `content` as a bare string (JSON `value.to_string()`, or error text + `is_error`) | `completion.rs` `user_part()` (~L404-435) wraps content in `[{type:text,text}]`; empty content becomes `""` or `"Tool failed with no output."` | **No.** Rig always sends an array. Thin mapping required to emit the string form. | `turn_messages.rs:70-95`; fixture tool-loop cases |
| Blank text parts | `user_part()` drops `text.trim().is_empty()` | **No** on the edge. Hand-rolled keeps blank text. | `turn_messages.rs` `wire_part` |
| Response parsing `content[]`, `stop_reason` (`end_turn`, `tool_use`) | `decode_reply` / `Messages` decoder (`wire.rs`, `streaming.rs`) | Not evaluated. Only needed if the transport moves to rig. | `turn_wire.rs:86-122` |
| HTTP transport and retries | rig's `http_client` (`rig_http`) | Not used. The `Provider` trait stays the seam; rig only builds the body and headers. | `provider.rs` |
| Error mapping `{error:{message}}` to `AI_APICallError` | none in rig's Messages error path that matches the captured outcome | Keep the hand-rolled mapping. | `turn_loop.rs:118-125` |

## Not reachable from outside rig

- `completion::body()` is `pub(super)` (`completion.rs:190`).
- `Messages::max_tokens()` is `pub(super)` (`wire.rs:551`).
- The public entry point is `Wire::encode` (`providers/anthropic/wire.rs:731`), which returns an encoded HTTP request. Its body is the rig-built JSON. `encode_with` is `pub` but needs the same `CompletionRequest` input.

Unverified until the spike compiles: whether `CompletionRequest` and its builder are public from `rig::completion`, and whether the encoded body can be read as bytes without transport.

## Planned change set

1. Depend on `rig-core = 0.47.1` in `rust/factory-turn/Cargo.toml`.
2. Build the request body with rig's Anthropic `Messages` wire: `ToolInputStreaming::Off`, `with_version("2023-06-01")`, explicit `max_tokens`, per-call beta for tools.
3. Keep one thin mapping for the tool-result string form (`turn_messages.rs` `wire_part`), because rig's array form does not match the captured wire.
4. Keep `parse_step`, `run_turn`, `outcome_json`, and the `Provider` seam hand-rolled. Their shapes are Mastra's, not rig's.
5. Record any remaining diff here after the fixture replay runs.

## Status

- [x] Source map written from read-only inspection.
- [ ] Rig types compile in the crate.
- [ ] Fixture replay green with rig-built body.
- [ ] Hand-rolled lines removed and net delta measured.
