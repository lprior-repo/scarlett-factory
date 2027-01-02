pub fn format_elapsed_secs(secs: f64) -> String {
    if secs < 60.0 {
        return format!("{}s", secs.round() as u64);
    }
    let minutes = (secs / 60.0).floor() as u64;
    if minutes < 60 {
        let remain_secs = (secs % 60.0).round() as u64;
        return if remain_secs > 0 {
            format!("{minutes}m {remain_secs}s")
        } else {
            format!("{minutes}m")
        };
    }
    let hours = minutes / 60;
    if hours < 24 {
        let remain_min = minutes % 60;
        return if remain_min > 0 {
            format!("{hours}h {remain_min}m")
        } else {
            format!("{hours}h")
        };
    }
    let days = hours / 24;
    let remain_hrs = hours % 24;
    if remain_hrs > 0 {
        format!("{days}d {remain_hrs}h")
    } else {
        format!("{days}d")
    }
}

pub fn format_context_window(tokens: u64) -> String {
    if tokens < 1000 {
        return tokens.to_string();
    }
    let rounded = tokens.div_ceil(1000) * 1000;
    if rounded >= 1_000_000 {
        format!("{}m", rounded / 1_000_000)
    } else {
        format!("{}k", rounded / 1000)
    }
}

pub fn format_tokens_per_second(tps: Option<f64>) -> String {
    match tps {
        Some(tps) => format!("{} tok/s", tps.trunc() as u64),
        None => "—".to_string(),
    }
}

pub fn format_bytes(bytes: u64) -> String {
    if bytes >= 1_000_000_000 {
        format!("{:.2} GB", bytes as f64 / 1e9)
    } else if bytes >= 1_000_000 {
        format!("{:.2} MB", bytes as f64 / 1e6)
    } else if bytes >= 1000 {
        format!("{:.2} KB", bytes as f64 / 1e3)
    } else {
        format!("{bytes} B")
    }
}

pub fn format_relative_time_ms(timestamp_ms: i64, now_ms: i64) -> String {
    let secs = ((now_ms - timestamp_ms) / 1000).max(0);
    if secs < 5 {
        return "just now".to_string();
    }
    if secs < 60 {
        return format!("{secs}s ago");
    }
    let minutes = secs / 60;
    if minutes < 60 {
        return format!("{minutes}m ago");
    }
    let hours = minutes / 60;
    if hours < 24 {
        return format!("{hours}h ago");
    }
    format!("{}d ago", hours / 24)
}

pub fn format_duration_secs(secs: f64) -> String {
    if secs < 60.0 {
        return format!("{}s", secs.round() as u64);
    }
    let minutes = (secs / 60.0).floor() as u64;
    let remain_secs = (secs % 60.0).round() as u64;
    if minutes < 60 {
        return if remain_secs > 0 {
            format!("{minutes}m {remain_secs}s")
        } else {
            format!("{minutes}m")
        };
    }
    let hours = minutes / 60;
    let remain_min = minutes % 60;
    if remain_min > 0 {
        format!("{hours}h {remain_min}m")
    } else {
        format!("{hours}h")
    }
}

pub fn format_duration_ms(ms: u64, fraction_digits: usize) -> String {
    if ms < 1000 {
        return format!("{ms}ms");
    }
    if ms < 60_000 {
        let seconds = ms as f64 / 1000.0;
        return if ms % 1000 == 0 {
            format!("{}s", ms / 1000)
        } else {
            format!("{seconds:.fraction_digits$}s")
        };
    }
    if ms < 3_600_000 {
        let minutes = ms / 60_000;
        let seconds = ((ms % 60_000) as f64 / 1000.0).round() as u64;
        return if seconds > 0 {
            format!("{minutes}m {seconds}s")
        } else {
            format!("{minutes}m")
        };
    }
    if ms < 86_400_000 {
        let hours = ms / 3_600_000;
        let minutes = ((ms % 3_600_000) as f64 / 60_000.0).round() as u64;
        return if minutes > 0 {
            format!("{hours}h {minutes}m")
        } else {
            format!("{hours}h")
        };
    }
    let days = ms / 86_400_000;
    let hours = ((ms % 86_400_000) as f64 / 3_600_000.0).round() as u64;
    if hours > 0 {
        format!("{days}d {hours}h")
    } else {
        format!("{days}d")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elapsed_and_duration_match_reference_boundaries() {
        assert_eq!(format_elapsed_secs(23.4), "23s");
        assert_eq!(format_elapsed_secs(65.0), "1m 5s");
        assert_eq!(format_elapsed_secs(120.0), "2m");
        assert_eq!(format_elapsed_secs(8100.0), "2h 15m");
        assert_eq!(format_elapsed_secs(259200.0), "3d");
        assert_eq!(format_duration_secs(72.0), "1m 12s");
        assert_eq!(format_duration_ms(999, 1), "999ms");
        assert_eq!(format_duration_ms(1500, 1), "1.5s");
        assert_eq!(format_duration_ms(2000, 1), "2s");
        assert_eq!(format_duration_ms(61_000, 1), "1m 1s");
        assert_eq!(format_duration_ms(3_660_000, 1), "1h 1m");
        assert_eq!(format_duration_ms(90_000_000, 1), "1d 1h");
    }

    #[test]
    fn catalog_values_match_reference_formatting() {
        assert_eq!(format_context_window(128_000), "128k");
        assert_eq!(format_context_window(1_000_000), "1m");
        assert_eq!(format_context_window(400), "400");
        assert_eq!(format_tokens_per_second(Some(85.9)), "85 tok/s");
        assert_eq!(format_tokens_per_second(None), "—");
        assert_eq!(format_bytes(742), "742 B");
        assert_eq!(format_bytes(247_320), "247.32 KB");
        assert_eq!(format_bytes(1_230_000), "1.23 MB");
        assert_eq!(format_relative_time_ms(0, 4_000), "just now");
        assert_eq!(format_relative_time_ms(0, 15_000), "15s ago");
        assert_eq!(format_relative_time_ms(0, 240_000), "4m ago");
        assert_eq!(format_relative_time_ms(15_000, 0), "just now");
    }
}
