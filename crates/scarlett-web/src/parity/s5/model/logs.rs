#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

impl Level {
    pub const ALL: [Self; 5] = [
        Self::Trace,
        Self::Debug,
        Self::Info,
        Self::Warn,
        Self::Error,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Trace => "TRACE",
            Self::Debug => "DEBUG",
            Self::Info => "INFO",
            Self::Warn => "WARN",
            Self::Error => "ERROR",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|level| level.as_str() == value)
    }

    pub fn from_line(line: &str) -> Option<Self> {
        let first = line.find(char::is_whitespace)?;
        if first == 0 {
            return None;
        }
        let rest = line[first..].trim_start();
        let end = rest.find(char::is_whitespace)?;
        let level = Self::parse(&rest[..end])?;
        let message = rest[end..].trim_start();
        if message.is_empty() {
            return None;
        }
        Some(level)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub lines: Vec<String>,
    pub level: Option<Level>,
}

impl Record {
    pub fn raw(&self) -> String {
        self.lines.join("\n")
    }

    pub fn matches(&self, levels: &[Level], search: &str) -> bool {
        let level_matches = match self.level {
            Some(level) => levels.contains(&level),
            None => true,
        };
        level_matches
            && (search.is_empty()
                || self
                    .lines
                    .iter()
                    .any(|line| line.to_lowercase().contains(&search.to_lowercase())))
    }
}

pub fn records(raw: &str) -> Vec<Record> {
    let mut records: Vec<Record> = Vec::new();
    for line in raw.split('\n') {
        if let Some(level) = Level::from_line(line) {
            records.push(Record {
                lines: vec![line.to_owned()],
                level: Some(level),
            });
        } else if let Some(record) = records.last_mut() {
            record.lines.push(line.to_owned());
        } else {
            records.push(Record {
                lines: vec![line.to_owned()],
                level: None,
            });
        }
    }
    records
}

pub fn filtered<'a>(records: &'a [Record], levels: &[Level], search: &str) -> Vec<&'a Record> {
    records
        .iter()
        .filter(|record| record.matches(levels, search))
        .collect()
}

pub fn filtered_lines<'a>(records: &'a [Record], levels: &[Level], search: &str) -> Vec<&'a str> {
    filtered(records, levels, search)
        .into_iter()
        .flat_map(|record| record.lines.iter().map(String::as_str))
        .collect()
}

pub fn level_summary(selected: &[Level]) -> String {
    if selected.len() == Level::ALL.len() {
        "All levels".to_owned()
    } else if selected.is_empty() {
        "No levels".to_owned()
    } else if selected.len() <= 2 {
        Level::ALL
            .iter()
            .filter(|level| selected.contains(level))
            .map(|level| level.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    } else {
        format!("{} levels", selected.len())
    }
}

pub fn format_whole_bytes(bytes: usize) -> String {
    if bytes >= 1_000_000_000 {
        format!("{} GB", (bytes + 500_000_000) / 1_000_000_000)
    } else if bytes >= 1_000_000 {
        format!("{} MB", (bytes + 500_000) / 1_000_000)
    } else if bytes >= 1_000 {
        format!("{} KB", (bytes + 500) / 1_000)
    } else {
        format!("{bytes} B")
    }
}

pub fn counter(
    shown_lines: usize,
    total_lines: usize,
    raw: &str,
    levels: &[Level],
    search: &str,
) -> String {
    if levels.len() == Level::ALL.len() && search.is_empty() {
        format_whole_bytes(raw.len())
    } else {
        format!("{shown_lines} of {total_lines} lines")
    }
}

pub fn copy_error(status: Option<u16>) -> &'static str {
    if matches!(status, Some(401 | 403)) {
        "You don't have access to this run's log."
    } else {
        "Couldn't load run log"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_detection_requires_timestamp_level_and_message() {
        assert_eq!(
            Level::from_line("2026-01-01T00:00:00Z INFO worker: started"),
            Some(Level::Info)
        );
        assert_eq!(
            Level::from_line("2026-01-01   WARN   retrying"),
            Some(Level::Warn)
        );
        assert_eq!(Level::from_line("INFO started"), None);
        assert_eq!(Level::from_line("2026-01-01 INFO"), None);
        assert_eq!(Level::from_line("2026-01-01 INFO "), None);
        assert_eq!(Level::from_line(" 2026 INFO indented"), None);
    }

    #[test]
    fn continuation_lines_keep_raw_text_and_group_with_the_previous_record() {
        let records =
            records("2026 INFO start\nfirst detail\nsecond detail\n2026 ERROR failed\ntraceback");
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].level, Some(Level::Info));
        assert_eq!(
            records[0].lines,
            vec!["2026 INFO start", "first detail", "second detail"]
        );
        assert_eq!(records[1].level, Some(Level::Error));
        assert_eq!(records[1].raw(), "2026 ERROR failed\ntraceback");
    }

    #[test]
    fn filtering_searches_the_whole_record_not_only_its_first_line() {
        let raw = "2026 INFO start\nneedle on continuation\n2026 ERROR stop";
        let records = records(raw);
        assert_eq!(filtered(&records, &Level::ALL, "needle").len(), 1);
        assert_eq!(filtered(&records, &[Level::Error], "").len(), 1);
        assert_eq!(filtered(&records, &Level::ALL, "missing").len(), 0);
        assert_eq!(
            filtered_lines(&records, &Level::ALL, "needle"),
            vec!["2026 INFO start", "needle on continuation"]
        );
        assert_eq!(
            counter(0, 3, raw, &[Level::Error], "missing"),
            "0 of 3 lines"
        );
        assert_eq!(
            counter(3, 3, raw, &Level::ALL, ""),
            format_whole_bytes(raw.len())
        );
    }

    #[test]
    fn summaries_and_errors_match_upstream_wording() {
        assert_eq!(level_summary(&Level::ALL), "All levels");
        assert_eq!(level_summary(&[]), "No levels");
        assert_eq!(level_summary(&[Level::Error, Level::Warn]), "WARN, ERROR");
        assert_eq!(
            level_summary(&[Level::Trace, Level::Debug, Level::Info]),
            "3 levels"
        );
        assert_eq!(format_whole_bytes(999), "999 B");
        assert_eq!(format_whole_bytes(1_001), "1 KB");
        assert_eq!(format_whole_bytes(1_500), "2 KB");
        assert_eq!(format_whole_bytes(2_000_000), "2 MB");
        assert_eq!(format_whole_bytes(3_000_000_000), "3 GB");
        assert_eq!(
            copy_error(Some(403)),
            "You don't have access to this run's log."
        );
        assert_eq!(copy_error(Some(500)), "Couldn't load run log");
    }
}
