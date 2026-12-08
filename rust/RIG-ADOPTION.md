# Rig adoption map: provider boundary

Scope: `rust/factory-turn` owns the rig-backed provider boundary. Other crates (embed/memory, voice, tool-registry) are out of scope here and are mapped only for their rig equivalents.
Rig: `rig-core` `=0.47.1`, `default-features = false`.
Toolchain: build and test with `cargo +1.97.1`. The checkout default (1.97.0 nightly) is too old for rig-core. `--ignore-rust-version` is never used.
Oracle: `tests/fixtures/turn_loop.json` (captured from the original `@mastra/core` Agent). Invariant: the outbound request bytes, including key order, match the fixture.
Second oracle: `tests/fixtures/anthropic_wire.json` (ai-sdk 4.0.112 layer) for blank user text and root-combinator tool schemas.

Rig source paths below are relative to `rig-core-0.47.1/src/`.

## Completion (Anthropic Messages, unary)

| Hand-rolled (factory-turn) | Rig 0.47.1 | Status | Evidence |
|---|---|---|---|
| Body envelope `model`, `max_tokens`, `system`, `messages` | `providers/anthropic/completion.rs` via `Wire::encode(req, Mode::Unary)`. `preamble()` becomes top-level `system: [{type:text,text}]`. | Migrated. Rig emits keys in a different order; `order_top_level` reorders to the oracle order. | `turn_wire.rs` `build_request`, `order_top_level` |
| Message history | `CompletionRequest::chat_history` (pub field). Pushed directly: `.messages()` reorders history and must not be used. | Migrated. Prompt first, then history, as the oracle. | `turn_wire.rs` |
| Tool definitions | Raw JSON via `additional_params({tools})`. Rig's typed `ToolDefinition` rewrites root `allOf/anyOf/oneOf` and adds `eager_input_streaming`, so the schema is sent verbatim instead. | Migrated. Root combinators are covered by `replay_anthropic_wire` (`root_allof_tool`). | `turn_wire.rs` `build_request`; `tests/replay_anthropic_wire.rs` |
| `tool_choice: {type:auto}` | `ToolChoice::Auto` | Migrated; set only when tools are present. | `turn_wire.rs` |
| Headers `x-api-key`, `anthropic-version: 2023-06-01`, `content-type` | `AnthropicConfig::new(key).with_version("2023-06-01")` | Migrated. Rig's default version is `ANTHROPIC_VERSION_LATEST`, so the explicit version is required. | `turn_wire.rs` `build_request` |
| `anthropic-beta: structured-outputs-2025-11-13` only with tools | `AnthropicConfig::with_beta`, set per request | Migrated. | `turn_wire.rs` |
| Path `/v1/messages` | rig `uri` | Migrated (read from the encoded request). | `turn_wire.rs` |
| Assistant `tool_use` blocks `{type,id,name,input}` | `AssistantContent::tool_call` | Migrated; byte-identical. | fixtures |
| Tool-result `content` as a bare string (`value.to_string()` or error text), `is_error: true` on errors | Rig always emits `[{type:text,text}]` and rewrites empty content to `"Tool failed with no output."` | **Deviation, restored after encoding.** `restore_tool_results` rewrites each `tool_result` block's `content` from the history, pairing each id's blocks with its outputs in order (ids can repeat across steps), and sets `is_error`. | `turn_wire.rs` `restore_tool_results` |
| Blank request text parts | Rig drops `UserContent::Text` whose trimmed text is empty (`completion.rs:406`) | **Deviation, restored after encoding.** `restore_blank_prompt` puts the blank prompt text block back, as the oracle sends it. | `turn_wire.rs` `restore_blank_prompt`; `replay_anthropic_wire` (`blank_user_text`) |
| Response parsing `content[]`, `stop_reason` | `decode_reply` takes `WireFrame::{Text,Bytes}` and returns rig's `Response` | **Kept hand-rolled.** `parse_step` must validate `stop_reason` (`end_turn`/`tool_use`) and block types (`text`/`tool_use`) first, with oracle-visible error text. Rig's decode would run after those checks and remove no code. | `turn_wire.rs` `parse_step` |
| HTTP transport and retries | rig `http_client` | Not used. The `Provider` trait stays the seam; rig only builds the body and headers. | `provider.rs` |
| Error mapping `{error:{message}}` to `AI_APICallError` | No rig equivalent matches the captured outcome | Keep hand-rolled. | `turn_loop.rs` |

Reachability: `Wire::encode` is public and returns the encoded request. `completion::body()` and `Messages::max_tokens()` are `pub(super)` and are not used.

## Streaming (SSE)

- Rig: `providers/anthropic/streaming.rs` `MessagesDecoder` with `Framing::Sse` (`http_client/framing`), and the generic `streaming/` event types.
- Scarlett: `factory-turn` has no streaming path. The oracle captures unary replies only.
- The streamed provider-check replay lives in `rust/parity/factory-custom-provider-check-stream.rs`, outside this crate.
- Status: **Not adopted here.** Nothing in the current oracle exercises it.

## Custom provider checks (`rust/parity/factory-custom-provider-check-client.rs`)

- Raw `GET {base}/models` and `POST {base}/chat/completions` with `stream: true`.
- Behavior rig's client does not provide and the oracle sees: refused redirects, 2 MB body cap, latin1 header encoding, and secret-redacted error text.
- Status: **Kept hand-rolled.** Rig's client would not reproduce these responses byte-for-byte.

## Tools

- Rig: `tool/` plus `ToolDefinition`. `ToolSet::wire_definitions` (the hand-rolled wire form) was removed in `7b4ca4d`. `ToolSet::iter` remains for the host loop.
- Permissions, Mastra storage, and output shaping stay host-side.
- Status: definitions migrated as raw JSON (see the Completion table). Rig's agent loop (`AgentRun`) is a candidate for the generic loop but is not adopted: `run_turn` keeps Mastra's step and outcome shape.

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
3. ~~Blank request text part.~~ Done in `9aea6ac` (`restore_blank_prompt`).
4. ~~Root-combinator schema nesting.~~ Done in `9aea6ac` (raw tool schemas).
5. Keep `parse_step`, the custom-provider check client, `run_turn`, `outcome_json`, and the `Provider` seam hand-rolled, as recorded above.

## Status

- [x] Source map written from read-only inspection.
- [x] Rig types compile in the crate (`cargo +1.97.1`).
- [x] Fixture replay green with the rig-built body. Byte-order check: the replayed request bodies match the captured fixture strings exactly, not only as `Value` equality.
- [x] Hand-rolled wire builder removed (`to_wire`, `wire_part`, `ToolSet::wire_definitions`).
- [x] Blank request text part and root-combinator schemas, covered by `replay_anthropic_wire`.
- [ ] Streaming, embeddings, transcription: see sections above.
- [ ] Net line delta measured.
