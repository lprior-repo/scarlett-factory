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

/// Whether the ladder needs another model call after an attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Ask [`LadderStepper::next_prompt`] for the next attempt.
    Continue,
    /// The reflection is settled; call [`LadderStepper::finish`].
    Done,
}

/// The ladder as a state machine. An async caller drives the model between steps; the sync
/// [`run_reflector_ladder`] drives the same steps in a loop.
pub struct LadderStepper<'a> {
    observations: &'a str,
    manual_prompt: Option<&'a str>,
    skip_continuation_hints: bool,
    target_threshold: f64,
    original_tokens: u64,
    max_level: u8,
    current_level: u8,
    attempts: u32,
    usage: Usage,
    parsed: ReflectorOutput,
    done: bool,
}

impl<'a> LadderStepper<'a> {
    /// `target_threshold` is the resolved `observationTokensThreshold`; the caller owns the default.
    /// `start_level` is `compressionStartLevel ?? 0`.
    pub fn new(
        observations: &'a str,
        manual_prompt: Option<&'a str>,
        skip_continuation_hints: bool,
        target_threshold: f64,
        start_level: u8,
    ) -> Self {
        Self {
            observations,
            manual_prompt,
            skip_continuation_hints,
            target_threshold,
            original_tokens: estimate_token_count(observations),
            max_level: MAX_COMPRESSION_LEVEL.min(start_level.saturating_add(LEVEL_SPAN)),
            current_level: start_level,
            attempts: 0,
            usage: Usage::default(),
            parsed: ReflectorOutput {
                observations: String::new(),
                degenerate: false,
                suggested_continuation: None,
                extraction_failures: Vec::new(),
            },
            done: false,
        }
    }

    /// The prompt for the next attempt, or `None` once the ladder has settled.
    pub fn next_prompt(&self) -> Option<String> {
        (!self.done && self.current_level <= self.max_level).then(|| {
            build_reflector_prompt(
                self.observations,
                self.manual_prompt,
                self.current_level,
                self.skip_continuation_hints,
            )
        })
    }

    /// Records one model reply and decides whether to keep climbing. `new_anchor_id` mints the
    /// fallback anchor id used when observation groups are reconciled.
    pub fn accept(
        &mut self,
        reply: ModelReply,
        new_anchor_id: &mut impl FnMut() -> String,
    ) -> Step {
        self.attempts += 1;
        self.usage.input_tokens += reply.usage.input_tokens;
        self.usage.output_tokens += reply.usage.output_tokens;
        self.usage.total_tokens += reply.usage.total_tokens;

        self.parsed = parse_reflector_output(&reply.text, Some(self.observations), new_anchor_id);
        let empty_output = !self.parsed.degenerate
            && !js::trim(self.observations).is_empty()
            && js::trim(&self.parsed.observations).is_empty();
        let reflected_tokens = if self.parsed.degenerate || empty_output {
            self.original_tokens
        } else {
            estimate_token_count(&self.parsed.observations)
        };
        let usable = !self.parsed.degenerate && !empty_output;
        let at_cap = self.current_level >= self.max_level;

        if (usable && validate_compression(reflected_tokens as f64, self.target_threshold))
            || at_cap
        {
            self.done = true;
            return Step::Done;
        }
        self.current_level = self.current_level.saturating_add(1).min(self.max_level);
        Step::Continue
    }

    /// The committed reflection, or the refusal to commit an empty one over non-empty observations.
    pub fn finish<E>(self) -> Result<LadderResult, LadderError<E>> {
        if !js::trim(self.observations).is_empty() && js::trim(&self.parsed.observations).is_empty()
        {
            return Err(LadderError::EmptyReflection {
                attempts: self.attempts,
                degenerate: self.parsed.degenerate,
                original_tokens: self.original_tokens,
            });
        }

        Ok(LadderResult {
            observations: self.parsed.observations,
            suggested_continuation: self.parsed.suggested_continuation,
            usage: (self.usage.total_tokens > 0).then_some(self.usage),
        })
    }
}

/// Runs the compression ladder over `observations` with a synchronous model.
///
/// Parameters are those of [`LadderStepper::new`]. `new_anchor_id` is called at most once per attempt.
pub fn run_reflector_ladder<E>(
    observations: &str,
    manual_prompt: Option<&str>,
    skip_continuation_hints: bool,
    target_threshold: f64,
    start_level: u8,
    mut model: impl FnMut(&str) -> Result<ModelReply, E>,
    mut new_anchor_id: impl FnMut() -> String,
) -> Result<LadderResult, LadderError<E>> {
    let mut stepper = LadderStepper::new(
        observations,
        manual_prompt,
        skip_continuation_hints,
        target_threshold,
        start_level,
    );
    while let Some(prompt) = stepper.next_prompt() {
        let reply = model(&prompt).map_err(LadderError::Model)?;
        stepper.accept(reply, &mut new_anchor_id);
    }
    stepper.finish()
}
