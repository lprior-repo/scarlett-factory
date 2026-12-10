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
| Blank request text parts | Rig drops `UserContent::Text` whose trimmed text is empty (`completion.rs:406`), in any position | **Deviation, restored after encoding.** `rig_boundary::BlankUsers` sends each blank user turn as a marker-prefixed non-blank text and strips the marker from every string in the body. | `rig_boundary.rs` `BlankUsers`; `replay_rig_boundary` (`blank_prompt_after_history_is_sent_exact`, `blank_user_turn_before_history_is_sent_exact`) |
| Anthropic system turns (`rig_boundary::anthropic_body`) | Rig keeps a mid-conversation system turn in `messages` for models that take it (`anthropic/wire.rs` `later_system`: `InPlace`), and does not merge adjacent user turns. | **Deviation, owned here.** Every system turn is lifted, in order, into `system` as one text part each; the other turns merge where same-role turns meet (user and assistant) into one message with a part per turn. | `rig_boundary.rs` `anthropic_body`, `merged_messages`; `replay_rig_boundary` (`system_between_users_merges_on_mid_conversation_model`) |
| Response parsing `content[]`, `stop_reason` | `decode_reply` takes `WireFrame::{Text,Bytes}` and returns rig's `Response` | **Kept hand-rolled.** `parse_step` must validate `stop_reason` (`end_turn`/`tool_use`) and block types (`text`/`tool_use`) first, with oracle-visible error text. Rig's decode would run after those checks and remove no code. | `turn_wire.rs` `parse_step` |
| HTTP transport and retries | rig `http_client` | Not used. The `Provider` trait stays the seam; rig only builds the body and headers. | `provider.rs` |
| Error mapping `{error:{message}}` to `AI_APICallError` | No rig equivalent matches the captured outcome | Keep hand-rolled. | `turn_loop.rs` |

Reachability: `Wire::encode` is public and returns the encoded request. `completion::body()` and `Messages::max_tokens()` are `pub(super)` and are not used.

## Streaming (SSE)

- Rig: `Framing::Sse.split` (`rig_core::wire`) yields the event data; `MessagesDecoder` (Anthropic) and `ResponsesDecoder` (OpenAI) classify each frame. Wrapped in `rust/factory-turn/src/rig_boundary.rs` as `decode_anthropic_sse` and `decode_responses_sse`. Both take a complete buffered reply (`&[u8]`), not a live stream: they are not incremental, and nothing here proves behavior when a frame is split across network chunks.
- Oracle: none. `original.provider.jsonl` holds 7 streamed request bodies and no stream replies, so `tests/replay_rig_sse.rs` decodes hand-authored replies in each provider's documented event sequence. Those tests pin rig's classification, not the original's bytes.
- Status: **Adopted for decode.** The custom-provider stream check stays hand-rolled (see below).


## Custom provider checks (`rust/parity/factory-custom-provider-check-client.rs`)

- Raw `GET {base}/models` and `POST {base}/chat/completions` with `stream: true`.
- Behavior rig's client does not provide and the oracle sees: refused redirects, 2 MB body cap, latin1 header encoding, and secret-redacted error text.
- Status: **Kept hand-rolled.** Rig's client would not reproduce these responses byte-for-byte.

## Tools

- Rig: `tool/` plus `ToolDefinition`. `ToolSet::wire_definitions` (the hand-rolled wire form) was removed in `7b4ca4d`.
- Loop: `factory_turn::turn_loop::run_turn` drives rig's sans-I/O `rig_agent::run::AgentRun`. Step and outcome shape stay Mastra's. Tools live in `factory_turn::turn_tools::ToolSet`, which wraps rig's insertion-ordered `rig_agent::tool::ToolSet`; `tool_set()` builds it from the captured schemas.
- Permissions, Mastra storage, and output shaping stay host-side: `run_tool` maps each `ToolResult` into `ToolOutput`, and `to_output` keeps the original error text (`model_feedback()` when present).
- Gate: `tests/replay_turn_loop.rs` replays all 8 captured turns in `turn_loop.json`. Each case asserts every wire request, including the tool results sent on the last model call, plus the exact outcome JSON. `unknown_tool_multi` covers mixed known/unknown call order and the unknown-tool message.
- Status: **Adopted.** `run_turn` has no production caller yet (see Call site).

## Call site for `run_turn` (not yet wired)

- Native agent-generate handler: `rust/parity/factory-mastra-api-agent-generate.rs`. Any request with active tools (`active_tools_are_inert` false) is proxied to the Mastra original, so the native path never runs a tool loop today.
- Proposed insertion point: after `active_tools_are_inert` in `handle` (around line 100), for the native tool path. Build the `ToolSet` from the agent's tool definitions, call `run_turn` with the model config and prompt, and project the `outcome_json` result through the existing `generate_result` shaping.
- Blocked until: the native handler serves tool-bearing requests (today they proxy), and permission checks are ported to the `Provider`/tool seam. Until then the loop is covered only by replay.

## OpenAI Responses body (`rust/factory-turn/src/rig_boundary.rs`)

| Hand-rolled | Rig 0.47.1 | Status | Evidence |
|---|---|---|---|
| `input` items, `model`, system and user turns | `providers/openai/responses_api/wire::Responses` via `OpenAIConfig::with_system_instructions_as_messages()` | Migrated. | `rig_boundary::responses_body` |
| System and assistant `content` as a plain string | Rig sends a list of typed parts | **Deviation, restored after encoding.** `restore_responses_items` flattens those items to `{role, content:"str"}`. | `rig_boundary.rs` |
| Item keys `type`, `id`, `status` | Rig adds all three | **Deviation, stripped.** The oracle has none of them. | `rig_boundary.rs` |
| No `max_output_tokens` | Unset | Migrated. | `replay_rig_boundary` |

Replay: `tests/replay_rig_boundary.rs` rebuilds all 19 captured requests in `tests/fixtures/rig_boundary_oracle.jsonl` (13 Responses, 6 Messages) and compares them with the captured bodies by `Value` equality. The capture stores each object's keys alphabetized, so it does not pin wire key order; byte order is pinned by `turn_loop.json`.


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
5. ~~Drive the tool loop with rig's `AgentRun`, keeping Mastra's step and outcome shape in `run_turn`.~~ Done on this branch; `run_turn` still needs a native caller (see Call site). Keep `parse_step`, the custom-provider check client, `outcome_json`, and the `Provider` seam hand-rolled, as recorded above.

## Status

- [x] Source map written from read-only inspection.
- [x] Rig types compile in the crate (`cargo +1.97.1`).
- [x] Fixture replay green with the rig-built body. Byte-order check: the replayed request bodies match the captured fixture strings exactly, not only as `Value` equality.
- [x] Hand-rolled wire builder removed (`to_wire`, `wire_part`, `ToolSet::wire_definitions`).
- [x] Blank request text part and root-combinator schemas, covered by `replay_anthropic_wire`.
- [ ] Streaming, embeddings, transcription: see sections above.
- [ ] Net line delta measured.
