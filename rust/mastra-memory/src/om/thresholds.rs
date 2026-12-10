//! Port of the observational-memory threshold helpers in `@mastra/memory`
//! (`dist/src-CHDmfrJu.js:33672-33736`: `getMaxThreshold`, `calculateDynamicThreshold`,
//! `resolveBufferTokens`, `resolveBlockAfter`, `resolveRetentionFloor`, `resolveActivationRatio`).
//!
//! A JS `undefined` input or output is `None`. Each fn mirrors the JS branch order exactly.

/// `messageTokens` / `observationTokens`: a fixed number, or a `{ min, max }` range where `max` is
/// the total budget and `min` is the floor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Threshold {
    Fixed(f64),
    Range { min: f64, max: f64 },
}

/// `bufferTokens`: `false` disables async buffering, a number is a ratio or an absolute count.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BufferTokens {
    Disabled,
    Tokens(f64),
}

/// `getMaxThreshold`.
pub fn get_max_threshold(threshold: Threshold) -> f64 {
    match threshold {
        Threshold::Fixed(value) => value,
        Threshold::Range { max, .. } => max,
    }
}

/// `Math.round` as JavaScript defines it: halves round toward +infinity.
pub fn js_round(value: f64) -> f64 {
    let floor = value.floor();
    if value - floor >= 0.5 {
        floor + 1.0
    } else {
        floor
    }
}

/// `calculateDynamicThreshold(threshold, currentObservationTokens)`.
pub fn calculate_dynamic_threshold(threshold: Threshold, current_observation_tokens: f64) -> f64 {
    match threshold {
        Threshold::Fixed(value) => value,
        Threshold::Range { min, max } => {
            let effective = (max - current_observation_tokens).max(min);
            js_round(effective)
        }
    }
}

/// `resolveBufferTokens(bufferTokens, messageTokens)`.
pub fn resolve_buffer_tokens(
    buffer_tokens: Option<BufferTokens>,
    message_tokens: Threshold,
) -> Option<f64> {
    match buffer_tokens? {
        BufferTokens::Disabled => None,
        BufferTokens::Tokens(tokens) if tokens > 0.0 && tokens < 1.0 => {
            Some(js_round(get_max_threshold(message_tokens) * tokens))
        }
        BufferTokens::Tokens(tokens) => Some(tokens),
    }
}

/// `resolveBlockAfter(blockAfter, messageTokens)`.
pub fn resolve_block_after(block_after: Option<f64>, message_tokens: Threshold) -> Option<f64> {
    let block_after = block_after?;
    if (1.0..100.0).contains(&block_after) {
        Some(js_round(get_max_threshold(message_tokens) * block_after))
    } else {
        Some(block_after)
    }
}

/// `resolveRetentionFloor(bufferActivation, messageTokensThreshold)`.
pub fn resolve_retention_floor(buffer_activation: f64, message_tokens_threshold: f64) -> f64 {
    if buffer_activation >= 1000.0 {
        return buffer_activation;
    }
    message_tokens_threshold * (1.0 - clamp_unit(buffer_activation))
}

/// `resolveActivationRatio(bufferActivation, messageTokensThreshold)`.
pub fn resolve_activation_ratio(buffer_activation: f64, message_tokens_threshold: f64) -> f64 {
    if buffer_activation >= 1000.0 {
        return clamp_unit(1.0 - buffer_activation / message_tokens_threshold);
    }
    clamp_unit(buffer_activation)
}

/// `Math.max(0, Math.min(1, value))`; NaN propagates as it does in JavaScript.
fn clamp_unit(value: f64) -> f64 {
    if value.is_nan() {
        value
    } else {
        value.clamp(0.0, 1.0)
    }
}
