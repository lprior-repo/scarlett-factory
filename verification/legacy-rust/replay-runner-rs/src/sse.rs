use serde::{Deserialize, Serialize};

pub const DEFAULT_EVENT_NAME: &str = "message";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SseEvent {
    pub name: String,
    pub data: String,
}

#[derive(Clone, Debug, Default)]
pub struct SseParser {
    name: Option<String>,
    data: Vec<String>,
}

impl SseParser {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn feed(&mut self, line: &str) -> Option<SseEvent> {
        if line.is_empty() {
            return self.dispatch();
        }
        if line.starts_with(':') {
            return None;
        }
        if let Some(value) = field_value(line, "event") {
            self.name = Some(value.to_owned());
            return None;
        }
        if let Some(value) = field_value(line, "data") {
            self.data.push(value.to_owned());
            return None;
        }
        None
    }

    pub fn finish(&mut self) -> Option<SseEvent> {
        self.dispatch()
    }

    fn dispatch(&mut self) -> Option<SseEvent> {
        if self.name.is_none() && self.data.is_empty() {
            return None;
        }
        let name = match self.name.take() {
            Some(name) => name,
            None => String::from(DEFAULT_EVENT_NAME),
        };
        let data = std::mem::take(&mut self.data).join("\n");
        Some(SseEvent { name, data })
    }
}

fn field_value<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let rest = line.strip_prefix(key)?.strip_prefix(':')?;
    match rest.strip_prefix(' ') {
        Some(value) => Some(value),
        None => Some(rest),
    }
}

#[cfg(test)]
mod tests {
    use super::{SseEvent, SseParser};

    #[test]
    fn parses_named_events() {
        let mut parser = SseParser::new();
        assert_eq!(parser.feed("event: tool_call"), None);
        assert_eq!(parser.feed("data: {\"tool\":\"x\"}"), None);
        assert_eq!(
            parser.feed(""),
            Some(SseEvent {
                name: String::from("tool_call"),
                data: String::from("{\"tool\":\"x\"}"),
            })
        );
    }

    #[test]
    fn default_name_joined_data() {
        let mut parser = SseParser::new();
        assert_eq!(parser.feed("data: one"), None);
        assert_eq!(parser.feed("data: two"), None);
        assert_eq!(
            parser.feed(""),
            Some(SseEvent {
                name: String::from("message"),
                data: String::from("one\ntwo"),
            })
        );
    }

    #[test]
    fn comments_ignored() {
        let mut parser = SseParser::new();
        assert_eq!(parser.feed(": keepalive"), None);
        assert_eq!(parser.feed("event: ping"), None);
        assert_eq!(parser.feed("data: 1"), None);
        assert_eq!(
            parser.feed(""),
            Some(SseEvent {
                name: String::from("ping"),
                data: String::from("1"),
            })
        );
    }

    #[test]
    fn finish_flushes_pending_event() {
        let mut parser = SseParser::new();
        assert_eq!(parser.feed("event: late"), None);
        assert_eq!(parser.feed("data: body"), None);
        assert_eq!(
            parser.finish(),
            Some(SseEvent {
                name: String::from("late"),
                data: String::from("body"),
            })
        );
        assert_eq!(parser.finish(), None);
    }
}
