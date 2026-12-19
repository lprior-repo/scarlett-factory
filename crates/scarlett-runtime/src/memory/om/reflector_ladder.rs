use std::fmt;

use crate::memory::js;
use crate::memory::om::reflector::{build_reflector_prompt, validate_compression};
use crate::memory::om::reflector_output::{ReflectorOutput, parse_reflector_output};
use crate::memory::om::tokens::estimate_token_count;

const MAX_COMPRESSION_LEVEL: u8 = 4;
const LEVEL_SPAN: u8 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub total_tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelReply {
    pub text: String,
    pub usage: Usage,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LadderResult {
    pub observations: String,
    pub suggested_continuation: Option<String>,
    pub usage: Option<Usage>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LadderError<E> {
    Model(E),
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Continue,
    Done,
}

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
