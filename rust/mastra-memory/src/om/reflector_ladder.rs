//! `ReflectorRunner.call`, the escalating compression ladder, from `@mastra/memory`'s observational
//! memory (`src-CHDmfrJu.js:36784-36950`).
//!
//! The original retries the reflector at increasing compression levels until the reflection comes in
//! under the threshold, the level cap is reached, or the output is unusable. A degenerate or empty
//! reflection counts as a failed attempt with the input's own token count, and an empty reflection of
//! non-empty observations is refused rather than committed.
//!
//! The model call is supplied by the caller, so the ladder is independent of the agent transport. The
//! streaming markers of the original are not ported: they are only written when a stream context is
//! present, and this ladder runs without one.

use std::fmt;

use crate::js;
use crate::om::reflector::{build_reflector_prompt, validate_compression};
use crate::om::reflector_output::{ReflectorOutput, parse_reflector_output};
use crate::om::tokens::estimate_token_count;

/// `Math.min(4, startLevel + 3)`: the highest compression level the ladder reaches.
const MAX_COMPRESSION_LEVEL: u8 = 4;
/// Levels above the start level that the ladder may try.
const LEVEL_SPAN: u8 = 3;

/// Token usage reported by one model call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub total_tokens: u64,
}

/// One reflector model reply: the text and its usage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelReply {
    pub text: String,
    pub usage: Usage,
}

/// The ladder's committed reflection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LadderResult {
    pub observations: String,
    pub suggested_continuation: Option<String>,
    /// Usage summed over every attempt. `None` when no attempt reported any tokens, matching the
    /// original's `totalTokens > 0` check.
    pub usage: Option<Usage>,
}

/// Why the ladder stopped without a reflection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LadderError<E> {
    /// The model call failed; the caller's error is passed through.
    Model(E),
    /// Every attempt produced an empty or degenerate reflection of non-empty observations.
    EmptyReflection {
        attempts: u32,
        degenerate: bool,
        original_tokens: u64,
    },
}

impl<E: fmt::Display> fmt::Display for LadderError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Model(error) => error.fmt(f),
            Self::EmptyReflection {
                attempts,
                degenerate,
                original_tokens,
            } => write!(
                f,
                "Reflector produced empty output after {attempts} attempt(s){} \u{2014} refusing to commit an empty reflection over {original_tokens} observation tokens",
                if *degenerate {
                    " (degenerate repetition)"
                } else {
                    ""
                },
            ),
        }
    }
}

/// Runs the compression ladder over `observations`.
///
/// `target_threshold` is the resolved `observationTokensThreshold`; the caller owns the default.
/// `start_level` is `compressionStartLevel ?? 0`. `new_anchor_id` mints the fallback anchor id used
/// when observation groups are reconciled, and is called at most once per attempt.
pub fn run_reflector_ladder<E>(
    observations: &str,
    manual_prompt: Option<&str>,
    skip_continuation_hints: bool,
    target_threshold: f64,
    start_level: u8,
    mut model: impl FnMut(&str) -> Result<ModelReply, E>,
    mut new_anchor_id: impl FnMut() -> String,
) -> Result<LadderResult, LadderError<E>> {
    let original_tokens = estimate_token_count(observations);
    let max_level = MAX_COMPRESSION_LEVEL.min(start_level.saturating_add(LEVEL_SPAN));
    let mut current_level = start_level;
    let mut attempts: u32 = 0;
    let mut usage = Usage::default();
    let mut parsed = ReflectorOutput {
        observations: String::new(),
        degenerate: false,
        suggested_continuation: None,
        extraction_failures: Vec::new(),
    };

    while current_level <= max_level {
        attempts += 1;
        let prompt = build_reflector_prompt(
            observations,
            manual_prompt,
            current_level,
            skip_continuation_hints,
        );
        let reply = model(&prompt).map_err(LadderError::Model)?;
        usage.input_tokens += reply.usage.input_tokens;
        usage.output_tokens += reply.usage.output_tokens;
        usage.total_tokens += reply.usage.total_tokens;

        parsed = parse_reflector_output(&reply.text, Some(observations), &mut new_anchor_id);
        let empty_output = !parsed.degenerate
            && !js::trim(observations).is_empty()
            && js::trim(&parsed.observations).is_empty();
        let reflected_tokens = if parsed.degenerate || empty_output {
            original_tokens
        } else {
            estimate_token_count(&parsed.observations)
        };
        let usable = !parsed.degenerate && !empty_output;

        if usable
            && (validate_compression(reflected_tokens as f64, target_threshold)
                || current_level >= max_level)
        {
            break;
        }
        if !usable && current_level >= max_level {
            break;
        }
        current_level = current_level.saturating_add(1).min(max_level);
    }

    if !js::trim(observations).is_empty() && js::trim(&parsed.observations).is_empty() {
        return Err(LadderError::EmptyReflection {
            attempts,
            degenerate: parsed.degenerate,
            original_tokens,
        });
    }

    Ok(LadderResult {
        observations: parsed.observations,
        suggested_continuation: parsed.suggested_continuation,
        usage: (usage.total_tokens > 0).then_some(usage),
    })
}
