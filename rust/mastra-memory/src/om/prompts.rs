//! Verbatim `@mastra/memory` prompt text, captured by `parity/om/gen_om_capture.mjs` from the pinned
//! bundle. The reflector system prompt embeds the observer output format and the observer guidelines,
//! so those are captured as whole text rather than re-typed.

/// Reflector system prompt up to the first embedded observer output format (`src-CHDmfrJu.js` 36312-36408).
pub const REFLECTOR_SYSTEM_HEAD: &str =
    include_str!("../../parity/om/prompts/reflector-system-head.txt");

/// Reflector system prompt between the two embedded observer output formats.
pub const REFLECTOR_SYSTEM_MIDDLE: &str =
    include_str!("../../parity/om/prompts/reflector-system-middle.txt");

/// `buildObserverOutputFormat(undefined)`: the format the live reflector embeds.
pub const OBSERVER_OUTPUT_FORMAT_LIVE: &str =
    include_str!("../../parity/om/prompts/observer-output-format-live.txt");

/// `buildObserverOutputFormat([])`.
pub const OBSERVER_OUTPUT_FORMAT: &str =
    include_str!("../../parity/om/prompts/observer-output-format.txt");

/// `COMPRESSION_GUIDANCE[1]`.
pub const COMPRESSION_GUIDANCE_1: &str =
    include_str!("../../parity/om/prompts/compression-guidance-1.txt");

/// `COMPRESSION_GUIDANCE[2]`.
pub const COMPRESSION_GUIDANCE_2: &str =
    include_str!("../../parity/om/prompts/compression-guidance-2.txt");

/// `COMPRESSION_GUIDANCE[3]`.
pub const COMPRESSION_GUIDANCE_3: &str =
    include_str!("../../parity/om/prompts/compression-guidance-3.txt");

/// `COMPRESSION_GUIDANCE[4]`.
pub const COMPRESSION_GUIDANCE_4: &str =
    include_str!("../../parity/om/prompts/compression-guidance-4.txt");
