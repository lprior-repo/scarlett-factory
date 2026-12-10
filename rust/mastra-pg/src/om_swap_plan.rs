//! Chunk-boundary choice of `swapBufferedToActive` (`@mastra/pg` `dist/index.js:16040-16060`).
//! Pure: the caller supplies each chunk's message tokens as the dist holds them (`messageTokens ?? 0`,
//! refreshed), because the running sum and the comparisons use JS `+` and relational operators.

use std::cmp::Ordering;

use crate::om_js::{Prim, add, compare};

/// Number of leading buffered chunks to activate. Always between 1 and `message_tokens.len()`
/// for a non-empty slice, as in the dist's fallback to a single chunk.
pub(crate) fn chunks_to_activate(
    message_tokens: &[Prim<'_>],
    current_pending_tokens: f64,
    message_tokens_threshold: f64,
    activation_ratio: f64,
    force_max_activation: bool,
) -> usize {
    let retention_floor = message_tokens_threshold * (1.0 - activation_ratio);
    // `Math.max(0, x)`: NaN stays NaN, unlike `f64::max`.
    let raw_target = current_pending_tokens - retention_floor;
    let target = if raw_target < 0.0 { 0.0 } else { raw_target };
    let target_prim = Prim::Num(target);
    let mut cumulative = Prim::Num(0.0);
    let mut best_over_boundary = 0;
    let mut best_over_tokens = Prim::Num(0.0);
    let mut best_under_boundary = 0;
    let mut best_under_tokens = Prim::Num(0.0);
    for (index, tokens) in message_tokens.iter().enumerate() {
        cumulative = add(&cumulative, tokens);
        let boundary = index + 1;
        if matches!(
            compare(&cumulative, &target_prim),
            Some(Ordering::Greater | Ordering::Equal)
        ) {
            if best_over_boundary == 0
                || matches!(
                    compare(&cumulative, &best_over_tokens),
                    Some(Ordering::Less)
                )
            {
                best_over_boundary = boundary;
                best_over_tokens = cumulative.clone();
            }
        } else if matches!(
            compare(&cumulative, &best_under_tokens),
            Some(Ordering::Greater)
        ) {
            best_under_boundary = boundary;
            best_under_tokens = cumulative.clone();
        }
    }
    let over_tokens = best_over_tokens.to_number();
    let under_tokens = best_under_tokens.to_number();
    let max_overshoot = retention_floor * 0.95;
    let overshoot = over_tokens - target;
    let remaining_after_over = current_pending_tokens - over_tokens;
    let remaining_after_under = current_pending_tokens - under_tokens;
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
