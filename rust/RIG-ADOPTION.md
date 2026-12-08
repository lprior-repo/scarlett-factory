# Rig adoption map: provider boundary

Scope: `rust/factory-turn` owns the rig-backed provider boundary. Other crates (embed/memory, voice, tool-registry) are out of scope here and are mapped only for their rig equivalents.
Rig: `rig-core` `=0.47.1`, `default-features = false`.
Toolchain: build and test with `cargo +1.97.1`. The checkout default (1.97.0 nightly) is too old for rig-core. `--ignore-rust-version` is never used.
Oracle: `tests/fixtures/turn_loop.json` (captured from the original `@mastra/core` Agent). Invariant: the outbound request bytes, including key order, match the fixture.

Rig source paths below are relative to `rig-core-0.47.1/src/`.

## Completion (Anthropic Messages, unary)

| Hand-rolled (factory-turn) | Rig 0.47.1 | Status | Evidence |
|---|---|---|---|
| Body envelope `model`, `max_tokens`, `system`, `messages` | `providers/anthropic/completion.rs` via `Wire::encode(req, Mode::Unary)`. `preamble()` becomes top-level `system: [{type:text,text}]`. | Migrated. Rig emits keys in a different order; `order_top_level` reorders to the oracle order. | `turn_wire.rs` `build_request`, `order_top_level` |
| Message history | `CompletionRequest::chat_history` (pub field). Pushed directly: `.messages()` reorders history and must not be used. | Migrated. Prompt first, then history, as the oracle. | `turn_wire.rs` |
| Tool definitions | `ToolDefinition` plus `ToolInputStreaming::Off`. Without `Off`, rig adds `eager_input_streaming: true` per tool. | Migrated. Root `allOf/anyOf/oneOf` are nested by rig; the hand-rolled path sent schemas verbatim. Fixtures have no such roots. Open. | `turn_wire.rs`; `wire.rs` `nest_root_combinators` |
| `tool_choice: {type:auto}` | `ToolChoice::Auto` | Migrated; set only when tools are present. | `turn_wire.rs` |
| Headers `x-api-key`, `anthropic-version: 2023-06-01`, `content-type` | `AnthropicConfig::new(key).with_version("2023-06-01")` | Migrated. Rig's default version is `ANTHROPIC_VERSION_LATEST`, so the explicit version is required. | `turn_wire.rs` `build_request` |
| `anthropic-beta: structured-outputs-2025-11-13` only with tools | `AnthropicConfig::with_beta`, set per request | Migrated. | `turn_wire.rs` |
| Path `/v1/messages` | rig `uri` | Migrated (read from the encoded request). | `turn_wire.rs` |
| Assistant `tool_use` blocks `{type,id,name,input}` | `AssistantContent::tool_call` | Migrated; byte-identical. | fixtures |
| Tool-result `content` as a bare string (`value.to_string()` or error text), `is_error: true` on errors | Rig always emits `[{type:text,text}]` and rewrites empty content to `"Tool failed with no output."` | **Deviation, restored after encoding.** `restore_tool_results` rewrites each `tool_result` block's `content` from the matching history entry by `tool_use_id`, and sets `is_error`. | `turn_wire.rs` `restore_tool_results` |
| Blank request text parts | Rig drops `UserContent::Text` whose trimmed text is empty (`completion.rs:406`) | **Open.** An empty prompt would lose its text block. No fixture request has a blank text part, so this is not covered. Needs a decision: keep rig's drop, or restore the block as the restore pass does for tool results. | `completion.rs:406` |
| Response parsing `content[]`, `stop_reason` | `decode_reply` and `MessagesDecoder` (`providers/anthropic/streaming.rs`) | **Pending.** `parse_step` is still hand-rolled. Only moves if the transport moves to rig. | `turn_wire.rs` `parse_step` |
| HTTP transport and retries | rig `http_client` | Not used. The `Provider` trait stays the seam; rig only builds the body and headers. | `provider.rs` |
| Error mapping `{error:{message}}` to `AI_APICallError` | No rig equivalent matches the captured outcome | Keep hand-rolled. | `turn_loop.rs` |

Reachability: `Wire::encode` is public and returns the encoded request. `completion::body()` and `Messages::max_tokens()` are `pub(super)` and are not used.

## Streaming (SSE)

- Rig: `providers/anthropic/streaming.rs` `MessagesDecoder` with `Framing::Sse` (`http_client/framing`), and the generic `streaming/` event types. Each SSE frame is decoded as a `MessagesEvent`.
- Scarlett: the oracle captures unary replies only. There is no streaming path in `factory-turn`.
- Wire-identity requirement if streaming is adopted: SSE `event:`/`data:` framing, `usage`, and `stop_reason` must reach the host unchanged. Mastra's streamed output shape is not yet captured.
- Status: **Pending.** Not migrated. Nothing in the current oracle exercises it.

## Tools

- Rig: `tool/` plus `ToolDefinition`. `ToolSet::wire_definitions` (the hand-rolled wire form) was removed in `7b4ca4d`. `ToolSet::iter` remains for the host loop.
- Permissions, Mastra storage, and output shaping stay host-side.
- Status: definitions migrated. Rig's agent loop (`AgentRun`) is a candidate for the generic loop but is not adopted: `run_turn` keeps Mastra's step and outcome shape.

## Embeddings

- Rig: `embeddings/` (`embed.rs`, `embedding.rs`, builder) and per-provider `Embeddings` wires (OpenAI, Cohere, Gemini, Ollama, VoyageAI).
- Scarlett: no production embedder is configured (PgVector only). Nothing in `factory-turn` embeds.
- Status: **Not adopted.** No dependency is added without a caller. `embed/memory` is out of scope.

## Transcription

- Rig: `transcription.rs` (`TranscriptionRequest`, builder) and the OpenAI-shaped `Transcriptions` wire (`providers/openai/wire/modality.rs`), plus Gemini.
- Coverage: the OpenAI-compatible transcriber covers most of the voice registry. Mistral and Deepgram have no rig transcription wire. These are explicit gaps and must be documented, not hand-rolled.
- Status: **Not adopted here.** Voice is out of scope for this map.

## Planned change set

1. ~~Depend on `rig-core = 0.47.1`.~~ Done in `7b4ca4d`.
2. ~~Build the request body with rig's Anthropic Messages wire.~~ Done in `7b4ca4d`.
3. Resolve the blank request text part decision (see Open above).
4. Decide whether the root-combinator schema nesting matters for any real tool. Fixtures do not cover it.
5. Keep `parse_step`, `run_turn`, `outcome_json`, and the `Provider` seam hand-rolled until the rig decoder is evaluated.

## Status

- [x] Source map written from read-only inspection.
- [x] Rig types compile in the crate (`cargo +1.97.1`).
- [x] Fixture replay green with the rig-built body. Byte-order check: the replayed request bodies match the captured fixture strings exactly, not only as `Value` equality.
- [x] Hand-rolled wire builder removed (`to_wire`, `wire_part`, `ToolSet::wire_definitions`).
- [ ] Blank request text part decision.
- [ ] Streaming, embeddings, transcription: see sections above.
- [ ] Net line delta measured.
