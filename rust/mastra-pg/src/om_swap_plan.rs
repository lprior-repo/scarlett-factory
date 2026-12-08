//! Chunk-boundary choice of `swapBufferedToActive` (`@mastra/pg` `dist/index.js:16040-16060`).
//! Pure: the caller supplies each chunk's message tokens (`messageTokens ?? 0`, refreshed).

/// Number of leading buffered chunks to activate. Always between 1 and `message_tokens.len()`
/// for a non-empty slice, as in the dist's fallback to a single chunk.
pub fn chunks_to_activate(
    message_tokens: &[f64],
    current_pending_tokens: f64,
    message_tokens_threshold: f64,
    activation_ratio: f64,
    force_max_activation: bool,
) -> usize {
    let retention_floor = message_tokens_threshold * (1.0 - activation_ratio);
    let target = (current_pending_tokens - retention_floor).max(0.0);
    let mut cumulative = 0.0;
    let mut best_over_boundary = 0;
    let mut best_over_tokens = 0.0;
    let mut best_under_boundary = 0;
    let mut best_under_tokens = 0.0;
    for (index, tokens) in message_tokens.iter().enumerate() {
        cumulative += tokens;
        let boundary = index + 1;
        if cumulative >= target {
            if best_over_boundary == 0 || cumulative < best_over_tokens {
                best_over_boundary = boundary;
                best_over_tokens = cumulative;
            }
        } else if cumulative > best_under_tokens {
            best_under_boundary = boundary;
            best_under_tokens = cumulative;
        }
    }
    let max_overshoot = retention_floor * 0.95;
    let overshoot = best_over_tokens - target;
    let remaining_after_over = current_pending_tokens - best_over_tokens;
    let remaining_after_under = current_pending_tokens - best_under_tokens;
    let min_remaining = 1000.0_f64.min(retention_floor);
    let over_is_usable = remaining_after_over >= min_remaining
        && (force_max_activation || overshoot <= max_overshoot);
    if best_over_boundary > 0 && over_is_usable {
        best_over_boundary
    } else if best_under_boundary > 0 && remaining_after_under >= min_remaining {
        best_under_boundary
    } else if best_over_boundary > 0 {
        best_over_boundary
    } else {
        1
    }
}
