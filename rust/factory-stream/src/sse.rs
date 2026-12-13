use serde_json::Value;

#[derive(Debug, Default)]
pub struct SseDecoder {
    buffer: Vec<u8>,
}

impl SseDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, chunk: &[u8]) -> Vec<Value> {
        self.buffer.extend_from_slice(chunk);
        let mut payloads = Vec::new();
        while let Some((frame_end, delimiter_len)) = find_frame_end(&self.buffer) {
            let frame: Vec<u8> = self.buffer.drain(..frame_end + delimiter_len).collect();
            let text = String::from_utf8_lossy(&frame[..frame_end]);
            payloads.extend(frame_payloads(&text));
        }
        payloads
    }
}

fn find_frame_end(buffer: &[u8]) -> Option<(usize, usize)> {
    (0..buffer.len()).find_map(|at| {
        let rest = &buffer[at..];
        if rest.starts_with(b"\r\n\r\n") {
            Some((at, 4))
        } else if rest.starts_with(b"\n\n") || rest.starts_with(b"\r\r") {
            Some((at, 2))
        } else {
            None
        }
    })
}

fn frame_payloads(frame: &str) -> Vec<Value> {
    split_lines(frame)
        .filter_map(|line| line.strip_prefix("data:"))
        .map(str::trim)
        .filter(|payload| !payload.is_empty())
        .filter_map(|payload| serde_json::from_str::<Value>(payload).ok())
        .collect()
}

fn split_lines(frame: &str) -> impl Iterator<Item = &str> {
    frame.split(['\r', '\n']).filter(|line| !line.is_empty())
}

pub fn encode_frame(payload: &Value) -> String {
    format!("data: {payload}\n\n")
}
