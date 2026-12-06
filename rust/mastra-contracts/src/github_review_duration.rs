//! Display formatter from Factory's `integrations/github/review-status-comment.ts`.

/// Formats elapsed milliseconds as the review status comment displays them.
#[must_use]
pub fn format_duration(milliseconds: f64) -> String {
    // Clamping first makes Rust rounding equivalent to Math.max(0, Math.round(x)),
    // while keeping NaN instead of replacing it with zero.
    let seconds = if milliseconds < 0.0 {
        0.0
    } else {
        (milliseconds / 1_000.0).round()
    };
    let hours = (seconds / 3_600.0).floor();
    let minutes = ((seconds % 3_600.0) / 60.0).floor();
    let mut buffer = ryu_js::Buffer::new();
    if hours > 0.0 {
        let mut minute_buffer = ryu_js::Buffer::new();
        format!(
            "{}h {}m",
            buffer.format(hours),
            minute_buffer.format(minutes)
        )
    } else if minutes > 0.0 {
        let mut second_buffer = ryu_js::Buffer::new();
        format!(
            "{}m {}s",
            buffer.format(minutes),
            second_buffer.format(seconds % 60.0)
        )
    } else {
        format!("{}s", buffer.format(seconds % 60.0))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::format_duration;

    #[test]
    fn matches_pinned_rounding_and_display() -> Result<(), Box<dyn std::error::Error>> {
        let cases: Vec<Value> =
            serde_json::from_str(include_str!("../parity/github_review_duration.json"))?;
        assert_eq!(cases.len(), 21);
        for case in cases {
            let milliseconds = case["ms"].as_str().ok_or("missing captured milliseconds")?;
            let expected = case["result"].as_str().ok_or("missing captured duration")?;
            assert_eq!(
                format_duration(milliseconds.parse()?),
                expected,
                "{milliseconds} ms"
            );
        }
        Ok(())
    }
}
