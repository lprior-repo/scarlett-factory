use std::fmt;

use serde_json::Value;

pub const SSE_MAX_EVENT_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SseDecodeError {
    EventTooLarge { limit: usize },
    InvalidUtf8,
    InvalidJson(String),
}

impl fmt::Display for SseDecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EventTooLarge { limit } => write!(f, "SSE event exceeds {limit} bytes"),
            Self::InvalidUtf8 => f.write_str("SSE data is not valid UTF-8"),
            Self::InvalidJson(reason) => write!(f, "SSE data is not valid JSON: {reason}"),
        }
    }
}

impl std::error::Error for SseDecodeError {}

#[derive(Debug, Default)]
pub struct SseDecoder {
    line: Vec<u8>,
    data: Vec<u8>,
    event_bytes: usize,
    pending_cr: bool,
    discard_event: bool,
    discarded_line_nonempty: bool,
    bom_prefix: Vec<u8>,
    at_stream_start: bool,
}

impl SseDecoder {
    pub fn new() -> Self {
        Self {
            at_stream_start: true,
            ..Self::default()
        }
    }

    /// Consume a chunk and return one result for each dispatched event with data.
    /// A malformed event does not prevent later events in the same stream being decoded.
    pub fn push(&mut self, chunk: &[u8]) -> Vec<Result<Value, SseDecodeError>> {
        let mut events = Vec::new();
        for &byte in chunk {
            if self.at_stream_start {
                self.bom_prefix.push(byte);
                if b"\xef\xbb\xbf".starts_with(&self.bom_prefix) {
                    if self.bom_prefix.len() == 3 {
                        self.bom_prefix.clear();
                        self.at_stream_start = false;
                    }
                    continue;
                }
                self.at_stream_start = false;
                for prefix_byte in std::mem::take(&mut self.bom_prefix) {
                    self.consume_byte(prefix_byte, &mut events);
                }
            } else {
                self.consume_byte(byte, &mut events);
            }
        }
        events
    }

    /// Finish the stream, dispatching a final unterminated event as SSE requires.
    pub fn finish(mut self) -> Vec<Result<Value, SseDecodeError>> {
        let mut events = Vec::new();
        self.at_stream_start = false;
        for byte in std::mem::take(&mut self.bom_prefix) {
            self.consume_byte(byte, &mut events);
        }
        if !self.line.is_empty() {
            self.end_line(&mut events);
        }
        self.dispatch(&mut events);
        events
    }

    fn consume_byte(&mut self, byte: u8, events: &mut Vec<Result<Value, SseDecodeError>>) {
        let after_cr = self.pending_cr;
        self.pending_cr = byte == b'\r';
        match byte {
            b'\n' if after_cr => {}
            b'\r' | b'\n' => self.end_line(events),
            _ => self.push_line_byte(byte),
        }
    }

    fn push_line_byte(&mut self, byte: u8) {
        if self.discard_event {
            self.discarded_line_nonempty = true;
            return;
        }
        self.event_bytes = self.event_bytes.saturating_add(1);
        if self.event_bytes > SSE_MAX_EVENT_BYTES {
            self.discarded_line_nonempty = true;
            self.mark_oversized();
            return;
        }
        self.line.push(byte);
    }

    fn end_line(&mut self, events: &mut Vec<Result<Value, SseDecodeError>>) {
        if self.discard_event {
            if self.discarded_line_nonempty {
                self.discarded_line_nonempty = false;
            } else {
                events.push(Err(SseDecodeError::EventTooLarge {
                    limit: SSE_MAX_EVENT_BYTES,
                }));
                self.reset_event();
            }
            self.line.clear();
            return;
        }
        self.event_bytes = self.event_bytes.saturating_add(1);
        if self.event_bytes > SSE_MAX_EVENT_BYTES {
            self.mark_oversized();
            self.line.clear();
            return;
        }
        if self.line.is_empty() {
            self.dispatch(events);
        } else {
            self.process_field();
        }
        self.line.clear();
    }

    fn process_field(&mut self) {
        if self.line.first() == Some(&b':') {
            return;
        }
        let colon = self.line.iter().position(|byte| *byte == b':');
        let (field, mut value) = match colon {
            Some(index) => (&self.line[..index], &self.line[index + 1..]),
            None => (&self.line[..], &[][..]),
        };
        if value.first() == Some(&b' ') {
            value = &value[1..];
        }
        if field == b"data" {
            if self
                .data
                .len()
                .saturating_add(value.len())
                .saturating_add(1)
                > SSE_MAX_EVENT_BYTES
            {
                self.mark_oversized();
                return;
            }
            self.data.extend_from_slice(value);
            self.data.push(b'\n');
        }
    }

    fn dispatch(&mut self, events: &mut Vec<Result<Value, SseDecodeError>>) {
        if self.discard_event {
            events.push(Err(SseDecodeError::EventTooLarge {
                limit: SSE_MAX_EVENT_BYTES,
            }));
        } else if !self.data.is_empty() {
            self.data.pop();
            let result = match String::from_utf8(std::mem::take(&mut self.data)) {
                Ok(payload) => serde_json::from_str(&payload)
                    .map_err(|error| SseDecodeError::InvalidJson(error.to_string())),
                Err(_) => Err(SseDecodeError::InvalidUtf8),
            };
            events.push(result);
        }
        self.reset_event();
    }

    fn mark_oversized(&mut self) {
        self.line.clear();
        self.data.clear();
        self.discard_event = true;
    }

    fn reset_event(&mut self) {
        self.line.clear();
        self.data.clear();
        self.event_bytes = 0;
        self.discard_event = false;
        self.discarded_line_nonempty = false;
    }
}

pub fn encode_frame(payload: &Value) -> String {
    format!("data: {payload}\n\n")
}

#[cfg(test)]
mod tests {
    use super::{SSE_MAX_EVENT_BYTES, SseDecodeError, SseDecoder};
    use serde_json::{Value, json};

    fn only(events: Vec<Result<Value, SseDecodeError>>) -> Vec<Value> {
        events.into_iter().map(Result::unwrap).collect()
    }

    #[test]
    fn joins_data_fields_and_handles_sse_line_endings_and_bom() {
        let mut decoder = SseDecoder::new();
        let events = decoder
            .push(b"\xef\xbb\xbf: comment\rdata: {\r\ndata: \"value\":\rdata: 7\r\ndata: }\r\r");
        assert_eq!(only(events), vec![json!({"value": 7})]);
    }

    #[test]
    fn emits_malformed_and_oversized_events_then_resynchronizes() {
        let mut decoder = SseDecoder::new();
        let mut events = decoder.push(b"data: nope\n\ndata: ");
        events.extend(decoder.push(&vec![b'x'; SSE_MAX_EVENT_BYTES]));
        events.extend(decoder.push(b"\n\ndata: 3\n\n"));
        assert!(matches!(
            events.first(),
            Some(Err(SseDecodeError::InvalidJson(_)))
        ));
        assert_eq!(
            events.get(1),
            Some(&Err(SseDecodeError::EventTooLarge {
                limit: SSE_MAX_EVENT_BYTES
            }))
        );
        assert_eq!(events.get(2), Some(&Ok(json!(3))));
    }

    #[test]
    fn eof_dispatches_an_unterminated_final_event() {
        let mut decoder = SseDecoder::new();
        assert!(decoder.push(b"data: {\"last\": true}").is_empty());
        assert_eq!(only(decoder.finish()), vec![json!({"last": true})]);
    }
}
