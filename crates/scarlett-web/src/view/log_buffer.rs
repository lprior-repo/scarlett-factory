use std::collections::VecDeque;
use std::ops::Range;

use super::num::{floor_to_usize, u64_to_f64, usize_to_f64};

pub(super) const ROW_HEIGHT_PX: f64 = 18.0;
const OVERSCAN_ROWS: usize = 20;
const MAX_WINDOW_ROWS: usize = 400;
pub(super) const MAX_LINE_CHARS: usize = 2000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LogBuffer {
    base: u64,
    lines: VecDeque<String>,
    capacity: usize,
    evicted_older: u64,
}

impl LogBuffer {
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            base: 0,
            lines: VecDeque::new(),
            capacity: capacity.max(1),
            evicted_older: 0,
        }
    }

    pub(crate) fn from_lines(lines: Vec<String>, capacity: usize) -> Self {
        let mut buffer = Self::new(capacity);
        buffer.append(lines);
        buffer
    }

    pub(crate) fn append(&mut self, lines: impl IntoIterator<Item = String>) {
        self.lines.extend(lines);
        let excess = self.lines.len().saturating_sub(self.capacity);
        self.lines.drain(..excess);
        self.base = self
            .base
            .saturating_add(u64::try_from(excess).map_or(u64::MAX, |wide| wide));
        self.evicted_older = self
            .evicted_older
            .saturating_add(u64::try_from(excess).map_or(u64::MAX, |wide| wide));
    }

    pub(crate) fn base(&self) -> u64 {
        self.base
    }

    pub(crate) fn len(&self) -> usize {
        self.lines.len()
    }

    pub(crate) fn line(&self, index: usize) -> Option<&str> {
        self.lines.get(index).map(String::as_str)
    }

    pub(crate) fn evicted_older(&self) -> u64 {
        self.evicted_older
    }
}

fn finite_non_negative(value: f64) -> f64 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        0.0
    }
}

pub(super) fn visible_range(total: usize, scroll_top: f64, viewport_px: f64) -> Range<usize> {
    let top = finite_non_negative(scroll_top);
    let height = finite_non_negative(viewport_px);
    let first_visible = floor_to_usize(top / ROW_HEIGHT_PX).min(total);
    let last_visible = floor_to_usize((top + height) / ROW_HEIGHT_PX)
        .saturating_add(1)
        .min(total);
    let start = first_visible.saturating_sub(OVERSCAN_ROWS).min(total);
    let end = last_visible
        .saturating_add(OVERSCAN_ROWS)
        .min(total)
        .min(start.saturating_add(MAX_WINDOW_ROWS));
    start..end
}

pub(super) fn anchored_scroll_top(scroll_top: f64, old_base: u64, new_base: u64) -> f64 {
    let shift = (u64_to_f64(old_base) - u64_to_f64(new_base)) * ROW_HEIGHT_PX;
    (finite_non_negative(scroll_top) + shift).max(0.0)
}

pub(super) fn is_at_bottom(scroll_top: f64, viewport_px: f64, total: usize) -> bool {
    finite_non_negative(scroll_top) + finite_non_negative(viewport_px) + ROW_HEIGHT_PX
        >= usize_to_f64(total) * ROW_HEIGHT_PX
}

pub(super) fn bottom_scroll_top(viewport_px: f64, total: usize) -> f64 {
    (usize_to_f64(total) * ROW_HEIGHT_PX - finite_non_negative(viewport_px)).max(0.0)
}

pub(super) fn truncate_line(line: &str) -> (&str, usize) {
    match line.char_indices().nth(MAX_LINE_CHARS) {
        Some((cut, _)) => match line.split_at_checked(cut) {
            Some((head, tail)) => (head, tail.chars().count()),
            None => (line, 0),
        },
        None => (line, 0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numbered(from: usize, to: usize) -> Vec<String> {
        (from..to).map(|n| format!("line {n}")).collect()
    }

    #[test]
    fn window_is_bounded_for_a_huge_log_and_a_huge_viewport() {
        let range = visible_range(5_000_000, 9_000_000.0, 600.0);
        assert!(
            range.len() <= 600.0_f64.div_euclid(ROW_HEIGHT_PX) as usize + 2 * OVERSCAN_ROWS + 2
        );
        assert!(range.contains(&500_000));
        assert!(visible_range(5_000_000, 0.0, 1.0e12).len() <= MAX_WINDOW_ROWS);
    }

    #[test]
    fn window_never_exceeds_the_buffer_and_survives_bad_numbers() {
        assert_eq!(visible_range(0, 0.0, 400.0), 0..0);
        assert_eq!(visible_range(10, f64::NAN, f64::INFINITY), 0..10);
        assert_eq!(visible_range(10, -5.0, 100.0), 0..10);
        assert_eq!(visible_range(10, 1.0e15, 100.0).end, 10);
    }

    #[test]
    fn capacity_evicts_oldest_on_append_and_keeps_absolute_numbering() {
        let mut buffer = LogBuffer::new(3);
        buffer.append(numbered(0, 5));
        assert_eq!((buffer.base(), buffer.evicted_older()), (2, 2));
        assert_eq!(buffer.line(0), Some("line 2"));
        assert_eq!(buffer.len(), 3);
    }

    #[test]
    fn eviction_at_the_top_moves_the_scroll_offset_up() {
        let mut buffer = LogBuffer::from_lines(numbered(0, 10), 10);
        let scroll_top = 5.0 * ROW_HEIGHT_PX;
        let old_base = buffer.base();
        buffer.append(numbered(10, 13));
        let adjusted = anchored_scroll_top(scroll_top, old_base, buffer.base());
        assert_eq!(
            buffer.line((adjusted / ROW_HEIGHT_PX) as usize),
            Some("line 5")
        );
    }

    #[test]
    fn follow_tail_detection_and_long_lines() {
        assert!(is_at_bottom(900.0, 100.0, 55));
        assert!(!is_at_bottom(0.0, 100.0, 1000));
        assert_eq!(bottom_scroll_top(100.0, 1000), 17_900.0);
        let long = "é".repeat(MAX_LINE_CHARS + 7);
        let (shown, omitted) = truncate_line(&long);
        assert_eq!((shown.chars().count(), omitted), (MAX_LINE_CHARS, 7));
        assert_eq!(truncate_line("short"), ("short", 0));
    }
}
