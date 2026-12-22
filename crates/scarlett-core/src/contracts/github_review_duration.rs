#[must_use]
pub fn format_duration(milliseconds: f64) -> String {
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

    
}
